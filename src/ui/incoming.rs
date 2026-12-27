//! One checklist for external links. Repeated clicks share a row, never a
//! browser receipt. A checkbox is owned by the row, even as new links arrive.
use super::*;
use crate::model::{Submission, normalize_source};
use anyhow::{Result, ensure};
use std::path::Path;

#[derive(Default)]
pub(super) struct Offers {
    pub rows: Vec<Offer>,
    pub cursor: usize,
    pub scroll: ScrollHandle,
    pub editing: bool,
}

pub(super) struct Offer {
    pub source: String,
    pub selected: bool,
    pub receipts: Vec<String>,
    pub repeated: usize,
    pub name: String,
    pub origin: String,
    pub size: Option<u64>,
    // A clipboard or explicit "send" request can outlive an automatic
    // browser handoff for the same resource.
    independent: bool,
}

pub(super) fn describe(source: &str) -> (String, String, Option<u64>) {
    if let Ok(file) = crate::ed2k::FileLink::parse(source) {
        return (file.name, "eD2k".into(), Some(file.size));
    }
    if let Ok(url) = url::Url::parse(source) {
        if url.scheme() == "magnet" {
            let attr = |name: &str| {
                url.query_pairs()
                    .find(|(key, _)| key == name)
                    .map(|(_, v)| v.into_owned())
            };
            let name = attr("dn")
                .filter(|s| !s.is_empty() && crate::model::validate_filename(s).is_ok())
                .unwrap_or_else(|| {
                    attr("xt")
                        .and_then(|s| s.rsplit(':').next().map(str::to_owned))
                        .unwrap_or_else(|| "磁力链接".to_owned())
                });
            let default = if attr("so").is_some() {
                "BT 磁力 · 按链接指定"
            } else {
                "BT 磁力 · 默认全部"
            };
            return (name, default.into(), super::forms::expected_size(source));
        }
        let request = Submission {
            source: source.to_owned(),
            directory: PathBuf::new(),
            filename: None,
            paused: false,
            files: None,
        };
        let name = crate::engine::http::files::planned_name(&request, None)
            .unwrap_or_else(|| "下载文件".into());
        let domain = url.host_str().unwrap_or_default();
        let kind = if crate::engine::http::is_hls(source) {
            "M3U8"
        } else if url.scheme() == "https" {
            "HTTPS"
        } else {
            "HTTP"
        };
        return (name, format!("{kind}  ·  {domain}"), None);
    }
    ("下载文件".into(), String::new(), None)
}

pub(super) type MagnetKey = (String, Option<Vec<usize>>);

pub(super) fn magnet_key(input: &str) -> Option<MagnetKey> {
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "magnet" {
        return None;
    }
    let files = crate::engine::bt::magnet_selection(&url).ok()?;
    let hash = url
        .query_pairs()
        .find(|(k, v)| k == "xt" && v.starts_with("urn:btih:"))?
        .1
        .to_ascii_lowercase();
    Some((hash, files))
}

fn same_source(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    // Name alone is not an identity, nor are different signed URLs.
    if left.starts_with("ed2k:") && right.starts_with("ed2k:") {
        return matches!((crate::ed2k::FileLink::parse(left),crate::ed2k::FileLink::parse(right)),
            (Ok(a),Ok(b)) if a.size==b.size && a.hash==b.hash);
    }
    if left.starts_with("magnet:") && right.starts_with("magnet:") {
        return matches!((magnet_key(left),magnet_key(right)), (Some(a),Some(b)) if a==b);
    }
    false
}

