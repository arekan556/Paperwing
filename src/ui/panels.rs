//! Modal views read the current task by ID, including while a transfer is active.
use super::*;
use chrono::{DateTime, Local};
use gpui_component::tooltip::Tooltip;
use std::collections::VecDeque;

pub(super) fn panel_title(glyph: &'static str, title: impl Into<SharedString>, color: u32) -> Div {
    row()
        .gap(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(17.))
        .child(
            row()
                .size(px(32.))
                .rounded(px(10.))
                .justify_center()
                .bg(if color == RED {
                    glass::tint(165., 0xfff7f8ed, 0xffd0dcca)
                } else {
                    glass::tint(165., 0xf9fefff7, 0xb9ddffca)
                })
                .border_1()
                .border_color(rgba(0xffffffce))
                .shadow(glass::soft_shadow())
                .child(icon(glyph, 19., color)),
        )
        .child(title.into())
}

pub(super) fn footer() -> Div {
    row()
        .h(px(68.))
        .px(px(24.))
        .gap(px(10.))
        // One continuous surface. A filled footer would cover the window's
        // bottom corners because GPUI clips children to rectangular bounds.
        .justify_end()
}

mod detail;

fn display_directory(directory: &std::path::Path) -> String {
    use std::path::{Component, Prefix};
    let folder = directory.file_name().map(|name| name.to_string_lossy());
    if let Some(Component::Prefix(prefix)) = directory.components().next()
        && let Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) = prefix.kind()
    {
        let drive = char::from(drive).to_ascii_uppercase();
        return match folder {
            Some(folder) => format!("{drive} 盘 · {folder}"),
            None => format!("{drive} 盘"),
        };
    }
    folder.map_or_else(|| "—".to_owned(), |name| name.into_owned())
}

