//! One checklist for external links. Repeated clicks share a row, never a
//! browser receipt. A checkbox is owned by the row, even as new links arrive.
use super::*;
pub(super) use crate::model::{MagnetKey, magnet_key};
use crate::model::{SourceKey, Submission, normalize_source, source_key, variant_origin};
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
    key: SourceKey,
    pub selected: bool,
    pub receipts: Vec<String>,
    pub repeated: usize,
    pub name: String,
    pub origin: String,
    pub size: Option<u64>,
    pub media: bool,
    pub choice: Option<inspect::Choice>,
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
        let kind = if crate::engine::http::is_dash(source) {
            "DASH"
        } else if crate::engine::http::is_media(source) {
            "HLS"
        } else if url.scheme() == "https" {
            "HTTPS"
        } else {
            "HTTP"
        };
        return (name, format!("{kind}  ·  {domain}"), None);
    }
    ("下载文件".into(), String::new(), None)
}

fn same_source(left: &str, right: &str) -> bool {
    // A new click on the original manifest can reveal an existing choice.
    // Two explicitly different variants must still be allowed to coexist.
    if left == right || variant_origin(left) == right {
        return true;
    }
    // Name alone is not an identity, nor are different signed URLs.
    ((left.starts_with("ed2k:") && right.starts_with("ed2k:"))
        || (left.starts_with("magnet:") && right.starts_with("magnet:")))
        && source_key(left) == source_key(right)
}

