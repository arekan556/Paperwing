//! One explicit, source-bound browser handoff into the existing link editor.
use super::{Context, Desktop, Task, Window};
use crate::{bridge, model::Status};

fn matches_offer(task: &Task, source: &str) -> bool {
    if !matches!(task.status, Status::Paused | Status::Error)
        || !task.gid.starts_with("http-")
        || !source.starts_with("https://")
        || !bridge::allowed_link(source, true)
        || crate::engine::http::is_media(source)
    {
        return false;
    }
    let Ok(url) = url::Url::parse(source) else {
        return false;
    };
    let Some(last) = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
    else {
        return false;
    };
    percent_encoding::percent_decode_str(last)
        .decode_utf8()
        .is_ok_and(|name| {
            !name.is_empty() && !name.contains(['/', '\\']) && name.eq_ignore_ascii_case(&task.name)
        })
}

impl Desktop {
    pub(super) fn accept_refresh(
        &mut self,
        request: &bridge::Incoming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gid) = self.refreshing.clone() else {
            return false;
        };
        if self.busy
            || self.motion.closing.is_some()
            || !self.store.live(&gid)
            || !self
                .store
                .tasks()
                .iter()
                .any(|t| t.gid == gid && matches_offer(t, &request.links))
            || request
                .receipt
                .as_deref()
                .is_some_and(|id| !bridge::pending(&self.profile, id))
            || !self.offer_refresh(&gid, &request.links, window, cx)
        {
            return false;
        }
        self.refreshing = None;
        // Filling the editor is not an admission. Never cancel a browser
        // download on a filename match. The engine still has to prove identity.
        let msg = if let Some(receipt) = request.receipt.as_deref() {
            let _ = bridge::finish(&self.profile, receipt, false);
            "已填入同名链接，请核对后验证。浏览器仍保留原下载"
        } else {
            "已填入同名链接，请核对后验证断点"
        };
        #[cfg(windows)]
        crate::tray::show(window);
        #[cfg(not(windows))]
        window.activate_window();
        self.message(msg, false, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Task, matches_offer};
    use crate::model::Status;

    #[test]
    fn offer_requires_a_single_public_match_and_a_stopped_http_task() {
        let mut task = Task {
            name: "中文 test.zip".into(),
            source: "https://before.example.org/file".into(),
            gid: "http-123".into(),
            status: Status::Error,
            ..Task::default()
        };
        let public = "https://fresh.example.org/%E4%B8%AD%E6%96%87%20test.zip";
        assert!(matches_offer(&task, public));
        task.status = Status::Paused;
        assert!(matches_offer(&task, public));
        for bad in [
            "https://fresh.example.org/other.zip",
            "https://fresh.example.org/a.zip\nhttps://fresh.example.org/中文%20test.zip",
            "http://fresh.example.org/中文%20test.zip",
            "https://fresh.example.org/中文%20test.zip?token=secret",
            "https://fresh.example.org/中文%20test.zip#anchor",
            "https://127.0.0.1/中文%20test.zip",
            "https://user:pass@fresh.example.org/中文%20test.zip",
            "https://fresh.example.org/foo%2F中文%20test.zip",
        ] {
            assert!(!matches_offer(&task, bad), "{bad}");
        }
        task.status = Status::Active;
        assert!(!matches_offer(&task, public));
        task.status = Status::Paused;
        task.gid = "bt-123".into();
        assert!(!matches_offer(&task, public));
    }
}