// Keep credentials and signed query parameters out of the visible details.
// The explicit copy action continues to use the original address.
fn display_source(source: &str) -> String {
    if source.is_empty() {
        return "—".to_owned();
    }
    // File names are already in the title. Optional eD2k source lists can
    // contain private hosts, signed links and thousands of characters.
    if source
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("ed2k://"))
    {
        return "eD2k 文件链接".to_owned();
    }
    if source.starts_with(['/', '\\']) || matches!(source.get(1..3), Some(":/" | ":\\")) {
        return source.rsplit(['/', '\\']).next().unwrap_or("—").to_owned();
    }
    let Ok(mut url) = url::Url::parse(source) else {
        return "—".to_owned();
    };
    if url.scheme() == "magnet" {
        // Parsing the hash also protects historical records whose decoded
        // `xt` field contains another URL or signed query.
        return crate::model::magnet_key(source).map_or_else(
            || "磁力链接".to_owned(),
            |(hash, _)| format!("magnet:?xt=urn:btih:{}", hash.as_string()),
        );
    }
    if !matches!(url.scheme(), "http" | "https") {
        return "—".to_owned();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

// Task diagnostics come from several engines and older history records.
// Keep the raw error in storage and format it only at the display boundary.
const REDACTED: &str = "〔路径或链接已隐藏〕";

fn shortened(text: &str, limit: usize) -> String {
    let mut value = text.chars().take(limit).collect::<String>();
    if value.len() < text.len() {
        value.pop();
        value.push('…');
    }
    value
}

fn diagnostic_line(line: &str) -> String {
    // Do not split a path on whitespace: user and folder names can contain
    // spaces. Keep only the context preceding the first sensitive token.
    let line = line.trim();
    let mut text = if let Some(index) = line.find(['/', '\\', '?', '@', '=']) {
        let prefix = &line[..index];
        let end = prefix
            .rfind([' ', '\t', '：', '，', '"', '\''])
            .unwrap_or(0);
        format!("{}{REDACTED}", &prefix[..end])
    } else {
        line.to_owned()
    };
    text.retain(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'));
    text
}

fn system_error(raw: &str) -> Option<u32> {
    let (_, tail) = raw.rsplit_once("os error ")?;
    tail.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn chinese_text(value: &str) -> bool {
    value.contains(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
}

fn ed2k_interrupted(raw: &str) -> bool {
    let s = raw.to_ascii_lowercase();
    (s.contains("ed2k") || s.contains("电驴"))
        && (s.contains("early eof") || s.contains("unexpected eof"))
}

fn failure_reason(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    let code = system_error(&lower);
    // Win32 ERROR_ACCESS_DENIED and ERROR_SHARING_VIOLATION have the same
    // numbers as unrelated I/O and broken-pipe errors on Unix.
    #[cfg(windows)]
    let (full, denied) = (code == Some(112), code == Some(5));
    #[cfg(not(windows))]
    let (full, denied) = {
        use std::io::ErrorKind;
        let kind = code.map(|n| std::io::Error::from_raw_os_error(n as i32).kind());
        (
            matches!(
                kind,
                Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
            ),
            kind == Some(ErrorKind::PermissionDenied),
        )
    };
    let has = |patterns: &[&str]| patterns.iter().any(|s| lower.contains(s));
    if ed2k_interrupted(raw) {
        Some("电驴连接提前断开，请稍后重试")
    } else if full || has(&["no space left on device", "disk is full", "磁盘空间不足"]) {
        Some("磁盘空间不足，请在保存目录所在磁盘腾出空间后重试")
    } else if denied || has(&["access is denied", "permission denied"]) {
        Some("访问被拒绝，请检查文件和目录权限")
    } else if (cfg!(windows) && code == Some(32)) || lower.contains("sharing violation") {
        Some("文件正被占用，请关闭占用它的程序后重试")
    } else if has(&["timed out", "timeout"]) {
        Some("连接或读取超时，请检查网络后重试")
    } else if has(&["connection refused", "connection reset"]) {
        Some("连接被拒绝或中断，请稍后重试")
    } else if lower.starts_with("http 403") {
        Some("服务器拒绝访问（HTTP 403），请检查链接是否有效")
    } else if lower.starts_with("http 404") {
        Some("找不到下载资源（HTTP 404），请检查链接")
    } else if has(&["error writing to file", "write failed"]) {
        Some("文件写入失败，请检查保存目录")
    } else {
        None
    }
}

pub(super) fn error_summary(raw: &str) -> String {
    let first = diagnostic_line(raw.trim().lines().next().unwrap_or_default());
    // Preserve the useful shortfall from the engine's free-space check.
    if let Some((volume, remaining)) = first.split_once("空间不足，剩余")
        && let Some(shortfall) = remaining.split('，').find(|s| s.starts_with("还差"))
    {
        return shortened(&format!("{volume}空间不足，{shortfall}"), 28);
    }
    if let Some(reason) = failure_reason(raw) {
        return shortened(reason, 28);
    }
    let first = first.trim_end_matches(REDACTED);
    if let Some((message, extra)) = first.split_once(['：', ':'])
        && chinese_text(message)
        && !chinese_text(extra)
    {
        return shortened(message, 28);
    }
    if chinese_text(first) {
        return shortened(first, 28);
    }
    "请查看任务详情了解失败原因".to_owned()
}

fn error_detail(raw: &str) -> String {
    if ed2k_interrupted(raw) {
        return "电驴连接提前断开，未收到完整回复。请稍后重试，或选择同一文件的其他下载来源。"
            .into();
    }
    let context = raw
        .lines()
        .map(diagnostic_line)
        .filter(|line| !line.is_empty())
        .take(12)
        .map(|line| shortened(&line, 240))
        .collect::<Vec<_>>()
        .join("\n");
    if context.is_empty() {
        return "引擎未返回具体原因，请稍后重试".to_owned();
    }
    let reason = failure_reason(raw).or_else(|| {
        (!chinese_text(&context) || context.contains(REDACTED))
            .then_some("下载失败，请检查下载来源和保存目录后重试")
    });
    let Some(reason) = reason else {
        return context;
    };
    // A code can occur after a private path on the same line. Present it
    // alongside the localized explanation even when that line is elided.
    let code = system_error(raw).map_or_else(String::new, |n| format!("（系统错误 {n}）"));
    format!("{reason}{code}\n原始错误  {context}")
}

// Treat each range as a byte interval, not as one equally sized cell. The
// scheduler can split the tail of a running request into unequal segments.
const MAX_RANGES: usize = 128;
const MAX_SAMPLES: usize = 60;

#[derive(Debug, PartialEq)]
struct Span {
    left: f32,
    width: f32,
    fraction: f32,
}

fn segment_map(total: u64, ranges: &[(u64, u64, u64)]) -> Option<Vec<Span>> {
    if total == 0 || !(2..=MAX_RANGES).contains(&ranges.len()) {
        return None;
    }
    let mut map = Vec::with_capacity(ranges.len());
    let mut offset = 0;
    for &(start, next, end) in ranges {
        if start != offset || end <= start || end > total || !(start..=end).contains(&next) {
            return None;
        }
        map.push(Span {
            left: start as f32 / total as f32,
            width: (end - start) as f32 / total as f32,
            fraction: (next - start) as f32 / (end - start) as f32,
        });
        offset = end;
    }
    (offset == total).then_some(map)
}

fn range_bar(map: Vec<Span>, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for span in map {
                let width = bounds.size.width * span.width;
                let gap = (width * 0.18).min(px(2.));
                let origin = point(
                    bounds.origin.x + bounds.size.width * span.left + gap * 0.5,
                    bounds.origin.y,
                );
                let mut block = Bounds::new(origin, size(width - gap, bounds.size.height));
                let radius = (block.size.width * 0.5).min(px(2.5));
                window.paint_quad(fill(block, rgb(0xe1e9f5)).corner_radii(radius));
                if span.fraction > 0. {
                    block.size.width *= span.fraction;
                    let radius = (block.size.width * 0.5).min(radius);
                    window.paint_quad(fill(block, progress_fill(color)).corner_radii(radius));
                }
            }
        },
    )
    .w_full()
    .h(px(8.))
}

fn progress_fill(color: u32) -> Background {
    if color == BLUE {
        linear_gradient(
            90.,
            linear_color_stop(rgb(0x4459ed), 0.),
            linear_color_stop(rgb(0x269efa), 1.),
        )
    } else {
        rgb(color).into()
    }
}

// Use fixed horizontal spacing so a new sample shifts the trace by one slot.
// Missing history remains blank, distinct from a measured zero transfer rate.
fn speed_points(samples: &VecDeque<u64>) -> Vec<(f32, f32)> {
    let recent = samples
        .iter()
        .skip(samples.len().saturating_sub(MAX_SAMPLES));
    let peak = recent.clone().copied().max().unwrap_or(0).max(1);
    let offset = MAX_SAMPLES - recent.len();
    recent
        .enumerate()
        .map(|(index, &value)| {
            (
                (offset + index) as f32 / (MAX_SAMPLES - 1) as f32,
                value as f32 / peak as f32,
            )
        })
        .collect()
}

// Uniform sample spacing lets us express the tangent as the change in one
// slot. Use the smaller adjacent slope, or zero at an extremum. This keeps
// both Bézier controls between the measured values on every interval.
fn chart_tangent(samples: &[(f32, f32)], index: usize) -> f32 {
    if index == 0 || index + 1 >= samples.len() {
        return 0.;
    }
    let before = samples[index].1 - samples[index - 1].1;
    let after = samples[index + 1].1 - samples[index].1;
    if before.signum() == after.signum() {
        before.signum() * before.abs().min(after.abs())
    } else {
        0.
    }
}

pub(super) fn speed_chart(samples: &VecDeque<u64>, mini: bool) -> impl IntoElement {
    let mut points = speed_points(samples);
    if mini {
        for (x, _) in &mut points {
            *x = (1. - (1. - *x) * ((MAX_SAMPLES - 1) as f32 / 35.)).max(0.);
        }
    }
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let inset = px(5.);
            let bottom = bounds.bottom() - inset;
            let width = bounds.size.width - inset * 2.;
            let height = bounds.size.height - inset * 2.;
            let position = |&(x, y): &(f32, f32)| {
                point(bounds.origin.x + inset + width * x, bottom - height * y)
            };
            let Some(first) = points.first().map(position) else {
                return;
            };
            for level in [0., 0.5, 1.].into_iter().filter(|_| !mini) {
                let start = point(bounds.origin.x + inset, bottom - height * level);
                window.paint_quad(fill(Bounds::new(start, size(width, px(1.))), rgb(0xe4ecfa)));
            }
            let mut trace = PathBuilder::stroke(px(if mini { 1.4 } else { 1.8 }));
            let mut area = PathBuilder::fill();
            trace.move_to(first);
            area.move_to(point(first.x, bottom));
            area.line_to(first);
            let mut last = first;
            for (index, sample) in points.iter().enumerate().skip(1) {
                let next = position(sample);
                let third = (next.x - last.x) / 3.;
                let from = point(
                    last.x + third,
                    last.y - height * (chart_tangent(&points, index - 1) / 3.),
                );
                let to = point(
                    next.x - third,
                    next.y + height * (chart_tangent(&points, index) / 3.),
                );
                area.cubic_bezier_to(next, from, to);
                trace.cubic_bezier_to(next, from, to);
                last = next;
            }
            if points.len() > 1 {
                area.line_to(point(last.x, bottom));
                area.close();
                if let Ok(path) = area.build() {
                    window.paint_path(
                        path,
                        linear_gradient(
                            180.,
                            linear_color_stop(rgba(0x429aff52), 0.),
                            linear_color_stop(rgba(0x429aff04), 1.),
                        ),
                    );
                }
                if let Ok(path) = trace.build() {
                    window.paint_path(path, rgb(BLUE));
                }
            }
            // Keep the newest reading distinct, including a single zero sample.
            for (radius, color) in [
                (5., 0x166bff25),
                (3.6, 0xffffffff),
                (2.6, (BLUE << 8) | 0xff),
            ] {
                let r = px(if mini { radius * 0.72 } else { radius });
                let dot = Bounds::new(last - point(r, r), size(r * 2., r * 2.));
                window.paint_quad(fill(dot, rgba(color)).corner_radii(r));
            }
        },
    )
    .w_full()
    .when(mini, |d| d.h(px(28.)))
    .when(!mini, |d| d.h_full())
}

