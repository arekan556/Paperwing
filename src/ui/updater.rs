//! No background traffic until the user opts in. An install needs either a
//! button click or a continuous idle window under the saved installation policy.
use super::*;
use crate::preferences::{UpdateAction, Updates};
use crate::update::{self, Event, Offer, Source, Work, install::Staged};
use options::{Editor, Page, group, minor, muted};
use std::sync::mpsc::TryRecvError;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Controller {
    checked: bool,
    source: Option<Source>,
    work: Option<Work>,
    phase: Phase,
    background: Option<Updates>,
    quiet: IdleWindow,
}

#[derive(Default)]
struct IdleWindow(Option<Instant>);

impl Controller {
    /// A short visit to the foreground can occur between two idle checks.
    pub(super) fn interrupt_idle(&mut self) {
        self.quiet = IdleWindow::default();
    }
}

fn in_background(window: &Window) -> bool {
    // Windows can retain a thread's active HWND while the window is iconic
    // or hidden. In either case it is no longer a foreground editing surface.
    #[cfg(windows)]
    if crate::tray::parked(window) {
        return true;
    }
    !window.is_window_active()
}

impl IdleWindow {
    fn advance(&mut self, idle: bool, now: Instant) -> bool {
        if !idle {
            self.0 = None;
            return false;
        }
        let since = *self.0.get_or_insert(now);
        now.saturating_duration_since(since) >= Duration::from_secs(60)
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Working(&'static str, u8),
    Current,
    Offer(Box<Offer>),
    Prepared {
        version: String,
        method: &'static str,
        staged: Staged,
    },
    Cancelled,
    Error(String),
}

impl Desktop {
    pub(super) fn has_update(&self) -> bool {
        matches!(self.updater.phase, Phase::Offer(_) | Phase::Prepared { .. })
    }

    pub(super) fn check_on_startup(&mut self, cx: &mut Context<Self>) {
        if !self.updater.checked {
            self.updater.checked = true;
            let pref = self.store.settings().extra.updates.clone();
            if pref.policy().is_some() && matches!(self.updater.phase, Phase::Idle) {
                self.start_check(Source::web(pref.source()), cx);
                self.updater.background = Some(pref);
            }
        }
    }

    fn start_check(&mut self, source: anyhow::Result<Source>, cx: &mut Context<Self>) {
        if self.updater.work.is_some() || matches!(self.updater.phase, Phase::Prepared { .. }) {
            return;
        }
        self.updater.background = None;
        self.updater.quiet = IdleWindow::default();
        self.updater.source = source.as_ref().ok().cloned();
        self.start_work(source.and_then(update::check), "检查更新", cx);
    }

    fn start_work(
        &mut self,
        job: anyhow::Result<Work>,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.updater.phase = match job {
            Ok(work) => {
                self.updater.work = Some(work);
                Phase::Working(label, 0)
            }
            Err(e) => Phase::Error(format!("{e:#}")),
        };
        cx.notify();
    }

    pub(super) fn revoke_background_update(&mut self, cx: &mut Context<Self>) {
        if self.updater.background.is_some() {
            self.cancel_update(cx);
            self.updater.phase = Phase::Idle;
        }
    }

    pub(super) fn refresh_update(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        while let Some(work) = &self.updater.work {
            let event = match work.rx.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Event::Failed("更新任务中断，请重试".into()),
            };
            if !matches!(event, Event::Progress { .. }) {
                self.updater.work = None;
            }
            let visible = self
                .options
                .as_ref()
                .is_some_and(|o| o.page == Page::Updates);
            self.updater.phase = match event {
                Event::Available(offer) => {
                    if let Some(pref) = self.updater.background.clone()
                        && matches!(
                            pref.policy(),
                            Some(UpdateAction::Download | UpdateAction::Install)
                        )
                        && pref == self.store.settings().extra.updates
                    {
                        self.start_work(update::download(offer, false, &pref), "准备自动下载", cx);
                        continue;
                    }
                    if !visible {
                        self.message(
                            format!(
                                "发现新版本 {}，可在「设置 · 软件更新」中查看",
                                offer.version()
                            ),
                            false,
                            cx,
                        );
                    }
                    Phase::Offer(offer)
                }
                Event::Current => Phase::Current,
                Event::Progress { label, percent } => Phase::Working(label, percent),
                Event::Ready {
                    version,
                    staged,
                    method,
                } => {
                    if !visible {
                        self.message(
                            if self.automatic_install() {
                                "更新已就绪，切到后台并空闲 60 秒后安装"
                            } else {
                                "更新已就绪，可在设置中重启安装"
                            },
                            false,
                            cx,
                        );
                    }
                    Phase::Prepared {
                        version,
                        method,
                        staged,
                    }
                }
                Event::Failed(error) => Phase::Error(error),
            };
            if visible || self.has_update() {
                cx.notify();
            }
        }
        let idle = self.automatic_install()
            && matches!(self.updater.phase, Phase::Prepared { .. })
            && self.online
            && !self.busy
            && !self.modal()
            && !self.sorting
            && in_background(w)
            && self.inbox.is_empty()
            && self.capture.is_none()
            && self.list.query.is_empty()
            && self.search.read(cx).value().is_empty()
            && !self.store.tasks().iter().any(|t| t.status.is_running());
        if self.updater.quiet.advance(idle, Instant::now()) {
            self.launch_prepared(w, cx);
        }
    }

    fn automatic_install(&self) -> bool {
        self.updater.background.as_ref().is_some_and(|p| {
            p == &self.store.settings().extra.updates && p.policy() == Some(UpdateAction::Install)
        })
    }

    fn choose_manifest(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.options else { return };
        let sheet = editor.feed.entity_id();
        let dialog = rfd::AsyncFileDialog::new()
            .set_parent(w)
            .set_title("选择签名更新清单 manifest.json")
            .add_filter("更新清单", &["json"]);
        cx.spawn_in(w, async move |this, cx| {
            if let Some(file) = dialog.pick_file().await {
                let _ = this.update(cx, |this, cx| {
                    if this
                        .options
                        .as_ref()
                        .is_some_and(|o| o.feed.entity_id() == sheet)
                    {
                        this.start_check(Ok(Source::Local(file.path().to_owned())), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn check_feed(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &self.options else { return };
        let mut prefs = self.store.settings().extra.updates.clone();
        prefs.source = o.feed.read(cx).value().trim().to_owned();
        self.start_check(Source::web(prefs.source()), cx);
    }

    fn cancel_update(&mut self, cx: &mut Context<Self>) {
        self.updater.background = None;
        self.updater.quiet = IdleWindow::default();
        self.updater.work = None;
        self.updater.source = None;
        self.updater.phase = Phase::Cancelled;
        cx.notify();
    }

    fn get_update(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.changed_feed(cx) {
            self.check_feed(cx);
            return;
        }
        let Some(e) = &self.options else {
            return;
        };
        let mut prefs = e.draft.updates.clone();
        prefs.source = e.feed.read(cx).value().trim().to_string();
        prefs.full_url = e.full_feed.read(cx).value().trim().to_string();
        if matches!(self.updater.phase, Phase::Offer(_))
            && let Phase::Offer(offer) = std::mem::take(&mut self.updater.phase)
        {
            self.updater.background = None;
            self.start_work(update::download(offer, full, &prefs), "准备更新", cx);
        }
    }

    fn restart_updated(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.updater.phase, Phase::Prepared { .. }) {
            return;
        }
        let dirty = match (&self.form, &self.options, &self.appearance) {
            (Some(f), Some(o), Some(a)) => {
                let saved = self.store.settings();
                !f.unchanged_downloads(saved, cx)
                    || !o.values(cx).is_ok_and(|v| v == *saved.extra)
                    || a.percent != self.store.transparency()
                    || a.sounds != self.store.sounds_enabled()
                    || a.effects != saved.extra.effects
            }
            _ => true,
        };
        let block = if self.busy || !self.online || !self.inbox.is_empty() {
            Some("请先完成当前操作和浏览器任务")
        } else if self.store.tasks().iter().any(|t| t.status.is_running()) {
            Some("请先暂停或完成下载，再重启安装")
        } else if dirty {
            Some("请先保存或取消设置修改，再重启安装")
        } else {
            None
        };
        if let Some(reason) = block {
            if let Some(e) = &mut self.options {
                e.note = Some((reason.to_string(), true));
            }
            cx.notify();
            return;
        }
        self.launch_prepared(w, cx);
    }

    fn launch_prepared(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.updater.quiet = IdleWindow::default();
        if let Phase::Prepared { staged, .. } = std::mem::take(&mut self.updater.phase) {
            match staged.launch() {
                Ok(()) => w.remove_window(),
                Err(e) => {
                    self.updater.phase = Phase::Error(format!("启动安装失败，{e:#}"));
                    cx.notify();
                }
            }
        }
    }

    fn changed_feed(&self, cx: &App) -> bool {
        if let Some(Source::Web(checked)) = &self.updater.source
            && let Some(e) = &self.options
        {
            let mut current = self.store.settings().extra.updates.clone();
            current.source = e.feed.read(cx).value().trim().to_owned();
            return !crate::preferences::feed(current.source()).is_ok_and(|u| u == *checked);
        }
        false
    }

    pub(super) fn update_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        let changed = self.changed_feed(cx);
        let (title, details) = match &self.updater.phase {
            Phase::Idle
                if e.feed.read(cx).value().trim().is_empty()
                    && option_env!("PEREGRINE_UPDATE_URL").is_none() =>
            {
                (
                    "本地更新可用".into(),
                    "尚未配置在线更新源。可选择解压后的 manifest.json。".into(),
                )
            }
            Phase::Idle => (
                "可检查在线更新".into(),
                "优先使用增量包，无法还原时自动获取完整包。".into(),
            ),
            Phase::Working(label, percent) => (
                if *percent > 0 {
                    format!("{label}  {percent}%")
                } else {
                    label.to_string()
                },
                "正在验证或获取发布文件，可随时取消。".into(),
            ),
            Phase::Current => (
                if changed {
                    "更新源已修改"
                } else {
                    "无需更新"
                }
                .into(),
                if changed {
                    "请重新检查新的更新源。"
                } else {
                    "此发布源没有更高版本。"
                }
                .into(),
            ),
            Phase::Error(msg) => ("更新未完成".into(), msg.clone()),
            Phase::Cancelled => ("已取消更新".into(), "已保留当前版本。".into()),
            Phase::Prepared {
                version, method, ..
            } => (
                format!("版本 {version} 已就绪"),
                format!("{method}验证通过。安装完成后会自动重启程序。"),
            ),
            Phase::Offer(o) => (
                format!(
                    "发现 {}  ·  {}  {}",
                    o.version(),
                    if o.incremental() {
                        "增量包"
                    } else {
                        "完整包"
                    },
                    bytes(o.size() as u64)
                ),
                if changed {
                    "更新源已修改，请重新检查后再下载。".into()
                } else if o.notes().trim().is_empty() {
                    "已验证发布签名，可下载并校验此版本。".into()
                } else {
                    o.notes().replace(['\r', '\n'], " ")
                },
            ),
        };
        let controls = row().gap(px(9.));
        let controls = match &self.updater.phase {
            Phase::Offer(offer) => controls
                .child(
                    minor(
                        "get-update",
                        if changed {
                            "重新检查"
                        } else {
                            "获取并校验"
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.get_update(false, cx))),
                )
                .when(offer.incremental() && !changed, |d| {
                    d.child(
                        minor("force-full", "使用完整包")
                            .on_click(cx.listener(|this, _, _, cx| this.get_update(true, cx))),
                    )
                })
                .child(
                    minor("dismiss-offer", "暂不更新")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx))),
                ),
            Phase::Prepared { .. } => controls
                .child(
                    minor("restart-update", "重启安装")
                        .on_click(cx.listener(|this, _, w, cx| this.restart_updated(w, cx))),
                )
                .child(
                    minor("discard-update", "放弃本次更新")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx))),
                ),
            Phase::Working(..) => controls.child(
                minor("cancel-update", "取消")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx))),
            ),
            _ => controls
                .child(
                    minor("check-online", "检查更新")
                        .on_click(cx.listener(|this, _, _, cx| this.check_feed(cx))),
                )
                .child(
                    minor("check-offline", "选择本地清单")
                        .on_click(cx.listener(|this, _, w, cx| this.choose_manifest(w, cx))),
                ),
        };
        let controls = controls.when_some(self.updater.source.as_ref(), |d, source| {
            let label = match source {
                Source::Web(u) => u.origin().ascii_serialization(),
                Source::Local(_) => "本地清单".to_owned(),
            };
            d.child(div().flex_1())
                .child(muted(label).max_w(px(191.)).truncate())
        });
        let selected = e.draft.updates.policy();
        let mut modes = row()
            .gap(px(3.))
            .p(px(3.))
            .rounded(px(12.))
            .bg(rgba(0xabc9ed5a));
        for (label, mode) in [
            ("手动更新", None),
            ("仅检查", Some(UpdateAction::Check)),
            ("自动下载", Some(UpdateAction::Download)),
            ("空闲安装", Some(UpdateAction::Install)),
        ] {
            modes = modes.child(
                row()
                    .id(label)
                    .flex_1()
                    .justify_center()
                    .h(px(30.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(rgb(0x4a6484))
                    .when(mode == selected, |d| {
                        d.bg(rgb(WHITE))
                            .text_color(rgb(BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .shadow(glass::soft_shadow())
                    })
                    .when(mode != selected, |d| d.hover(|d| d.bg(rgba(0xffffff70))))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.busy
                            && let Some(o) = &mut this.options
                        {
                            o.draft.updates.automatic = mode.is_some();
                            o.draft.updates.action = mode.unwrap_or_default();
                            if let Some(f) = &mut this.form {
                                f.error = None;
                            }
                            o.note = None;
                            cx.notify();
                        }
                    })),
            );
        }
        let guidance = match selected {
            None => "默认关闭自动更新。只有点击检查或选择清单，才会检查新版本。",
            Some(UpdateAction::Check) => "启动时检查版本，下载和安装都由你确认。",
            Some(UpdateAction::Download) => "启动时检查并下载，校验通过后等你点击重启安装。",
            Some(UpdateAction::Install) => {
                "启动时检查并下载。后台连续空闲 60 秒且无下载或弹窗时，自动重启安装。"
            }
        };
        let address = |text: &'static str, field: &Entity<InputState>| {
            row()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(72.))
                        .text_size(px(13.))
                        .text_color(rgb(0x385274))
                        .child(text),
                )
                .child(div().min_w_0().flex_1().child(forms::form_input(field)))
        };
        col()
            .px(px(24.))
            .gap(px(12.))
            .child(
                group()
                    .py(px(13.))
                    .gap(px(9.))
                    .child(
                        row()
                            .gap(px(9.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(
                                        if matches!(self.updater.phase, Phase::Error(_)) {
                                            RED
                                        } else {
                                            INK
                                        },
                                    ))
                                    .child(title),
                            )
                            .child(div().flex_1())
                            .child(muted(format!(
                                "当前版本  {}",
                                crate::display_version(env!("CARGO_PKG_VERSION"))
                            ))),
                    )
                    .child(muted(details).line_clamp(2).min_h(px(35.)))
                    .child(controls),
            )
            .child(
                col()
                    .gap(px(8.))
                    .child(address("更新清单", &e.feed))
                    .child(address("全量包地址", &e.full_feed)),
            )
            .child(col().gap(px(6.)).child(modes).child(muted(guidance)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Controller, Duration, IdleWindow, Instant};

    #[test]
    fn brief_activation_between_polls_restarts_the_entire_quiet_period() {
        let mut updater = Controller::default();
        let now = Instant::now();
        assert!(!updater.quiet.advance(true, now));
        assert!(!updater.quiet.advance(true, now + Duration::from_secs(59)));
        updater.interrupt_idle();
        assert!(!updater.quiet.advance(true, now + Duration::from_secs(60)));
        assert!(!updater.quiet.advance(true, now + Duration::from_secs(119)));
        assert!(updater.quiet.advance(true, now + Duration::from_secs(120)));
    }

    #[test]
    fn an_interruption_requires_a_fresh_minute_in_the_background() {
        let now = Instant::now();
        let mut idle = IdleWindow::default();
        for (seconds, background, ready) in [
            (0, true, false),
            (59, true, false),
            (60, false, false),
            (100, true, false),
            (159, true, false),
            (160, true, true),
        ] {
            assert_eq!(
                idle.advance(background, now + Duration::from_secs(seconds)),
                ready
            );
        }
    }
}
