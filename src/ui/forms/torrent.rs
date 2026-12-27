//! Select visible torrent files without exposing protocol padding indices.
use super::*;
use crate::model::Submission;
use anyhow::{Context as _, ensure};
use gpui_component::{scroll::Scrollbar, tooltip::Tooltip};
use std::{path::Path, rc::Rc};

pub(super) struct Preview {
    // Allocation identity distinguishes stale reads, even A -> B -> A.
    pub(super) source: Rc<str>,
    pub(super) multiple: bool,
    pub(super) state: State,
}

pub(super) enum State {
    Confirm,
    Loading,
    Failed(String),
    Ready(Selection),
}

#[derive(Clone)]
pub(super) struct Selection {
    // Local torrents use visible row numbers. Magnets use protocol indices,
    // which can skip hidden padding files. Share names when reopening a draft.
    files: Rc<[(usize, String, u64)]>,
    selected: Vec<bool>,
    count: usize,
    pub(super) size: u64,
    scroll: UniformListScrollHandle,
}

fn is_torrent(text: &str) -> bool {
    let path = Path::new(text);
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("torrent"))
}

// A batch can also contain HTTP links and magnets. Keep a partial selection
// attached to the same torrent when the user adds more lines or reorders them.
fn target<'a>(text: &'a str, current: Option<&str>) -> Option<(&'a str, bool)> {
    let mut paths = text.lines().map(str::trim).filter(|s| is_torrent(s));
    let mut source = paths.next()?;
    let mut multiple = false;
    for path in paths {
        multiple |= path != source;
        if Some(path) == current {
            source = path;
        }
    }
    Some((source, multiple))
}

pub(super) fn apply_selection(tasks: &mut [Submission], preview: Option<&Preview>) -> Result<()> {
    let Some(preview) = preview else {
        ensure!(
            !tasks.iter().any(|t| is_torrent(&t.source)),
            "请等待种子文件列表加载"
        );
        return Ok(());
    };
    let task = tasks
        .iter_mut()
        .find(|task| task.source == preview.source.as_ref())
        .context("种子路径已更改，请重新选择文件")?;
    let selection = match &preview.state {
        State::Ready(selection) => selection,
        State::Failed(error) => anyhow::bail!("{error}"),
        State::Confirm => anyhow::bail!("请先确认读取种子"),
        State::Loading => anyhow::bail!("正在读取种子，请稍候"),
    };
    ensure!(selection.size > 0, "请至少选择一个非空文件");
    task.files = Some(selection.indices());
    Ok(())
}

impl Desktop {
    pub(super) fn refresh_torrent(&mut self, cx: &mut Context<Self>) {
        let Some(Form {
            fields: Fields::New { links, .. },
            torrent,
            ..
        }) = &mut self.form
        else {
            return;
        };
        let text = links.read(cx).value();
        let current = torrent.as_ref().map(|p| p.source.as_ref());
        let Some((path, multiple)) = target(&text, current) else {
            if torrent.take().is_some() {
                cx.notify();
            }
            return;
        };
        if let Some(p) = torrent.as_mut().filter(|p| p.source.as_ref() == path) {
            if p.multiple != multiple {
                p.multiple = multiple;
                cx.notify();
            }
            return;
        }
        *torrent = Some(Preview {
            source: path.into(),
            multiple,
            state: State::Confirm,
        });
        // Pasting a network share must never contact it automatically.
        if path.starts_with("\\\\") || path.starts_with("//") {
            cx.notify();
        } else {
            self.read_torrent(cx);
        }
    }

    fn read_torrent(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let Some(p) = &mut form.torrent else { return };
        form.error = None;
        p.state = State::Loading;
        let source = p.source.clone();
        let path = PathBuf::from(source.as_ref());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(windows)]
                    {
                        crate::model::validate_directory(path.parent().context("种子目录无效")?)?;
                        crate::model::validate_filename(
                            path.file_name()
                                .and_then(|s| s.to_str())
                                .context("种子文件名无效")?,
                        )?;
                    }
                    let files = crate::engine::bt::inspect(&path)?;
                    ensure!(
                        files.iter().any(|(_, len)| *len > 0),
                        "种子中没有可下载的文件"
                    );
                    Ok::<_, anyhow::Error>(files)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(form) = &mut this.form else { return };
                let Some(p) = form
                    .torrent
                    .as_mut()
                    .filter(|p| Rc::ptr_eq(&p.source, &source))
                else {
                    return;
                };
                p.state = match result {
                    Ok(files) => State::Ready(Selection::new(files)),
                    Err(e) => State::Failed(e.to_string()),
                };
                form.error = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_file(&mut self, source: &Rc<str>, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|f| f.pending.is_none()) else {
            return;
        };
        if let Some(Preview {
            source: active,
            state: State::Ready(list),
            ..
        }) = form.magnets.active.as_mut().or(form.torrent.as_mut())
            && Rc::ptr_eq(active, source)
        {
            list.toggle(index);
            form.error = None;
            cx.notify();
        }
    }
}

impl Preview {
    pub(super) fn can_submit(&self) -> bool {
        matches!(&self.state, State::Ready(list) if list.size > 0)
    }