fn progress(task: &Task) -> Div {
    let color = match task.status {
        Status::Complete | Status::Seeding => GREEN,
        Status::Error => RED,
        Status::Active => BLUE,
        Status::Paused | Status::Waiting | Status::Removed => GRAY,
    };
    let known = task.total > 0 || task.status.is_finished();
    let size = if known {
        format!("{} / {}", bytes(task.done), bytes(task.total))
    } else {
        format!("已下载 {}", bytes(task.done))
    };
    let (bar, ranges) = match segment_map(task.total, &task.segments) {
        Some(map) if !task.status.is_finished() && task.status != Status::Removed => {
            let count = map.len();
            (range_bar(map, color).into_any_element(), Some(count))
        }
        _ => (
            div()
                .rounded_full()
                .h(px(6.))
                .bg(rgb(0xe1e9f5))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(progress_fill(color))
                        .w(relative(task.progress())),
                )
                .into_any_element(),
            None,
        ),
    };
    col()
        .flex_shrink_0()
        .min_w_0()
        .gap(px(7.))
        .child(
            row()
                .gap(px(6.))
                .h(px(20.))
                .min_w_0()
                .text_size(px(12.))
                .whitespace_nowrap()
                .text_color(rgb(0x526584))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(color).blend(Rgba {
                            a: 0.35,
                            ..rgb(INK)
                        }))
                        .child(task.status.label()),
                )
                .when(known, |el| {
                    el.child(
                        div()
                            .text_size(px(15.))
                            .text_color(rgb(INK))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(rows::percentage(task.progress(), task.done, task.total)),
                    )
                })
                .when_some(ranges, |el, count| {
                    el.child(div().h(px(11.)).w(px(1.)).bg(rgb(0xd4deef)))
                        .child(format!("{count} 个分段"))
                })
                .child(div().flex_1())
                .child(div().font_weight(FontWeight::MEDIUM).child(size)),
        )
        .child(bar)
}

