//! Resolve magnets only on an explicit click. A saved choice belongs to the
//! resource in this form, never to a row position or a browser receipt.
use super::torrent::{Preview, Selection, State};
use super::*;
use crate::model::{Submission, normalize_source};
use anyhow::{Context as _, ensure};
use gpui_component::{scroll::Scrollbar, tooltip::Tooltip};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Picker {
    pub(super) active: Option<Preview>,
    cancel: Option<watch::Sender<bool>>,
    saved: HashMap<incoming::MagnetKey, Selection>,
    manual: Vec<ManualLink>,
    scroll: ScrollHandle,
}

struct ManualLink {
    source: String,
    name: String,
    default: String,
}

impl Picker {
    pub(super) fn set_links(&mut self, text: &str) {
        self.cancel();
        let mut seen = HashSet::new();
        self.manual = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| normalize_source(line).ok())
            .filter(|source| incoming::magnet_key(source).is_some_and(|key| seen.insert(key)))
            .map(|source| {
                let (name, default, _) = incoming::describe(&source);
                ManualLink {
                    source,
                    name,
                    default,
                }
            })
            .collect();
    }

    pub(super) fn has_links(&self) -> bool {
        !self.manual.is_empty()
    }

    fn choice(&self, source: &str) -> Option<&Selection> {
        if self.saved.is_empty() || !source.starts_with("magnet:") {
            return None;
        }
        self.saved.get(&incoming::magnet_key(source)?)
    }

    pub(super) fn summary(&self, source: &str) -> Option<String> {
        self.choice(source).map(Selection::summary)
    }

    pub(super) fn offered_size(&self, row: &incoming::Offer) -> Option<u64> {
        self.choice(&row.source).map(|s| s.size).or(row.size)
    }

    pub(super) fn expected_size(&self, text: &str) -> Option<u64> {
        if let [link] = self.manual.as_slice()
            && !text.trim().contains(['\r', '\n'])
            && let Some(choice) = self.choice(&link.source)
        {
            return Some(choice.size);
        }
        super::expected_size(text)
    }

    // Return a new token for every attempt, including retries of the same URL.
    // The task only owns the receiver, so dropping the form also stops it.
    fn begin(&mut self, source: &str) -> Option<(Rc<str>, watch::Receiver<bool>)> {
        self.cancel();
        let source: Rc<str> = source.into();
        let (state, read) = if let Some(choice) = self.choice(&source) {
            (State::Ready(choice.clone()), None)
        } else {
            let (tx, rx) = watch::channel(false);
            self.cancel = Some(tx);
            (State::Loading, Some((source.clone(), rx)))
        };
        self.active = Some(Preview {
            source,
            multiple: false,
            state,
        });
        read
    }

    fn cancel(&mut self) {
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(true);
        }
        self.active = None;
    }

    fn finish(&mut self, token: &Rc<str>, result: Result<Vec<(usize, String, u64, bool)>>) -> bool {
        let Some(active) = self
            .active
            .as_mut()
            .filter(|p| Rc::ptr_eq(&p.source, token) && matches!(p.state, State::Loading))
        else {
            return false;
        };
        self.cancel = None;
        active.state = match result {
            Ok(rows) if !rows.iter().any(|(_, _, size, _)| *size > 0) => {
                State::Failed("磁力链接中没有可下载的文件".into())
            }
            Ok(rows) if !rows.windows(2).all(|pair| pair[0].0 < pair[1].0) => {
                State::Failed("磁力文件编号重复或顺序无效".into())
            }
            Ok(rows) => State::Ready(Selection::from_rows(rows)),
            Err(error) => State::Failed(panels::error_summary(&error.to_string())),
        };
        true
    }

    fn toggle(&mut self, index: Option<usize>) {
        if let Some(Preview {
            state: State::Ready(list),
            ..
        }) = &mut self.active
        {
            list.toggle(index);
        }
    }

    fn save(&mut self) -> Result<()> {
        let active = self.active.as_ref().context("请先选择磁力链接")?;
        ensure!(active.can_submit(), "请至少选择一个非空文件");
        let key = incoming::magnet_key(&active.source).context("请重新确认磁力链接")?;
        if let State::Ready(choice) = &active.state
            && let Some(indices) = Self::explicit_indices(&key, choice)
        {
            // Validate BEP 53 limits before leaving this editable list. The
            // session still needs the exact original URL for its receipt.
            crate::engine::bt::selected_source(&active.source, &indices)?;
        }
        if let Some(Preview {
            state: State::Ready(choice),
            ..
        }) = self.active.take()
        {
            self.saved.insert(key, choice);
        }
        Ok(())
    }

    fn explicit_indices(key: &incoming::MagnetKey, choice: &Selection) -> Option<Vec<usize>> {
        // Unrestricted "all" does not need a potentially huge index list.
        // An explicit "all" overrides a narrower original so= selection.
        (!choice.all_selected() || key.1.is_some()).then(|| choice.indices())
    }

    fn apply_to(&self, item: &mut Submission) {
        if !self.saved.is_empty()
            && item.source.starts_with("magnet:")
            && let Some(key) = incoming::magnet_key(&item.source)
            && let Some(choice) = self.saved.get(&key)
        {
            item.files = Self::explicit_indices(&key, choice);
        }
    }

    pub(super) fn apply(&self, request: &mut Request) -> Result<()> {
        ensure!(self.active.is_none(), "请先确认选择或返回下载列表");
        match request {
            Request::Engine(Command::Add(items)) => {
                for item in items {
                    self.apply_to(item);
                }
            }
            Request::ReceiveBatch(batch) => {
                for row in batch {
                    self.apply_to(&mut row.item);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Form {
    pub(in crate::ui) fn prune_magnet(&mut self, offers: &incoming::Offers) {
        if let Some(active) = &self.magnets.active
            && !offers
                .rows
                .iter()
                .any(|row| row.source == active.source.as_ref())
        {
            self.magnets.cancel();
        }
    }
}

pub(super) fn select_button(source: &str, index: usize, cx: &Context<Desktop>) -> Stateful<Div> {
    let source = source.to_owned();
    row()
        .id(("select-magnet", index))
        .h(px(28.))
        .px(px(8.))
        .gap(px(5.))
        .flex_shrink_0()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(rgb(BLUE))
        .hover(|d| d.bg(rgb(PALE)))
        .active(|d| d.bg(rgb(0xd6e6fc)))
        .child(icon("list", 15., BLUE))
        .child("选择文件")
        .tooltip(|w, cx| Tooltip::new("连接 BT 节点获取文件列表").build(w, cx))
        .on_click(cx.listener(move |this, _, w, cx| this.select_magnet(&source, w, cx)))
}

impl Picker {
    pub(super) fn manual_view(&self, cx: &Context<Desktop>) -> Div {
        let list = col()
            .id("manual-magnets")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(self.manual.iter().enumerate().map(|(index, link)| {
                row()
                    .h(px(34.))
                    .flex_shrink_0()
                    .pl(px(10.))
                    .pr(px(14.))
                    .gap(px(8.))
                    .text_size(px(13.))
                    .child(icon("torrent", 16., 0x7253ce))
                    .child(filename::label(("manual-magnet", index), &link.name).flex_1())
                    .child(
                        options::muted(
                            self.summary(&link.source)
                                .unwrap_or_else(|| link.default.clone()),
                        )
                        .flex_shrink_0(),
                    )
                    .child(select_button(&link.source, index, cx))
            }));
        div()
            .w_full()
            .relative()
            .rounded(px(9.))
            .border_1()
            .border_color(rgba(0x7796c238))
            .bg(glass::tint(163., 0xffffffed, 0xf7fbff95))
            .h(px(self.manual.len().min(2) as f32 * 34. + 2.))
            .overflow_hidden()
            .child(list)
            .child(Scrollbar::vertical(&self.scroll))
    }
}

impl Desktop {
    pub(super) fn select_magnet(&mut self, source: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|f| f.pending.is_none()) else {
            return;
        };
        if self.busy || self.motion.closing.is_some() || !source.starts_with("magnet:") {
            return;
        }
        // Validate the actual source, since a browser row may have expired
        // between rendering its button and dispatching the click.
        if let Some(offers) = self.capture.as_ref().filter(|o| !o.editing) {
            if !offers.rows.iter().any(|row| row.source == source) {
                return;
            }
        } else if !form.magnets.manual.iter().any(|link| link.source == source) {
            return;
        }
        self.focus.focus(w);
        form.error = None;
        cx.notify();
        let Some((token, cancel)) = form.magnets.begin(source) else {
            return;
        };
        let profile = self.profile.clone();
        let source = source.to_owned();
        let network = self.store.settings().extra.network.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::engine::bt::inspect_magnet(profile, source, network, cancel)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = &mut this.form
                    && form.magnets.finish(&token, result)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn finish_magnet(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        if save {
            if !form
                .magnets
                .active
                .as_ref()
                .is_some_and(Preview::can_submit)
            {
                return;
            }
            if let Err(error) = form.magnets.save() {
                form.error = Some(panels::error_summary(&error.to_string()));
                cx.notify();
                return;
            }
            if let Fields::New { links, .. } = &form.fields {
                form.expected_bytes = form.magnets.expected_size(&links.read(cx).value());
            }
        } else {
            form.magnets.cancel();
        }
        form.error = None;
        self.focus.focus(w);
        cx.notify();
    }

    pub(in crate::ui) fn magnet_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self.form.as_mut().filter(|f| f.magnets.active.is_some()) else {
            return false;
        };
        match key {
            "escape" => self.finish_magnet(false, w, cx),
            "enter" if ctrl => self.finish_magnet(true, w, cx),
            "a" if ctrl => {
                if let Some(Preview {
                    state: State::Ready(list),
                    ..
                }) = &form.magnets.active
                    && !list.all_selected()
                {
                    form.magnets.toggle(None);
                    form.error = None;
                    cx.notify();
                }
            }
            _ => return true,
        }
        w.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn magnet_view(&self, preview: &Preview, cx: &Context<Self>) -> AnyElement {
        self.file_picker(preview, None, cx)
    }

    pub(in crate::ui) fn reselect_view(
        &self,
        task: &Task,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let draft = self.bt_reselect.as_ref()?;
        (draft.preview.source.as_ref() == task.gid)
            .then(|| self.file_picker(&draft.preview, Some(task), cx))
    }

    fn file_picker(
        &self,
        preview: &Preview,
        task: Option<&Task>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editing = task.is_some();
        let name = task.map_or_else(|| incoming::describe(&preview.source).0, |t| t.name.clone());
        let finish = |save| {
            cx.listener(move |this, _: &ClickEvent, w, cx| {
                if editing {
                    this.finish_reselect(save, w, cx);
                } else {
                    this.finish_magnet(save, w, cx);
                }
            })
        };
        let ready = matches!(preview.state, State::Ready(_));
        let failed = matches!(preview.state, State::Failed(_));
        let can_save = preview.can_submit();
        let error = if editing {
            self.bt_reselect.as_ref().and_then(|d| d.error.as_ref())
        } else {
            self.form.as_ref().and_then(|f| f.error.as_ref())
        };
        let hint = if let Some(error) = error {
            options::muted(error.clone())
                .text_color(rgb(RED))
                .line_clamp(2)
        } else if let Some(task) = task {
            options::muted(if !ready {
                "仅从本机读取文件列表"
            } else if matches!(task.status, Status::Paused | Status::Error) {
                "更改后任务暂停，已下载的文件会保留"
            } else if task.status == Status::Complete {
                "补选或文件缺失时重新排队，保留已下载文件"
            } else {
                "更改后重新排队，已下载的文件会保留"
            })
        } else if ready {
            options::muted("确认后返回新建下载")
        } else {
            options::muted("仅获取文件列表")
        };
        let content = if ready {
            preview.view(10, cx)
        } else {
            let (glyph, color, title, detail) = match &preview.state {
                State::Failed(reason) => ("alert", RED, "无法获取文件列表", reason.as_str()),
                _ if editing => (
                    "clock",
                    BLUE,
                    "正在读取文件列表…",
                    "正在核对种子信息和已选文件，可随时取消。",
                ),
                _ => (
                    "clock",
                    BLUE,
                    "正在获取磁力文件列表…",
                    "正在连接 BT 节点。可随时取消，尚未添加下载任务。",
                ),
            };
            options::group()
                .h(px(164.))
                .px(px(16.))
                .items_center()
                .justify_center()
                .gap(px(12.))
                .child(icon(glyph, 30., color))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(options::muted(detail.to_owned()).line_clamp(3))
                .into_any_element()
        };
        let source = preview.source.clone();
        floating_panel(620.)
            .child(
                row()
                    .h(px(66.))
                    .px(px(24.))
                    .gap(px(16.))
                    .child(panels::panel_title("torrent", "选择文件", BLUE))
                    .child(
                        filename::label("magnet-title", &name)
                            .text_size(px(12.))
                            .text_color(rgb(GRAY))
                            .flex_1(),
                    )
                    .child(
                        row()
                            .id("close-magnet")
                            .flex_shrink_0()
                            .size(px(30.))
                            .rounded_full()
                            .bg(glass::clear())
                            .shadow(glass::soft_shadow())
                            .justify_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(PALE)))
                            .child(icon("close", 17., GRAY))
                            .on_click(finish(false)),
                    ),
            )
            .child(div().px(px(24.)).child(content))
            .child(
                panels::footer()
                    .child(hint.min_w_0().flex_1())
                    .child(
                        button(
                            "back-magnet",
                            if ready || editing {
                                "取消"
                            } else if failed {
                                "返回"
                            } else {
                                "取消解析"
                            },
                            false,
                        )
                        .on_click(finish(false)),
                    )
                    .when(failed, |d| {
                        let retry = if editing {
                            "重新读取"
                        } else {
                            "重新解析"
                        };
                        d.child(button("retry-magnet", retry, true).on_click(cx.listener(
                            move |this, _, w, cx| {
                                if editing {
                                    this.open_reselect(w, cx);
                                } else {
                                    this.select_magnet(&source, w, cx);
                                }
                            },
                        )))
                    })
                    .when(ready, |d| {
                        d.child(
                            button(
                                "save-magnet",
                                if editing {
                                    "保存选择"
                                } else {
                                    "确认选择"
                                },
                                true,
                            )
                            .when(!can_save, |d| d.opacity(0.5).cursor_default())
                            .when(can_save, |d| d.on_click(finish(true))),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Picker, Request, Result, parse_submissions};
    use crate::ui::incoming::Offers;

    const FIRST: &str = "magnet:?xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584&so=4";
    const SECOND: &str = "magnet:?xt=urn:btih:3333333333333333333333333333333333333333";

    fn files() -> Vec<(usize, String, u64, bool)> {
        vec![(1, "甲".into(), 3, false), (4, "乙".into(), 9, true)]
    }

    #[test]
    fn each_magnet_keeps_its_own_files_and_original_browser_receipt() -> Result<()> {
        let mut offers = Offers::from_text(&format!("{FIRST}\n{SECOND}")).unwrap();
        offers.rows[0].receipts.push("receipt-a".into());
        offers.rows[1].receipts.push("receipt-b".into());
        let request = |offers: &Offers| offers.request(&std::env::temp_dir(), "", true);
        let mut picker = Picker::default();
        let mut untouched = request(&offers)?;
        picker.apply(&mut untouched)?;
        assert!(
            matches!(untouched, Request::ReceiveBatch(batch) if batch.iter().all(|row|row.item.files.is_none()))
        );

        let (first, _rx) = picker.begin(FIRST).unwrap();
        assert!(picker.finish(&first, Ok(files())));
        picker.toggle(None);
        picker.save()?;
        let (second, _rx) = picker.begin(SECOND).unwrap();
        assert!(picker.finish(&second, Ok(files())));
        picker.save()?;
        offers.rows.reverse();
        let mut batch = request(&offers)?;
        picker.apply(&mut batch)?;
        let Request::ReceiveBatch(batch) = batch else {
            panic!("expected batch")
        };
        assert_eq!(batch[0].item.source, SECOND);
        assert_eq!(batch[0].item.files.as_deref(), Some(&[4][..]));
        assert_eq!(batch[0].receipts, ["receipt-b"]);
        assert_eq!(batch[1].item.source, FIRST);
        assert_eq!(batch[1].item.files.as_deref(), Some(&[1, 4][..]));
        assert_eq!(batch[1].receipts, ["receipt-a"]);

        offers.rows[0].selected = false;
        assert!(picker.begin(FIRST).is_none());
        picker.toggle(None);
        assert!(picker.save().is_err());
        assert!(picker.apply(&mut request(&offers)?).is_err());
        picker.cancel();
        let mut single = request(&offers)?;
        picker.apply(&mut single)?;
        let Request::ReceiveBatch(single) = single else {
            panic!("expected one task")
        };
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].receipts, ["receipt-a"]);
        assert_eq!(single[0].item.source, FIRST);
        assert_eq!(single[0].item.files, Some(vec![1, 4]));
        Ok(())
    }

    #[test]
    fn cancelled_or_retried_reads_cannot_replace_the_current_files() -> Result<()> {
        let mut picker = Picker::default();
        let (stale, rx) = picker.begin(FIRST).unwrap();
        picker.cancel();
        assert!(*rx.borrow() || rx.has_changed().is_err());
        let (attempt, _rx) = picker.begin(FIRST).unwrap();
        assert!(!picker.finish(&stale, Ok(files())));
        assert!(picker.finish(&attempt, Err(anyhow::anyhow!("解析失败"))));
        assert!(picker.save().is_err());
        let (retry, _rx) = picker.begin(FIRST).unwrap();
        assert!(!picker.finish(&attempt, Ok(files())));
        assert!(picker.finish(&retry, Ok(files())));
        picker.save()?;
        let mut manual = Request::Engine(Command::Add(parse_submissions(
            &format!("{SECOND}\n{FIRST}"),
            &std::env::temp_dir(),
            "",
            false,
        )?));
        picker.apply(&mut manual)?;
        assert!(
            matches!(manual,Request::Engine(Command::Add(items)) if items[0].files.is_none() && items[1].files==Some(vec![4]))
        );
        Ok(())
    }

    #[test]
    fn magnet_encodings_share_manual_picker_and_saved_selection() -> Result<()> {
        let hex = "magnet:?xt=urn:btih:000102030405060708090a0b0c0d0e0f10111213";
        let alias = "magnet:?xt=urn:btih:AAAQEAYEAUDAOCAJBIFQYDIOB4IBCEQT";
        let mut picker = Picker::default();
        picker.set_links(&format!("{hex}\n{alias}\n{alias}&so=1"));
        assert_eq!(picker.manual.len(), 2);
        let (token, _rx) = picker.begin(hex).unwrap();
        assert!(picker.finish(&token, Ok(files())));
        picker.save()?;
        picker.set_links(alias);
        assert_eq!(picker.expected_size(alias), Some(9));
        let offers = Offers::from_text(&format!("{alias}&xl=5000")).unwrap();
        assert_eq!(picker.offered_size(&offers.rows[0]), Some(9));
        assert!(picker.choice(&format!("{alias}&so=1")).is_none());
        Ok(())
    }

    #[test]
    fn manual_edits_cancel_the_read_and_keep_saved_files_by_identity() -> Result<()> {
        let mut picker = Picker::default();
        picker.set_links(SECOND);
        assert!(picker.has_links() && picker.active.is_none());
        let (stale, rx) = picker.begin(SECOND).unwrap();
        picker.set_links(FIRST);
        assert!(*rx.borrow());
        picker.set_links(SECOND);
        assert!(!picker.finish(&stale, Ok(files())));

        let (current, _rx) = picker.begin(SECOND).unwrap();
        let all = vec![(1, "甲".into(), 3, true), (4, "乙".into(), 9, true)];
        assert!(picker.finish(&current, Ok(all)));
        picker.save()?;
        let mut items = parse_submissions(SECOND, &std::env::temp_dir(), "", false)?;
        picker.apply_to(&mut items[0]);
        assert!(items[0].files.is_none());
        assert_eq!(picker.expected_size(SECOND), Some(12));

        assert!(picker.begin(SECOND).is_none());
        picker.toggle(Some(0));
        picker.save()?;
        let edited = format!("{SECOND}&dn=renamed&xl=12");
        picker.set_links(&edited);
        assert_eq!(picker.expected_size(&edited), Some(9));
        let mut items = parse_submissions(&edited, &std::env::temp_dir(), "", false)?;
        picker.apply_to(&mut items[0]);
        assert_eq!(items[0].source, edited);
        assert_eq!(items[0].files.as_deref(), Some(&[4][..]));
        Ok(())
    }

    #[test]
    fn oversized_explicit_selection_stays_editable_instead_of_becoming_a_whole_download()
    -> Result<()> {
        let mut picker = Picker::default();
        let (token, _rx) = picker.begin(SECOND).unwrap();
        let rows = (0..4098).map(|i| (i, i.to_string(), 1, true)).collect();
        assert!(picker.finish(&token, Ok(rows)));
        picker.toggle(Some(0));
        assert!(picker.save().is_err());
        picker.toggle(Some(1));
        picker.save()?;
        let mut items = parse_submissions(SECOND, &std::env::temp_dir(), "", false)?;
        picker.apply_to(&mut items[0]);
        let indices = items[0].files.as_ref().unwrap();
        assert_eq!((indices.len(), indices[0], indices[4095]), (4096, 2, 4097));
        Ok(())
    }
}
