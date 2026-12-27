//! Keep the original form alive while inspecting a URL.
use super::*;

impl Desktop {
    pub(super) fn inspect_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.capture.is_some() {
            return;
        }
        let Some(Form {
            fields: Fields::New { links, .. },
            torrent: None,
            ..
        }) = &self.form
        else {
            return;
        };
        let value = links.read(cx).value().trim().to_owned();
        if value.is_empty() {
            self.message("先粘贴一个公开下载链接，再点击解析", true, cx);
            return;
        }
        self.open_inspect(value, w, cx);
    }

    pub(in crate::ui) fn finish_inspect(
        &mut self,
        source: Option<String>,
        name: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspect = None;
        let Some(Form {
            fields: Fields::New {
                links, filename, ..
            },
            ..
        }) = &self.form
        else {
            return;
        };
        let links = links.clone();
        let filename = filename.clone();
        if let Some(url) = source {
            links.update(cx, |input, cx| input.set_value(url, w, cx));
        }
        if let Some(name) = name {
            filename.update(cx, |input, cx| input.set_value(name, w, cx));
            cx.focus_view(&filename, w);
        } else {
            cx.focus_view(&links, w);
        }
        cx.notify();
    }
}