// Capture the action along with the IDs. A delayed event must not reinterpret
// a confirmation using a different tab or a previous prompt's file choice.
pub(super) struct DeletePrompt {
    ids: Vec<String>,
    in_trash: bool,
    #[cfg(windows)]
    erase_files: bool,
}

impl DeletePrompt {
    pub(super) fn new(tab: Tab, ids: Vec<String>) -> Self {
        Self {
            ids,
            in_trash: tab == Tab::Trash,
            #[cfg(windows)]
            erase_files: tab == Tab::Trash,
        }
    }

    #[cfg(windows)]
    pub(super) fn toggle_files(&mut self) -> bool {
        if self.in_trash {
            self.erase_files = !self.erase_files;
        }
        self.in_trash
    }

    pub(super) fn request(self) -> Request {
        if !self.in_trash {
            return Request::Archive(self.ids);
        }
        #[cfg(windows)]
        if self.erase_files {
            return Request::Purge(self.ids);
        }
        Request::Forget(self.ids)
    }

    fn labels(&self) -> (String, &'static str, &'static str) {
        let count = self.ids.len();
        if !self.in_trash {
            return (
                format!("将这 {count} 个任务移至回收站？"),
                "未完成的下载将停止，临时文件可能被清理。已下载的文件会保留在原目录。",
                "移至回收站",
            );
        }
        #[cfg(windows)]
        if self.erase_files {
            return (
                format!("永久删除这 {count} 个任务？"),
                "任务记录和对应的下载文件将被永久删除，无法还原。",
                "永久删除",
            );
        }
        (
            if cfg!(windows) {
                format!("永久删除这 {count} 个任务？")
            } else {
                format!("删除这 {count} 条任务记录？")
            },
            "只删除任务记录，已下载的文件会保留在原目录。",
            "仅删除记录",
        )
    }
}

