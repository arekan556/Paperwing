//! Keep the original form alive while inspecting a URL.
use super::*;
use crate::model::{normalize_source, variant_origin};

impl Desktop {
    pub(in crate::ui) fn media_choice(&self, source: &str) -> Option<&inspect::Choice> {
        if let Some(offers) = &self.capture {
            return offers
                .rows
                .iter()
                .find(|o| o.source == source)?
                .choice
                .as_ref();
        }
        self.form
            .as_ref()?
            .media
            .as_ref()
            .filter(|choice| choice.applies_to(source))
    }

    pub(in crate::ui) fn inspect_offer(
        &mut self,
        source: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy
            || self.inspect.is_some()
            || self.motion.closing.is_some()
            || self
                .form
                .as_ref()
                .is_none_or(|f| f.pending.is_some() || f.magnets.active.is_some())
        {
            return;
        }
        let Some(offers) = &mut self.capture else {
            return;
        };
        let Some(index) = offers
            .rows
            .iter()
            .position(|o| o.media && o.source == source)
        else {
            return;
        };
        offers.cursor = index;
        self.open_inspect(source.to_owned(), w, cx);
    }

    pub(super) fn inspect_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.inspect.is_some() || self.motion.closing.is_some() {
            return;
        }
        let Some(Form {
            fields: Fields::New { links, .. },
            torrent: None,
            pending: None,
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
        if let Some(offers) = &self.capture {
            if offers.editing
                && let [row] = offers.rows.as_slice()
                && variant_origin(&row.source) == value
            {
                let source = row.source.clone();
                self.inspect_offer(&source, w, cx);
            }
            return;
        }
        if value.contains(['\r', '\n'])
            && let Some(offers) = incoming::Offers::from_text(&value)
        {
            self.capture = Some(offers);
            self.focus.focus(w);
            cx.notify();
            return;
        }
        let source = crate::engine::http::inspect::input(&value).unwrap_or(value);
        self.open_inspect(source, w, cx);
    }

    pub(in crate::ui) fn finish_inspect(
        &mut self,
        choice: Option<inspect::Choice>,
        name: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.inspect.take() else {
            return;
        };
        let Some(Form {
            fields: Fields::New {
                links, filename, ..
            },
            media,
            error,
            ..
        }) = &mut self.form
        else {
            return;
        };
        let links = links.clone();
        let filename = filename.clone();
        if let Some(choice) = choice {
            let origin = editor.origin();
            let saved = if let Some(offers) = &mut self.capture {
                offers.choose_media(origin, choice)
            } else if choice.applies_to(origin)
                && normalize_source(links.read(cx).value().trim()).is_ok_and(|s| s == origin)
            {
                *media = Some(choice);
                true
            } else {
                false
            };
            *error = (!saved).then(|| "链接已更改，请重新选择清晰度和音轨".into());
        }
        if self.capture.as_ref().is_some_and(|o| !o.editing) {
            self.focus.focus(w);
        } else if let Some(name) = name {
            filename.update(cx, |input, cx| input.set_value(name, w, cx));
            cx.focus_view(&filename, w);
        } else {
            cx.focus_view(&links, w);
        }
        cx.notify();
    }
}