impl Offers {
    fn add(&mut self, source: String, receipt: Option<String>) {
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|row| same_source(&row.source, &source))
        {
            if let Some(id) = receipt {
                if row.receipts.contains(&id) {
                    return;
                }
                row.receipts.push(id);
            } else {
                row.independent = true;
            }
            row.repeated = row.repeated.saturating_add(1);
            return;
        }
        let (name, origin, size) = describe(&source);
        self.rows.push(Offer {
            source,
            selected: true,
            independent: receipt.is_none(),
            receipts: receipt.into_iter().collect(),
            repeated: 1,
            name,
            origin,
            size,
        });
    }

    pub(super) fn from_text(text: &str) -> Option<Self> {
        let mut group = Self::default();
        for line in text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            if group.rows.len() >= 1000 || Path::new(line).is_absolute() {
                return None;
            }
            group.add(normalize_source(line).ok()?, None);
        }
        (!group.rows.is_empty()).then_some(group)
    }

    fn prune(&mut self, mut valid: impl FnMut(&str) -> bool) -> bool {
        let mut changed = false;
        let current = self.rows.get(self.cursor).map(|row| row.source.clone());
        self.rows.retain_mut(|row| {
            let count = row.receipts.len();
            row.receipts.retain(|id| valid(id));
            let lost = count - row.receipts.len();
            changed |= lost != 0;
            row.repeated = row.repeated.saturating_sub(lost).max(1);
            row.independent || !row.receipts.is_empty()
        });
        self.cursor = self
            .rows
            .iter()
            .position(|r| Some(&r.source) == current.as_ref())
            .unwrap_or_else(|| self.cursor.min(self.rows.len().saturating_sub(1)));
        changed
    }

    pub(super) fn request(
        &self,
        directory: &Path,
        filename: &str,
        paused: bool,
    ) -> Result<Request> {
        let mut group = Vec::new();
        for row in self.rows.iter().filter(|row| row.selected) {
            let name = if self.rows.len() == 1 { filename } else { "" };
            let mut items = parse_submissions(&row.source, directory, name, paused)?;
            ensure!(
                items.len() == 1 && items[0].source == row.source,
                "请重新确认下载地址"
            );
            group.push((items.remove(0), row.receipts.clone()));
        }
        ensure!(!group.is_empty(), "请勾选要下载的项目");
        if group.len() == 1 && group[0].1.len() == 1 {
            let (item, mut ids) = group.remove(0);
            return Ok(Request::Capture {
                receipt: ids.remove(0),
                item,
            });
        }
        Ok(Request::ReceiveBatch(group))
    }

    pub(super) fn release(&mut self, profile: &Path, submitted: bool) {
        for row in &mut self.rows {
            for id in row.receipts.drain(..) {
                if !submitted || !row.selected {
                    let _ = crate::bridge::finish(profile, &id, false);
                }
            }
            // A failed admission can be explicitly retried as a manual task.
            row.independent = true;
        }
    }
}

impl Desktop {
    pub(super) fn toggle_offer(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(group) = &mut self.capture
            && let Some(item) = group.rows.get_mut(index)
        {
            item.selected = !item.selected;
            group.cursor = index;
            cx.notify();
        }
    }

    pub(super) fn select_offers(&mut self, all: bool, cx: &mut Context<Self>) {
        if !self.busy
            && let Some(group) = &mut self.capture
        {
            for row in &mut group.rows {
                row.selected = all;
            }
            cx.notify();
        }
    }