impl Desktop {
    pub(super) fn confirm_view(&self, prompt: &DeletePrompt, cx: &mut Context<Self>) -> AnyElement {
        let ids = &prompt.ids;
        let (title, message, label) = prompt.labels();
        let body = col()
            .p(px(24.))
            .gap(px(10.))
            .child(panel_title("trash", title, RED))
            .when_some(
                ids.first()
                    .filter(|_| ids.len() == 1)
                    .and_then(|id| self.store.tasks().iter().find(|task| &task.gid == id)),
                |el, task| {
                    el.child(
                        filename::label("confirm-task", &task.name)
                            .w_full()
                            .font_weight(FontWeight::MEDIUM)
                            .flex_shrink_0(),
                    )
                },
            )
            .child(
                div()
                    .text_color(rgb(0x586b87))
                    .text_size(px(13.))
                    .line_height(px(22.))
                    .child(message),
            );
        #[cfg(windows)]
        let body = body.when(prompt.in_trash, |body| {
            body.child(
                row()
                    .id("erase-output")
                    .h(px(34.))
                    .gap(px(9.))
                    .text_size(px(14.))
                    .text_color(rgb(INK))
                    .cursor_pointer()
                    .child(
                        row()
                            .size(px(17.))
                            .justify_center()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(0x91a8c5))
                            .bg(rgba(0xffffffcc))
                            .when(prompt.erase_files, |d| {
                                d.bg(rgb(BLUE))
                                    .border_color(rgb(BLUE))
                                    .child(icon("check", 14., WHITE))
                            }),
                    )
                    .child("同时删除本地文件")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(prompt) = &mut this.confirm {
                            prompt.toggle_files();
                            cx.notify();
                        }
                    })),
            )
        });
        floating_panel(426.)
            .child(body)
            .child(
                footer()
                    .child(
                        button("delete-cancel", "取消", false)
                            .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                    )
                    .child(
                        button_base("delete-accept", label)
                            .text_color(rgb(WHITE))
                            .bg(glass::tint(162., 0xf56979fc, 0xd52547ff))
                            .border_color(rgba(0xe6385033))
                            .hover(|el| el.bg(rgb(0xc03540)).border_color(rgb(0xc03540)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeletePrompt, MAX_RANGES, MAX_SAMPLES, Request, Span, Tab, VecDeque, chart_tangent,
        display_source, error_detail, error_summary, segment_map, speed_points,
    };

    #[test]
    fn ordinary_delete_only_archives_the_selected_tasks() {
        let ids = vec!["one".to_owned(), "two".to_owned()];
        let prompt = DeletePrompt::new(Tab::Finished, ids.clone());
        assert_eq!(prompt.labels().2, "移至回收站");
        assert!(matches!(prompt.request(), Request::Archive(items) if items == ids));
    }

    #[test]
    fn trash_confirmation_describes_the_request_sent_to_the_worker() {
        let ids = vec!["one".to_owned(), "two".to_owned()];
        let prompt = DeletePrompt::new(Tab::Trash, ids.clone());
        #[cfg(windows)]
        let prompt = {
            assert_eq!(prompt.labels().2, "永久删除");
            assert!(matches!(prompt.request(), Request::Purge(items) if items == ids));
            let mut fresh = DeletePrompt::new(Tab::Trash, ids.clone());
            assert!(fresh.toggle_files());
            fresh
        };
        #[cfg(not(windows))]
        assert_eq!(prompt.labels().0, "删除这 2 条任务记录？");
        assert!(prompt.labels().1.contains("文件会保留"));
        assert_eq!(prompt.labels().2, "仅删除记录");
        assert!(matches!(prompt.request(), Request::Forget(items) if items == ids));
    }

    #[test]
    fn historical_ed2k_eof_never_claims_unverified_progress() {
        let raw = "电驴可用来源不足，已保留校验通过的分块: 读取 eD2k 包头失败: early eof";
        let brief = error_summary(raw);
        let detail = error_detail(raw);
        assert!(brief.contains("断开"));
        assert!(!detail.contains("early eof") && !detail.contains("已保留"));
        assert!(detail.contains("重试"));
    }

    #[test]
    fn disk_write_error_shows_one_actionable_line_with_context_in_details() {
        let raw = "error writing to file 0 at offset 2048\r\n\r\nCaused by:\r\n    磁盘空间不足。 (os error 112)";
        let summary = error_summary(raw);
        assert!(summary.contains("磁盘空间不足") && !summary.contains("Caused by"));
        assert!(!summary.contains(char::is_control));
        let detail = error_detail(raw);
        assert!(detail.contains("腾出") && detail.contains("重试"));
        assert!(detail.contains("112") && detail.contains("file 0 at offset 2048"));
        #[cfg(windows)]
        assert!(error_summary("write failed (os error 112)").contains("空间不足"));
        assert!(!error_summary("write failed (os error 1120)").contains("空间不足"));
    }

    #[test]
    fn redacting_an_inline_path_keeps_the_system_code_and_write_context() {
        let raw = r"error writing to file 0 at C:\hidden folder\file.tmp (os error 112)";
        let details = error_detail(raw);
        assert!(details.contains("file 0") && details.contains("112"));
        assert!(!details.contains("hidden") && !details.contains("file.tmp"));
        #[cfg(windows)]
        assert!(error_summary("write failed: os error 112").contains("空间不足"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_disk_and_pipe_errors_are_not_interpreted_as_win32_codes() {
        assert!(error_summary("write failed (os error 28)").contains("空间不足"));
        assert!(error_summary("open failed (os error 13)").contains("权限"));
        assert!(!error_summary("Input/output error (os error 5)").contains("权限"));
        assert!(!error_summary("Broken pipe (os error 32)").contains("占用"));
        assert!(!error_summary("write failed (os error 112)").contains("空间不足"));
    }

    #[test]
    fn mixed_or_long_errors_keep_engine_text_in_details_only() {
        let raw = "网络传输失败：error sending request";
        assert!(error_summary(raw).contains("网络传输失败"));
        assert!(!error_summary(raw).contains("error sending"));
        assert!(error_detail(raw).contains("error sending request"));
        assert!(error_summary("failed at https://example.test/?secret=1").contains("详情"));
        let lengthy = "任务已暂停".repeat(30);
        let short = error_summary(&lengthy);
        assert!(short.ends_with('…') && short.chars().count() <= 28);
    }

    #[test]
    fn preflight_shortfall_is_visible_and_the_exact_sizes_survive_in_details() {
        let raw = "D 盘空间不足，剩余 2.8 GB，本次仍需 6.1 GB，还差约 3.3 GB，请腾出空间后重试";
        let summary = error_summary(raw);
        assert!(summary.contains("D 盘") && summary.contains("3.3 GB"));
        assert!(summary.chars().count() <= 28);
        assert!(error_detail(raw).contains(raw));
    }

    #[test]
    fn error_summary_is_bounded_and_translates_unknown_diagnostics() {
        let raw = format!("服务器拒绝请求\r\n\t{}", "重试".repeat(250));
        let short = error_summary(&raw);
        assert!(short.contains("服务器") && short.chars().count() <= 28);
        assert!(!short.contains(char::is_control));
        assert!(error_summary("connection timed out").contains("超时"));
        assert!(error_summary("HTTP 403 Forbidden").contains("拒绝"));
        assert!(error_summary("unknown fault").contains("详情"));
        assert!(error_detail("unknown fault").contains("unknown fault"));
    }

    #[test]
    fn diagnostic_context_hides_local_paths_and_signed_addresses() {
        let raw = "写入失败：C:\\Users\\secret name\\file.part\n    https://a:b@host/a?token=secret-value\n    /home/secret/log\n    权限不足 (os error 5)";
        for text in [error_summary(raw), error_detail(raw)] {
            assert!(!text.contains("secret") && !text.contains("Users") && !text.contains("host"));
            assert!(!text.contains("/home") && !text.contains("token"));
        }
        assert!(error_detail(raw).contains("权限"));
    }

    #[test]
    #[cfg(windows)]
    fn directory_identifies_which_disk_to_clear_without_exposing_the_full_path() {
        use std::path::Path;
        let label = super::display_directory(Path::new(r"D:\Users\private\Downloads"));
        assert!(label.contains("D 盘") && label.contains("Downloads"));
        assert!(!label.contains("private") && !label.contains(r":\"));
        assert!(super::display_directory(Path::new(r"D:\")).contains("D 盘"));
    }

    #[test]
    fn local_sources_and_ed2k_addresses_do_not_expand_or_identify_private_locations() {
        let local = display_source(r"C:\Users\Private\video.torrent");
        assert!(local.contains("video.torrent") && !local.contains("Private"));
        let long = format!(
            "ed2k://|file|{}|42|{}|s=https://host/?token=secret|/",
            "a".repeat(800),
            "0".repeat(32)
        );
        let value = display_source(&long);
        assert!(value.contains("eD2k") && value.chars().count() <= 40);
    }

    #[test]
    fn unequal_segments_use_absolute_offsets_and_their_own_completion_fraction() {
        let map = segment_map(16, &[(0, 4, 4), (4, 8, 12), (12, 12, 16)]).expect("valid layout");
        assert_eq!(
            map,
            vec![
                Span {
                    left: 0.,
                    width: 0.25,
                    fraction: 1.
                },
                Span {
                    left: 0.25,
                    width: 0.5,
                    fraction: 0.5
                },
                Span {
                    left: 0.75,
                    width: 0.25,
                    fraction: 0.
                },
            ]
        );
        let filled = map.iter().map(|s| s.width * s.fraction).sum::<f32>();
        assert_eq!(filled, 8. / 16.);
    }

    #[test]
    fn inconsistent_or_oversized_snapshots_fall_back_to_the_overall_bar() {
        assert!(segment_map(0, &[]).is_none());
        assert!(segment_map(10, &[(0, 3, 10)]).is_none());
        for ranges in [
            [(0, 2, 4), (3, 4, 10)],
            [(0, 2, 4), (5, 6, 10)],
            [(0, 2, 4), (4, 3, 10)],
            [(0, 2, 4), (4, 11, 10)],
            [(0, 2, 4), (4, 8, 9)],
            [(0, 0, 0), (0, 3, 10)],
        ] {
            assert!(segment_map(10, &ranges).is_none());
        }
        let ranges: Vec<_> = (0..=MAX_RANGES as u64).map(|n| (n, n, n + 1)).collect();
        assert!(segment_map(ranges.len() as u64, &ranges).is_none());
    }

    #[test]
    fn graph_aligns_new_samples_on_the_right_and_never_fabricates_history() {
        assert!(speed_points(&VecDeque::new()).is_empty());
        assert_eq!(speed_points(&VecDeque::from([0])), [(1., 0.)]);
        let points = speed_points(&VecDeque::from([10, 0, 5]));
        assert_eq!(points[0], (57. / 59., 1.));
        assert_eq!(points[1], (58. / 59., 0.));
        assert_eq!(points[2], (1., 0.5));
    }

    #[test]
    fn graph_uses_only_the_visible_window_to_determine_scale() {
        let mut samples = VecDeque::from([u64::MAX]);
        samples.extend(1..=MAX_SAMPLES as u64);
        let points = speed_points(&samples);
        assert_eq!(points.len(), MAX_SAMPLES);
        assert_eq!(points[0], (0., 1. / MAX_SAMPLES as f32));
        assert_eq!(points[MAX_SAMPLES - 1], (1., 1.));
    }

    #[test]
    fn chart_smoothing_cannot_create_spikes_or_dips_between_readings() {
        let points = speed_points(&VecDeque::from([0, 0, 1, 7, 8, 5, 2, 2, 0, 1]));
        assert_eq!(chart_tangent(&points, 2), 0.125);
        assert_eq!(chart_tangent(&points, 4), 0.);
        assert_eq!(chart_tangent(&points, 5), -0.375);
        for (index, pair) in points.windows(2).enumerate() {
            let a = pair[0].1;
            let b = pair[1].1;
            let left = a + chart_tangent(&points, index) / 3.;
            let right = b - chart_tangent(&points, index + 1) / 3.;
            if a <= b {
                assert!(a <= left && left <= right && right <= b);
            } else {
                assert!(a >= left && left >= right && right >= b);
            }
        }
    }

    #[test]
    fn source_label_redacts_signed_urls_without_losing_the_path() {
        assert_eq!(
            display_source("https://name:password@example.com/one%20two?token=value#fragment"),
            "https://example.com/one%20two"
        );
        let hash = "a".repeat(40);
        assert_eq!(
            display_source(&format!(
                "magnet:?tr=https%3A%2F%2Fexample.com%2Fprivate&xt=urn:btih:{hash}&dn=archive"
            )),
            format!("magnet:?xt=urn:btih:{hash}")
        );
    }
}