    pub(super) fn view(&self, max_rows: usize, cx: &Context<Desktop>) -> AnyElement {
        let (label, action) = match &self.state {
            State::Ready(list) => return list.view(self, max_rows, cx),
            State::Confirm => ("此路径可能位于网络共享，请确认后读取。", Some("读取种子")),
            State::Loading => ("正在读取种子文件…", None),
            State::Failed(message) => (message.as_str(), Some("重新读取")),
        };
        let failed = matches!(self.state, State::Failed(_));
        row()
            .h(px(44.))
            .bg(if failed {
                glass::tint(122., 0xffeff2dd, 0xffe6eba8)
            } else {
                glass::clear()
            })
            .rounded(px(9.))
            .px(px(12.))
            .gap(px(8.))
            .text_size(px(13.))
            .text_color(rgb(if failed { 0xbf354b } else { 0x425370 }))
            .child(if failed {
                icon("alert", 16., RED)
            } else {
                icon("torrent", 16., BLUE)
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .line_height(px(17.))
                    .line_clamp(2)
                    .child(label.to_owned()),
            )
            .when_some(action, |el, action| {
                el.child(
                    link_button("inspect", "retry", action)
                        .on_click(cx.listener(|this, _, _, cx| this.read_torrent(cx))),
                )
            })
            .into_any_element()
    }
}

impl Selection {
    fn new(files: Vec<(String, u64)>) -> Self {
        Self::from_rows(
            files
                .into_iter()
                .enumerate()
                .map(|(i, (name, len))| (i, name, len, true)),
        )
    }