    pub(super) fn offer_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(group) = &mut self.capture else {
            return false;
        };
        if group.editing
            || self.busy
            || self
                .form
                .as_ref()
                .is_some_and(|f| f.directory_focused(w, cx))
        {
            return false;
        }
        let index = group.cursor;
        match key {
            "down" | "up" | "home" | "end" => {
                let end = group.rows.len().saturating_sub(1);
                group.cursor = match key {
                    "up" => index.saturating_sub(1),
                    "down" => (index + 1).min(end),
                    "end" => end,
                    _ => 0,
                };
                group.scroll.scroll_to_item(group.cursor);
            }
            "space" => self.toggle_offer(index, cx),
            "a" if ctrl => self.select_offers(true, cx),
            "f2" => self.edit_offer(index, w, cx),
            _ => return false,
        }
        cx.notify();
        cx.stop_propagation();
        w.prevent_default();
        true
    }

    pub(super) fn can_merge(&self) -> bool {
        self.capture.as_ref().is_some_and(|o| !o.editing)
            && self.close_prompt.is_none()
            && self.motion.closing.is_none()
            && self.form.as_ref().is_some_and(|f| f.pending.is_none())
    }

    pub(super) fn incoming_draft(&mut self, draft: Draft, w: &mut Window, cx: &mut Context<Self>) {
        self.inbox.push_back(draft);
        if !self.busy && (!self.modal() || self.can_merge()) {
            self.present_draft(w, cx);
        } else {
            Self::reveal(w);
            self.message("已收到下载链接，当前操作结束后打开", false, cx);
        }
    }

    fn reveal(w: &mut Window) {
        #[cfg(windows)]
        crate::tray::show(w);
        #[cfg(not(windows))]
        w.activate_window();
    }

    pub(super) fn present_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || (self.modal() && !self.can_merge()) {
            return;
        }
        let opened = self.capture.is_some();
        let mut offers = self.capture.take().unwrap_or_default();
        let mut duplicate = None;
        let mut clipboard = false;
        while let Some(draft) = self.inbox.pop_front() {
            let crate::bridge::Incoming { links, receipt } = draft.request;
            if let Some(id) = receipt.as_ref()
                && !crate::bridge::pending(&self.profile, id)
            {
                continue;
            }
            clipboard |= draft.clipboard;
            for raw in links.lines().map(str::trim).filter(|s| !s.is_empty()) {
                let Ok(source) = normalize_source(raw) else {
                    if let Some(id) = &receipt {
                        let _ = crate::bridge::finish(&self.profile, id, false);
                    }
                    continue;
                };
                if let Some(task) = self.store.tasks().iter().find(|t| {
                    !matches!(t.status, Status::Removed | Status::Error)
                        && same_source(&t.source, &source)
                }) {
                    if let Some(id) = receipt.as_ref() {
                        let _ = crate::bridge::finish(&self.profile, id, false);
                    }
                    duplicate = Some(task.gid.clone());
                    continue;
                }
                offers.add(source, receipt.clone());
            }
        }
        if offers.rows.is_empty() && duplicate.is_none() {
            return;
        }
        self.sorting = false;
        Self::reveal(w);
        if offers.rows.is_empty() {
            if let Some(gid) = duplicate {
                self.row_action(&gid, RowAction::Details, w, cx);
                self.message("任务已存在，已打开详情", false, cx);
            }
            return;
        }
        if !opened {
            self.open_new(offers.rows[0].source.clone(), w, cx);
            self.focus.focus(w);
            #[cfg(all(windows, feature = "frame-trace"))]
            if clipboard {
                self.trace_clipboard(true)
            }
        }
        let _ = clipboard;
        self.capture = Some(offers);
        if duplicate.is_some() {
            self.message("已跳过已有任务", false, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_capture(&mut self) {
        if let Some(mut offers) = self.capture.take() {
            offers.release(&self.profile, false);
        }
    }

    pub(super) fn refresh_capture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(offers) = &mut self.capture else {
            return;
        };
        if offers.prune(|id| crate::bridge::pending(&self.profile, id)) {
            if let Some(form) = &mut self.form {
                form.prune_magnet(offers);
            }
            if offers.rows.is_empty() {
                self.capture = None;
                self.dismiss_now(w, cx);
                self.message("浏览器已结束此次接管", false, cx);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Offers, Request, same_source};
    #[test]
    fn one_checklist_preserves_deselected_rows_and_exact_receipts() {
        let mut group = Offers::default();
        let a = "https://example.org/a.zip";
        let b = "https://example.org/b.zip";
        group.add(a.into(), Some("one".into()));
        group.rows[0].selected = false;
        group.add(b.into(), Some("two".into()));
        group.add(a.into(), Some("three".into()));
        assert_eq!(group.rows.len(), 2);
        assert!(!group.rows[0].selected && group.rows[1].selected);
        assert_eq!(group.rows[0].receipts, ["one", "three"]);
        let request = group.request(&std::env::temp_dir(), "", true).unwrap();
        assert!(
            matches!(request,Request::Capture{receipt,item} if receipt=="two" && item.source==b && item.paused)
        );
        assert!(group.prune(|id| id != "one"));
        assert_eq!(group.rows[0].receipts, ["three"]);
        group.prune(|id| id == "two");
        assert_eq!(group.rows[0].source, b);
    }
    #[test]
    fn filenames_and_query_params_cannot_collapse_distinct_downloads() {
        let v=Offers::from_text("https://example.org/a.zip?v=1\nhttps://example.org/a.zip?v=2\nhttps://EXAMPLE.org/a.zip?v=1#x").unwrap();
        assert_eq!(v.rows.len(), 2);
        assert_eq!(v.rows[0].repeated, 2);
        assert!(!v.rows[0].name.contains('='));
        assert!(!v.rows[0].origin.contains('?'));
        assert!(!same_source(&v.rows[0].source, &v.rows[1].source));
        assert!(v.rows.iter().all(|r| r.selected));
    }
    #[test]
    fn clipboard_and_browser_can_share_a_row_without_owning_each_other() {
        let mut v = Offers::from_text("https://example.org/t.zip").unwrap();
        v.add("https://example.org/t.zip".into(), Some("a".into()));
        assert!(v.prune(|_| false));
        assert_eq!(v.rows.len(), 1);
        assert!(v.rows[0].selected);
    }
}