impl Offers {
    fn add(&mut self, source: String, receipt: Option<String>) {
        let key = source_key(&source);
        if let Some(row) = self.rows.iter_mut().find(|row| row.key == key) {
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
            media: crate::engine::http::is_media(&source),
            choice: None,
            source,
            key,
            selected: true,
            independent: receipt.is_none(),
            receipts: receipt.into_iter().collect(),
            repeated: 1,
            name,
            origin,
            size,
        });
    }

    // A receipt can expire and shift all subsequent indices while the
    // manifest is loading. Never attach the reply to a saved row number.
    pub(super) fn choose_media(&mut self, source: &str, choice: inspect::Choice) -> bool {
        if let Some(offer) = self.rows.iter_mut().find(|row| row.source == source)
            && offer.media
            && choice.applies_to(source)
        {
            offer.choice = Some(choice);
            return true;
        }
        false
    }

    pub(super) fn retain_choice(&mut self, choice: inspect::Choice) {
        if let Some(row) = self.rows.iter_mut().find(|row| {
            row.media && row.source == variant_origin(&row.source) && choice.applies_to(&row.source)
        }) {
            row.choice = Some(choice);
        }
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
            if let Some(choice) = &row.choice {
                choice.apply(&mut items[0])?;
            }
            group.push(crate::session::IncomingTask {
                item: items.remove(0),
                receipts: row.receipts.clone(),
                independent: row.independent,
            });
        }
        ensure!(!group.is_empty(), "请勾选要下载的项目");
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
            || self.inspect.is_some()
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
            "enter" if !ctrl && group.rows.get(index).is_some_and(|row| row.media) => {
                let source = group.rows[index].source.clone();
                self.inspect_offer(&source, w, cx);
            }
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
            } else if self
                .inspect
                .as_ref()
                .is_some_and(|editor| !offers.rows.iter().any(|row| row.source == editor.origin()))
            {
                self.inspect = None;
                self.focus.focus(w);
                self.message("浏览器已撤回此链接，其他选择已保留", false, cx);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Offers, Request, same_source};
    const HEX: &str = "magnet:?xt=urn:btih:000102030405060708090a0b0c0d0e0f10111213";
    const BASE32: &str = "magnet:?xt=urn:btih:AAAQEAYEAUDAOCAJBIFQYDIOB4IBCEQT";

    #[test]
    fn media_picker_repeated_capture_finds_the_chosen_task_but_respects_explicit_variants() {
        let origin = "https://media.invalid/show/master.m3u8?v=1";
        let low = format!("{origin}#pf-v1=1-{}", "a".repeat(64));
        let high = format!("{origin}#pf-v1=0-{}", "b".repeat(64));
        assert!(same_source(&low, origin));
        assert!(!same_source(&low, &high));
        assert!(!same_source(
            &low,
            "https://media.invalid/show/master.m3u8?v=2"
        ));
        assert!(!same_source(&format!("{origin}#pf-v1=bad"), origin));
    }

    fn media_choice(source: &str, height: u32) -> super::inspect::Choice {
        super::inspect::Choice::from_stream(&crate::engine::http::inspect::Stream {
            source: source.into(),
            resolution: Some((height * 16 / 9, height)),
            bitrate: 3_200_000,
            audio: "合并音轨",
            language: Some("zh".into()),
            subtitles: true,
        })
    }

    #[test]
    fn media_picker_saved_choices_survive_repeats_pruning_and_unchecking_another_row() {
        let a = "https://media.invalid/a.m3u8";
        let b = "https://media.invalid/b.mpd";
        let low = format!("{a}#pf-v1=1-{}", "a".repeat(64));
        let high = format!("{b}#pf-v1=0-{}", "b".repeat(64));
        let mut group = Offers::default();
        group.add(
            "https://media.invalid/old.zip".into(),
            Some("expired".into()),
        );
        group.add(a.into(), Some("first".into()));
        group.add(b.into(), Some("second".into()));
        group.add(HEX.into(), None);
        group.rows[1].selected = false;
        assert!(group.choose_media(a, media_choice(&low, 720)));
        group.add(a.into(), Some("again".into()));
        assert!(group.prune(|id| id != "expired"));
        assert!(group.choose_media(b, media_choice(&high, 1080)));
        assert!(!group.rows[0].selected);
        let Request::ReceiveBatch(checked) =
            group.request(&std::env::temp_dir(), "", true).unwrap()
        else {
            panic!("expected checked rows")
        };
        assert_eq!(checked.len(), 2);
        assert_eq!(checked[0].item.source, high);
        assert_eq!(checked[0].receipts, ["second"]);
        assert_eq!(checked[1].item.source, HEX);
        group.rows[0].selected = true;
        let Request::ReceiveBatch(all) = group.request(&std::env::temp_dir(), "", false).unwrap()
        else {
            panic!("expected all rows")
        };
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].item.source, low);
        assert_eq!(all[0].receipts, ["first", "again"]);
        assert_eq!(all[1].item.source, high);
        assert_eq!(group.rows[0].source, a);
        assert_eq!(group.rows[1].source, b);
    }

    #[test]
    fn media_picker_rejects_retargeted_stale_or_malformed_selections_without_losing_the_draft() {
        let a = "https://media.invalid/item.m3u8?v=1";
        let b = "https://media.invalid/item.m3u8?v=2";
        let chosen = format!("{a}#pf-v1=1-{}", "a".repeat(64));
        let other = format!("{b}#pf-v1=0-{}", "b".repeat(64));
        let mut group = Offers::from_text(a).unwrap();
        group.editing = true;
        assert!(group.choose_media(a, media_choice(&chosen, 720)));
        assert!(!group.choose_media(a, media_choice(&other, 1080)));
        assert!(!group.choose_media(b, media_choice(&other, 1080)));
        assert!(!group.choose_media(a, media_choice(&format!("{a}#pf-v1=bad"), 1080)));
        let Request::ReceiveBatch(rows) = group
            .request(&std::env::temp_dir(), "我的视频.ts", true)
            .unwrap()
        else {
            panic!("expected a single item")
        };
        assert_eq!(rows[0].item.source, chosen);
        assert_eq!(rows[0].item.filename.as_deref(), Some("我的视频.ts"));
        assert!(rows[0].independent && rows[0].item.paused);
    }

    #[test]
    fn media_picker_pasting_more_links_moves_only_the_matching_single_choice() {
        let source = "https://media.invalid/film.m3u8?edition=1";
        let other = "https://media.invalid/film.m3u8?edition=2";
        let selected = format!("{source}#pf-v1=0-{}", "a".repeat(64));
        let mut group = Offers::from_text(&format!("{other}\n{source}\n{source}")).unwrap();
        group.retain_choice(media_choice(&selected, 1080));
        let Request::ReceiveBatch(rows) = group.request(&std::env::temp_dir(), "", false).unwrap()
        else {
            panic!("expected pasted batch")
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].item.source, other);
        assert_eq!(rows[1].item.source, selected);
        assert_eq!(group.rows[1].repeated, 2);
        let summary = &group.rows[1].choice.as_ref().unwrap().summary;
        for value in ["1080p", "3.20 Mb/s", "zh", "合并音轨", "字幕"] {
            assert!(summary.contains(value), "{summary}");
        }
        assert!(!summary.contains("pf-v1") && !summary.contains("edition"));
    }

    #[test]
    fn media_picker_only_the_bound_manifest_gets_a_durable_browser_receipt() -> anyhow::Result<()> {
        use crate::{bridge, engine::Command, session, storage::Store};
        use std::{net::TcpListener, sync::mpsc};

        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let guard = TcpListener::bind("127.0.0.1:0")?;
        guard.set_nonblocking(true)?;
        let mut store = Store::open(root)?;
        let mut settings = store.settings().clone();
        settings.directory = root.join("downloads");
        settings.extra.network.proxy = format!("http://{}", guard.local_addr()?);
        store.save_settings(&settings)?;

        let mut offers = Offers::default();
        let mut receipts = Vec::new();
        let first = "https://media.invalid/a.m3u8";
        let second = "https://media.invalid/b.m3u8";
        for source in [first, second] {
            let receipt = bridge::test_capture(root, source)?;
            let draft = bridge::take(root)?.expect("browser draft");
            assert_eq!(draft.receipt.as_ref(), Some(&receipt));
            offers.add(draft.links, draft.receipt);
            receipts.push(receipt);
        }
        let chosen = format!("{first}#pf-v1=1-{}", "a".repeat(64));
        let other = format!("{second}#pf-v1=0-{}", "b".repeat(64));
        assert!(offers.choose_media(first, media_choice(&chosen, 720)));
        assert!(offers.choose_media(second, media_choice(&other, 1080)));
        let Request::ReceiveBatch(mut batch) = offers.request(&settings.directory, "", true)?
        else {
            panic!("expected both browser captures")
        };
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|row| !row.independent && row.item.paused));
        assert_eq!(batch[1].item.source, other);
        // A valid selector on an unrelated manifest must not authorize a
        // different download, even if an edited request reaches the session.
        batch[1].item.source = other.replace("/b.m3u8", "/another.m3u8");
        let (send, input) = mpsc::channel();
        let (out, _updates) = mpsc::channel();
        send.send(Request::ReceiveBatch(batch))?;
        offers.release(root, true);
        for id in &receipts {
            assert_eq!(bridge::test_status(root, id)?, "pending");
        }
        send.send(Request::Engine(Command::Shutdown))?;
        session::run(root.to_owned(), store, input, out)?;

        let reopened = Store::open(root)?;
        assert_eq!(reopened.tasks().len(), 1);
        assert_eq!(reopened.tasks()[0].source, chosen);
        assert_eq!(bridge::test_status(root, &receipts[0])?, "accepted");
        assert_eq!(bridge::test_status(root, &receipts[1])?, "cancelled");
        assert_eq!(
            guard.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[test]
    fn magnet_encodings_share_rows_and_receipts_but_not_distinct_file_selections() {
        let mut group = Offers::default();
        group.add(HEX.into(), Some("first".into()));
        group.rows[0].selected = false;
        group.add(format!("{BASE32}&dn=other.iso"), Some("second".into()));
        group.add(format!("{BASE32}&so=4,1-2"), None);
        group.add(format!("{HEX}&so=1,2,4"), None);
        group.add(format!("{BASE32}&so=1-3"), None);
        assert_eq!(group.rows.len(), 3);
        assert_eq!(group.rows[0].source, HEX);
        assert_eq!(group.rows[0].receipts, ["first", "second"]);
        assert!(!group.rows[0].selected);
        assert_eq!(group.rows[1].repeated, 2);
        assert!(same_source(HEX, BASE32));
        assert!(!same_source(HEX, &format!("{BASE32}&so=1")));
    }

    #[test]
    fn magnet_encodings_match_in_manual_batches_and_conflicting_hashes_are_rejected() {
        let input = format!("{HEX}\n{BASE32}\n{HEX}&so=2,1\n{BASE32}&so=1-2");
        let items =
            crate::model::parse_submissions(&input, &std::env::temp_dir(), "", true).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source, HEX);
        assert_eq!(items[1].source, format!("{HEX}&so=2,1"));
        let conflict = format!("{HEX}&xt=urn:btih:{}", "a".repeat(40));
        assert!(crate::model::normalize_source(&conflict).is_err());
        let padded = format!("magnet:?xt=urn:btih:{}======", "A".repeat(26));
        assert!(super::magnet_key(&padded).is_none());
    }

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
        let Request::ReceiveBatch(batch) = request else {
            panic!("expected incoming tasks")
        };
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].receipts, ["two"]);
        assert!(!batch[0].independent);
        assert!(batch[0].item.source == b && batch[0].item.paused);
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
        let Request::ReceiveBatch(tasks) = v.request(&std::env::temp_dir(), "", true).unwrap()
        else {
            panic!("expected a single mixed row")
        };
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].independent);
        assert_eq!(tasks[0].receipts, ["a"]);
        assert!(v.prune(|_| false));
        assert_eq!(v.rows.len(), 1);
        assert!(v.rows[0].selected);
    }
}