    pub(super) fn from_rows(rows: impl IntoIterator<Item = (usize, String, u64, bool)>) -> Self {
        let rows = rows.into_iter();
        let mut selected = Vec::with_capacity(rows.size_hint().0);
        let mut count = 0;
        let mut size = 0;
        let files = rows
            .map(|(id, name, len, checked)| {
                selected.push(checked);
                if checked {
                    size += len;
                    count += 1;
                }
                (id, name, len)
            })
            .collect();
        Self {
            selected,
            count,
            size,
            files,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub(super) fn indices(&self) -> Vec<usize> {
        self.files
            .iter()
            .zip(&self.selected)
            .filter_map(|((id, _, _), &checked)| checked.then_some(*id))
            .collect()
    }

    pub(super) fn summary(&self) -> String {
        format!(
            "已选 {} / {} 项 · {}",
            self.count,
            self.files.len(),
            bytes(self.size)
        )
    }

    pub(super) fn all_selected(&self) -> bool {
        self.count == self.files.len()
    }

    pub(super) fn toggle(&mut self, index: Option<usize>) {
        if let Some(index) = index {
            if let Some(value) = self.selected.get_mut(index) {
                *value = !*value;
                if *value {
                    self.size += self.files[index].2;
                    self.count += 1;
                } else {
                    self.size -= self.files[index].2;
                    self.count -= 1;
                }
            }
        } else {
            let checked = !self.all_selected();
            self.selected.fill(checked);
            self.count = if checked { self.files.len() } else { 0 };
            self.size = if checked {
                self.files.iter().map(|(_, _, n)| *n).sum()
            } else {
                0
            };
        }
    }

    fn view(&self, preview: &Preview, max_rows: usize, cx: &Context<Desktop>) -> AnyElement {
        let (count, size) = (self.count, self.size);
        let all = self.files.len();
        let source = preview.source.clone();
        let rendered = source.clone();
        let items = uniform_list(
            "torrent-files",
            all,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(Preview {
                    state: State::Ready(list),
                    source,
                    ..
                }) = this
                    .form
                    .as_ref()
                    .and_then(|f| f.magnets.active.as_ref().or(f.torrent.as_ref()))
                else {
                    return vec![];
                };
                if !Rc::ptr_eq(source, &rendered) {
                    return vec![];
                }
                range.map(|i| list.item(i, source.clone(), cx)).collect()
            }),
        )
        .track_scroll(self.scroll.clone())
        .size_full();
        let summary = row()
            .gap(px(9.))
            .text_color(rgb(0x425370))
            .when(size == 0, |d| {
                d.child(div().text_color(rgb(RED)).child("请至少选择一个非空文件"))
            })
            .child(format!("已选 {count} / {all} 项"))
            .child(div().w(px(1.)).h(px(12.)).bg(rgba(0x6593cc38)))
            .child(
                div()
                    .text_color(rgb(BLUE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(bytes(size)),
            );
        col()
            .rounded(px(9.))
            .overflow_hidden()
            .border_1()
            .border_color(rgba(0x7796c238))
            .bg(glass::tint(163., 0xffffffed, 0xf7fbff95))
            .text_size(px(13.))
            .child(
                row()
                    .h(px(32.))
                    .rounded_t(px(8.))
                    .bg(glass::tint(110., 0xcfe6ff80, 0xe1efff55))
                    .pl(px(10.))
                    .pr(px(16.))
                    .gap(px(10.))
                    .child(
                        row()
                            .id("torrent-all")
                            .gap(px(8.))
                            .h_full()
                            .cursor_pointer()
                            .text_color(rgb(0x364964))
                            .hover(|d| d.text_color(rgb(BLUE)))
                            .child(check(count == all, count > 0 && count < all))
                            .child(if count == all {
                                "取消全选"
                            } else {
                                "全选"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_file(&source, None, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(GRAY))
                            .truncate()
                            .when(preview.multiple, |el| {
                                let name = Path::new(preview.source.as_ref())
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy();
                                el.child(format!("其他种子下载全部 · {name}"))
                            }),
                    )
                    .child(summary),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(all.min(max_rows) as f32 * 28.))
                    .overflow_hidden()
                    .child(items)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
            .into_any_element()
    }

    fn item(&self, i: usize, source: Rc<str>, cx: &Context<Desktop>) -> Stateful<Div> {
        let (_, name, len) = &self.files[i];
        let title = name.clone();
        row()
            .id(("torrent-file", i))
            .h(px(28.))
            .w_full()
            .pl(px(10.))
            .pr(px(16.))
            .gap(px(8.))
            .cursor_pointer()
            .when(i + 1 == self.files.len(), |el| el.rounded_b(px(8.)))
            .hover(|el| el.bg(rgba(0xb6dcff55)))
            .active(|el| el.bg(rgba(0x96c9ff65)))
            .child(check(self.selected[i], false))
            .child(icon(
                "file",
                15.,
                if self.selected[i] { 0x728db5 } else { 0x97a6bb },
            ))
            .text_color(rgb(if self.selected[i] { INK } else { GRAY }))
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(GRAY))
                    .child(bytes(*len)),
            )
            .tooltip(move |w, cx| Tooltip::new(title.clone()).max_w(px(540.)).build(w, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(&source, Some(i), cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Preview, Result, Selection, State, apply_selection, parse_submissions, target};

    fn path(name: &str) -> String {
        std::env::temp_dir().join(name).display().to_string()
    }

    #[test]
    fn magnet_selection_keeps_protocol_indices_and_initial_choices() {
        let mut list = Selection::from_rows(vec![
            (0, "前言".into(), 10, false),
            (2, "正片".into(), 500, true),
            (5, "字幕".into(), 20, true),
        ]);
        assert_eq!((list.count, list.size), (2, 520));
        assert_eq!(list.indices(), [2, 5]);
        list.toggle(Some(1));
        assert_eq!((list.count, list.size), (1, 20));
        assert_eq!(list.indices(), [5]);
        list.toggle(None);
        assert_eq!(list.indices(), [0, 2, 5]);
        list.toggle(None);
        assert_eq!((list.count, list.size), (0, 0));
        assert!(list.indices().is_empty());
    }

    #[test]
    fn selection_stays_on_the_same_source_in_a_mixed_batch() -> Result<()> {
        let first = path("第一部.TORRENT");
        let other = path("second.torrent");
        let mixed = format!("https://example.org/movie.torrent\n{other}\n {first} \n{first}");
        assert_eq!(target(&mixed, Some(&first)), Some((first.as_str(), true)));
        assert_eq!(target("https://example.org/movie.torrent", None), None);
        assert_eq!(
            target(&format!("  {first}\r\n{first}"), None),
            Some((first.as_str(), false))
        );
        let mut tasks = parse_submissions(&mixed, &std::env::temp_dir(), "", true)?;
        let mut list = Selection::new(vec![("a".into(), 11), ("b".into(), 2), ("c".into(), 7)]);
        list.toggle(Some(1));
        assert_eq!((list.count, list.size), (2, 18));
        let preview = Preview {
            source: first.into(),
            multiple: true,
            state: State::Ready(list),
        };
        apply_selection(&mut tasks, Some(&preview))?;
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[2].files.as_deref(), Some(&[0, 2][..]));
        assert!(tasks.iter().all(|task| task.paused));
        assert!(tasks[..2].iter().all(|task| task.files.is_none()));
        Ok(())
    }

    #[test]
    fn never_submit_all_when_selection_is_empty_or_preview_is_stale() -> Result<()> {
        let src = path("example.torrent");
        let mut tasks = parse_submissions(&src, &std::env::temp_dir(), "", false)?;
        let mut preview = Preview {
            source: src.into(),
            multiple: false,
            state: State::Loading,
        };
        assert!(apply_selection(&mut tasks, None).is_err());
        assert!(apply_selection(&mut tasks, Some(&preview)).is_err());
        let mut list = Selection::new(vec![("blank".into(), 0), ("movie".into(), 10)]);
        list.toggle(None);
        assert_eq!((list.count, list.size), (0, 0));
        list.toggle(Some(0));
        preview.state = State::Ready(list);
        assert!(!preview.can_submit());
        assert!(apply_selection(&mut tasks, Some(&preview)).is_err());
        if let State::Ready(list) = &mut preview.state {
            list.toggle(None);
        }
        assert!(preview.can_submit());
        tasks[0].source = path("changed.torrent");
        assert!(apply_selection(&mut tasks, Some(&preview)).is_err());
        assert!(tasks[0].files.is_none());
        Ok(())
    }
}
