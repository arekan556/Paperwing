//! GPUI owns an immutable view of committed history. Network and database
//! commands only change rows after the session worker acknowledges them.
mod appearance;
mod chrome;
mod close;
#[cfg(windows)]
mod display_clock;
mod filename;
mod forms;
mod glass;
mod incoming;
mod inspect;
mod motion;
mod options;
mod pacing;
mod panels;
mod paper;
mod rates;
mod refresh;
mod rows;
mod scroll;
mod shell;
mod source;
#[cfg(windows)]
mod updater;
mod verify;

use crate::{
    engine::Command,
    list::{ListState, Sort, Tab},
    model::{Category, Settings, Status, Task, bytes, format_eta, parse_submissions, rate},
    session::{Catalog, Request, Update},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender},
    time::Duration,
};

pub const BLUE: u32 = 0x225ff1;
const GREEN: u32 = 0x06a77e;
const INK: u32 = 0x14233e;
const GRAY: u32 = 0x596e8c;
const LINE: u32 = 0xe8eef8;
const RED: u32 = 0xdc4657;
const PALE: u32 = 0xebf1ff;
const WHITE: u32 = 0xffffff;
const SHORTCUT_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

fn shortcut_pressed(modifiers: &Modifiers) -> bool {
    modifiers.secondary() || (cfg!(windows) && modifiers.platform)
}

fn row() -> Div {
    div().flex().flex_row().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}

fn watch(button: Stateful<Div>, target: motion::Hot, cx: &Context<Desktop>) -> Stateful<Div> {
    button.on_hover(cx.listener(move |this, entered: &bool, _, cx| {
        if *entered {
            this.motion.hover = Some(target);
        } else if this.motion.hover == Some(target) {
            this.motion.hover = None;
        } else {
            return;
        }
        cx.notify();
    }))
}

// A bare SVG filename can also parse as an HTTP authority. Explicitly use
// the embedded bytes so all illustrations work offline in a portable copy.
fn artwork(name: &'static str) -> Img {
    img(ImageSource::Resource(Resource::Embedded(name.into())))
}
fn icon(name: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_shrink_0()
        .text_color(rgb(color))
}
fn elevation(color: u32, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color: rgba(color).into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
    }
}

fn gradient(angle: f32, start: u32, end: u32) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(rgb(start), 0.),
        linear_color_stop(rgb(end), 1.),
    )
}

fn floating_panel(width: f32) -> Div {
    col()
        .w(px(width))
        .relative()
        .rounded(px(19.))
        .border_1()
        .border_color(rgba(0xffffffef))
        .bg(glass::sheet())
        .child(glass::crystal(18., 0.82))
        .shadow(vec![
            elevation(0x15295738, 22., 68., -8.),
            elevation(0x102e661a, 4., 18., -2.),
        ])
        .text_color(rgb(INK))
        .text_size(px(14.))
        .overflow_hidden()
}

fn button_base(id: &'static str, label: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .tab_index(0)
        .justify_center()
        .gap(px(6.))
        .px(px(18.))
        .h(px(36.))
        .rounded(px(10.))
        .relative()
        .border_1()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .text_size(px(14.))
        .focus(|d| d.border_color(rgb(0x5595ff)))
        .child(glass::rim(9., 0.29))
        .child(label)
}

fn button(id: &'static str, label: &'static str, primary: bool) -> Stateful<Div> {
    button_base(id, label)
        .when(primary, |d| {
            d.bg(glass::accent())
                .border_color(rgba(0x0460ff37))
                .shadow(vec![elevation(0x1768ed34, 4., 10., -3.)])
                .text_color(rgb(WHITE))
                .hover(|d| d.bg(gradient(120., 0x1378ff, 0x0e52e2)))
                .active(|d| d.bg(rgb(0x124dd0)).shadow(vec![]))
        })
        .when(!primary, |d| {
            d.bg(glass::clear())
                .shadow(glass::soft_shadow())
                .border_color(rgba(0x6482b92e))
                .text_color(rgb(0x2d435f))
                .active(|d| d.bg(rgb(0xd9e9ff)))
                .hover(|d| {
                    d.bg(rgb(PALE))
                        .text_color(rgb(BLUE))
                        .border_color(rgb(0xb4d2ff))
                })
        })
}

#[derive(Clone, Copy)]
enum RowAction {
    Verify,
    ChangeSource,
    Pause,
    Resume,
    Retry,
    Details,
    Delete,
    Restore,
    Folder,
    Copy,
}

struct Draft {
    request: crate::bridge::Incoming,
    clipboard: bool,
}

pub(crate) struct Desktop {
    close_prompt: Option<close::Prompt>,
    inspect: Option<inspect::Editor>,
    verifier: Option<verify::Editor>,
    profile: PathBuf,
    #[cfg(windows)]
    awake: crate::system::Awake,
    options: Option<options::Editor>,
    #[cfg(windows)]
    updater: updater::Controller,
    appearance: Option<appearance::Editor>,
    paper: paper::Scene,
    sounds: crate::sound::Sounds,
    clock: pacing::FrameClock,
    motion: motion::Motion,
    store: Catalog,
    tx: Sender<Request>,
    list: ListState,
    rows_view: Option<std::rc::Rc<shell::RowsView>>,
    scroll: UniformListScrollHandle,
    wheel: scroll::Wheel,
    search: Entity<InputState>,
    focus: FocusHandle,
    compact: bool,
    sorting: bool,
    form: Option<forms::Form>,
    details: Option<String>,
    bt_reselect: Option<forms::Reselect>,
    detail_files: Option<(String, Option<crate::engine::bt::detail::Info>)>,
    confirm: Option<panels::DeletePrompt>,
    online: bool,
    busy: bool,
    configuring: bool,

    fault: Option<String>,
    toast: Option<(String, bool)>,
    toast_id: u64,
    rates: rates::Rates,
    source_edit: Option<source::Editor>,
    refreshing: Option<String>,
    inbox: std::collections::VecDeque<Draft>,
    #[cfg(windows)]
    clipboard: crate::clipboard::Dedupe,
    capture: Option<incoming::Offers>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.cancel_capture();
        for id in self
            .inbox
            .iter()
            .filter_map(|draft| draft.request.receipt.as_ref())
        {
            let _ = crate::bridge::finish(&self.profile, id, false);
        }
    }
}

impl Desktop {
    fn effects(&self) -> crate::model::Effects {
        self.appearance
            .as_ref()
            .map_or(self.store.settings().extra.effects, |draft| draft.effects)
    }

    pub fn new(
        store: Catalog,
        tx: Sender<Request>,
        events: Receiver<Update>,
        args: String,
        profile: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索任务"));
        cx.subscribe(&search, |this: &mut Self, search, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.list.query = search.read(cx).value().to_string();
                this.list.clear();
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        let search_focus = search.read(cx).focus_handle(cx);
        cx.on_focus(&search_focus, window, |_, _, cx| cx.notify())
            .detach();
        cx.on_blur(&search_focus, window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                #[cfg(windows)]
                this.updater.interrupt_idle();
                this.motion.allowed = motion::system_motion();
            } else {
                this.motion.hover = None;
                this.paper.suspend();
            }
            cx.notify();
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window);
        #[cfg(windows)]
        {
            let view = cx.weak_entity();
            window.on_window_should_close(cx, move |w, cx| {
                if crate::tray::take_explicit_quit(w) {
                    return true;
                }
                view.update(cx, |this, cx| this.before_close(w, cx))
                    .unwrap_or(true)
            });
        }
        // This weak task stops with the window. Avoid frame requests while idle.
        cx.spawn_in(window, async move |this, cx| {
            let mut tick = 0u8;
            loop {
                Timer::after(Duration::from_millis(80)).await;
                tick = tick.wrapping_add(1);
                let mut pending = events.try_iter().peekable();
                #[cfg(windows)]
                let copied = crate::tray::take_clipboard()
                    .and_then(|text| crate::clipboard::links(&text, false));
                #[cfg(not(windows))]
                let copied = None::<String>;
                if pending.peek().is_none() && copied.is_none() && !tick.is_multiple_of(5) {
                    if this.upgrade().is_none() {
                        break;
                    }
                    continue;
                }
                if this
                    .update_in(cx, |this, window, cx| {
                        let refresh = pending.peek().is_some();
                        for event in pending.take(128) {
                            this.receive(event, window, cx);
                        }
                        #[cfg(windows)]
                        if let Some(links) = copied {
                            this.copied_links(links, window, cx);
                        }
                        if tick.is_multiple_of(5) {
                            this.refresh_capture(window, cx);
                            #[cfg(windows)]
                            this.refresh_update(window, cx);
                        }
                        // A stalled engine can stop producing changed snapshots.
                        // Finish the current display interval on the existing timer.
                        let now = std::time::Instant::now();
                        let due = this.rates.due(now);
                        if due {
                            this.refresh_rates(now);
                        }
                        let retry_due = tick.is_multiple_of(10) && this.details.as_ref().is_some_and(|id| {
                            this.store.tasks().iter().any(|t| t.gid == *id
                                && matches!(t.diagnostics, Some(crate::model::TransferDiagnostics::Ed2k(d))
                                    if d.next_retry.is_some()))
                        });
                        if refresh || due || retry_due {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut desktop = Self {
            close_prompt: None,
            inspect: None,
            verifier: None,
            profile,
            #[cfg(windows)]
            awake: Default::default(),
            options: None,
            #[cfg(windows)]
            updater: Default::default(),
            capture: None,
            appearance: None,
            paper: Default::default(),
            sounds: Default::default(),
            clock: pacing::FrameClock::new(cx.entity_id(), window),
            motion: motion::Motion::new(),
            store,
            tx,
            search,
            focus,
            scroll: UniformListScrollHandle::new(),
            wheel: scroll::Wheel::default(),
            list: ListState::default(),
            rows_view: None,
            online: false,
            busy: false,
            configuring: false,
            compact: false,
            sorting: false,
            details: None,
            bt_reselect: None,
            detail_files: None,
            confirm: None,
            form: None,
            fault: None,
            toast: None,
            toast_id: 0,
            rates: Default::default(),
            source_edit: None,
            refreshing: None,
            inbox: Default::default(),
            #[cfg(windows)]
            clipboard: Default::default(),
        };
        #[cfg(windows)]
        desktop.watch_clipboard(window, cx);
        if !args.is_empty() {
            desktop.open_new(args, window, cx);
        }
        desktop
    }

    fn message(&mut self, message: impl Into<String>, is_error: bool, cx: &mut Context<Self>) {
        self.toast = Some((message.into(), is_error));
        self.toast_id += 1;
        let id = self.toast_id;
        cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_secs(if is_error { 7 } else { 3 })).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_id == id {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_rates(&mut self, now: std::time::Instant) {
        self.rates.observe(
            self.store
                .tasks()
                .iter()
                .filter(|t| self.store.live(&t.gid)),
            now,
        );
    }

    fn receive(&mut self, event: Update, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Update::AppearanceSaved(result) => self.on_appearance_saved(result, window, cx),
            Update::CloseChoiceSaved(result) => self.finish_close(result, window, cx),
            Update::Browser(request) => {
                if self.accept_refresh(&request, window, cx) {
                    return;
                }
                self.incoming_draft(
                    Draft {
                        request,
                        clipboard: false,
                    },
                    window,
                    cx,
                );
            }
            Update::SourceChanged { gid, retained } => {
                self.busy = false;
                if self.source_edit.as_ref().is_some_and(|e| e.gid == gid) {
                    self.dismiss_now(window, cx);
                }
                self.message(
                    if retained {
                        "已更换链接并验证断点，点击继续即可下载"
                    } else {
                        "链接已更新，点击继续将从头下载"
                    },
                    false,
                    cx,
                );
            }
            Update::SourceConflict {
                gid,
                source,
                reason,
                done,
                total,
            } => {
                self.busy = false;
                self.source_conflict(gid, source, reason, done, total, cx);
            }
            Update::SourceChangeFailed { gid, error } => {
                self.busy = false;
                if let Some(editor) = self.source_edit.as_mut().filter(|e| e.gid == gid) {
                    editor.error = Some(error);
                } else {
                    self.message(error, true, cx);
                }
            }
            Update::Refresh(view) => {
                #[cfg(windows)]
                let clipboard_changed = view.settings().extra.system.clipboard_links
                    != self.store.settings().extra.system.clipboard_links;
                #[cfg(windows)]
                if view.settings().extra.updates != self.store.settings().extra.updates {
                    self.revoke_background_update(cx);
                }
                self.store = view;
                self.rows_view = None;
                #[cfg(windows)]
                if clipboard_changed {
                    self.watch_clipboard(window, cx);
                }
                let changes = self.sounds.observe(
                    self.store.tasks(),
                    self.online,
                    cfg!(windows) && self.store.sounds_enabled(),
                );
                #[cfg(windows)]
                self.update_power(cx);
                if changes.complete > 0 {
                    self.deliver(Tab::Finished, window);
                }
                #[cfg(windows)]
                {
                    let opts = &self.store.settings().extra.system;
                    let result = if opts.notify_failure && changes.failed > 0 {
                        crate::tray::notify(window, false, changes.failed)
                    } else if opts.notify_success && changes.complete > 0 {
                        crate::tray::notify(window, true, changes.complete)
                    } else {
                        Ok(())
                    };
                    if let Err(e) = result {
                        self.message(e.to_string(), true, cx);
                    }
                }
                self.refresh_rates(std::time::Instant::now());
                self.list.reconcile(self.store.tasks());
            }
            Update::Ready => {
                self.online = true;
                self.fault = None;
                #[cfg(windows)]
                {
                    self.update_power(cx);
                    crate::update::install::confirm();
                    self.check_on_startup(cx);
                }
            }
            Update::Offline(error) => {
                self.online = false;
                self.rates = Default::default();
                #[cfg(windows)]
                self.update_power(cx);
                self.busy = false;
                self.configuring = false;
                if let Some(form) = &mut self.form {
                    form.pending = None;
                }
                self.fault = Some(error);
            }
            Update::PreferencesFailed(error) => {
                self.configuring = false;
                self.busy = false;
                if let Some(form) = self.form.as_mut().filter(|f| f.pending.is_some()) {
                    form.pending = None;
                    form.error = Some(error);
                } else {
                    self.message(error, true, cx);
                }
            }
            Update::Error(error) => {
                if !self.configuring
                    && let Some(form) = self.form.as_mut().filter(|f| f.pending.is_some())
                {
                    form.error = Some(error);
                } else {
                    self.message(error, true, cx);
                }
            }
            Update::Configured => {
                #[cfg(windows)]
                crate::tray::set_close_behavior(window, self.store.settings().hides_on_close());
                self.configuring = false;
                self.busy = false;
                if self.form.as_ref().is_some_and(|f| f.pending.is_some()) {
                    self.dismiss_now(window, cx);
                }
                self.message("设置已保存", false, cx);
            }
            Update::Added(count) => {
                self.busy = false;
                if let Some(form) = &mut self.form
                    && let Some(expected) = form.pending.take()
                {
                    if count < expected {
                        if count > 0 {
                            let error = form.error.take().unwrap_or_default();
                            form.error =
                                Some(format!("已添加 {count} 个任务，其余提交失败。{error}"));
                        } else if form.error.is_none() {
                            form.error = Some("未能添加任务，请检查链接和保存目录".into());
                        }
                        return;
                    }
                    self.dismiss_now(window, cx);
                }
                if count > 0 {
                    // The user may already be composing the next task.
                    if !self.modal() {
                        let tab = if self.list.tab == Tab::All {
                            Tab::All
                        } else {
                            Tab::Downloading
                        };
                        self.clear_search(window, cx);
                        self.set_tab(tab, window, cx);
                        self.deliver(Tab::Downloading, window);
                    }
                    if !matches!(self.toast, Some((_, true))) {
                        self.message(format!("已添加 {count} 个下载任务"), false, cx);
                    }
                }
            }
            Update::Removed(count) => {
                self.busy = false;
                if count > 0 && !matches!(self.toast, Some((_, true))) {
                    self.message("已移至回收站", false, cx);
                }
            }
            Update::Edited(text) => {
                self.busy = false;
                // The preceding snapshot already reconciled the selection
                // by ID. A later acknowledgement must not clear other rows.
                self.message(text, false, cx);
            }
        }
        if self.online && !self.modal() && !self.busy && !self.inbox.is_empty() {
            self.present_draft(window, cx);
        }
    }

    #[cfg(windows)]
    fn watch_clipboard(&mut self, window: &Window, cx: &mut Context<Self>) {
        let enabled = self.store.settings().extra.system.clipboard_links
            && std::env::var_os("PEREGRINE_NO_CLIPBOARD").is_none();
        if !enabled {
            self.clipboard = Default::default();
            self.inbox.retain(|draft| !draft.clipboard);
        }
        if !crate::tray::watch_clipboard(window, enabled) {
            self.message("剪贴板监听未能开启，可以手动粘贴下载链接", true, cx);
        } else if enabled {
            #[cfg(feature = "frame-trace")]
            self.trace_clipboard(false);
        }
    }

    #[cfg(all(windows, feature = "frame-trace"))]
    fn trace_clipboard(&self, opened: bool) {
        use std::io::Write;
        if std::env::var("PEREGRINE_CLIPBOARD_TRACE").as_deref() == Ok("1")
            && let Ok(mut log) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.profile.join("clipboard-confirmed.txt"))
            && opened
        {
            let _ = writeln!(log, "draft");
        }
    }

    #[cfg(windows)]
    fn copied_links(&mut self, links: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.settings().extra.system.clipboard_links {
            return;
        }
        // A repeated copy after the user minimized us is a new reveal gesture.
        if !self.clipboard.admit(&links, std::time::Instant::now()) && !crate::tray::parked(window)
        {
            return;
        }
        if (self.capture.is_none() && self.form.as_ref().is_some_and(|f| f.has_links(&links, cx)))
            || self.inbox.iter().any(|d| d.request.links == links)
        {
            crate::tray::show(window);
            return;
        }
        if self.inbox.iter().filter(|d| d.clipboard).count() >= 8 {
            crate::tray::show(window);
            self.message("待确认的剪贴板链接已满，请先处理已有任务", true, cx);
            return;
        }
        self.incoming_draft(
            Draft {
                request: crate::bridge::Incoming {
                    links,
                    receipt: None,
                },
                clipboard: true,
            },
            window,
            cx,
        );
    }

    #[cfg(windows)]
    fn update_power(&mut self, cx: &mut Context<Self>) {
        let keep = self.online
            && self.store.settings().extra.system.keep_awake
            && self
                .store
                .tasks()
                .iter()
                .any(|t| t.status == Status::Active);
        if let Err(e) = self.awake.set(keep) {
            self.message(e.to_string(), true, cx);
        }
    }

    fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        self.send(Request::Engine(command), cx)
    }
    fn send(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        let restarting = matches!(request, Request::Engine(Command::Restart));
        if !self.online && !restarting {
            self.message("下载引擎未就绪", true, cx);
            return false;
        }
        let waits = !matches!(
            request,
            Request::Engine(
                Command::Pause(_)
                    | Command::Resume(_)
                    | Command::SelectFiles { .. }
                    | Command::SetHttpLimit { .. }
                    | Command::Restart
            )
        );
        if waits && self.busy {
            self.message("正在处理上一个操作", true, cx);
            return false;
        }
        let configuring = matches!(
            request,
            Request::Engine(Command::Configure(_)) | Request::Preferences(..)
        );
        if self.tx.send(request).is_err() {
            self.online = false;
            self.fault = Some("请重新打开应用".into());
            self.message("引擎已退出，请重新打开应用", true, cx);
            return false;
        }
        if restarting {
            self.fault = None;
            self.online = false;
        }
        if waits {
            self.busy = true;
            self.configuring = configuring;
            self.toast = None;
        }
        cx.notify();
        true
    }

    fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal() || self.sorting {
            return;
        }
        self.focus.focus(window);
        if self.list.tab == tab {
            return;
        }
        self.list.tab = tab;
        self.list.clear();
        self.wheel = Default::default();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.paper.change_page();
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        if self.list.query.is_empty() {
            return;
        }
        self.list.query.clear();
        self.list.clear();
        self.wheel = Default::default();
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }
    fn dismiss_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inspect = None;
        self.verifier = None;
        self.cancel_capture();
        self.options = None;
        self.appearance = None;
        self.motion.closing = None;
        self.form = None;
        self.source_edit = None;
        self.refreshing = None;
        self.details = None;
        self.bt_reselect = None;
        self.detail_files = None;
        self.confirm = None;
        self.sorting = false;
        self.focus.focus(window);
        if !self.inbox.is_empty() && !self.busy {
            self.present_draft(window, cx);
        }
        cx.notify();
    }
    fn modal(&self) -> bool {
        self.close_prompt.is_some()
            || self.verifier.is_some()
            || self.inspect.is_some()
            || self.appearance.is_some()
            || self.form.is_some()
            || self.details.is_some()
            || self.confirm.is_some()
            || self.source_edit.is_some()
    }

    fn folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !path.is_dir() {
                        return Err(anyhow::anyhow!("找不到下载目录，请检查文件是否已移动"));
                    }
                    open::that(&path).map_err(anyhow::Error::from)
                })
                .await;
            if let Err(err) = result {
                let _ = this.update(cx, |this, cx| this.message(err.to_string(), true, cx));
            }
        })
        .detach();
    }

    fn row_action(
        &mut self,
        gid: &str,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.store.tasks().iter().find(|t| t.gid == gid).cloned() else {
            return;
        };
        let ids = vec![gid.to_owned()];
        match action {
            RowAction::Verify => self.open_verify(gid.to_owned(), window, cx),
            RowAction::ChangeSource => self.edit_source(&task, window, cx),
            RowAction::Pause => {
                self.dispatch(Command::Pause(ids), cx);
            }
            RowAction::Resume => {
                self.dispatch(Command::Resume(ids), cx);
            }
            RowAction::Retry => {
                if self.store.live(gid) {
                    self.dispatch(Command::Resume(ids), cx);
                } else {
                    let dir = task
                        .path
                        .parent()
                        .unwrap_or(&self.store.settings().directory);
                    let filename = if task.source.starts_with("http") {
                        &task.name
                    } else {
                        ""
                    };
                    match parse_submissions(&task.source, dir, filename, false) {
                        Ok(batch) => {
                            self.send(Request::Retry(gid.to_owned(), Command::Add(batch)), cx);
                        }
                        Err(error) => self.message(error.to_string(), true, cx),
                    }
                }
                self.dismiss_now(window, cx);
            }
            RowAction::Details => {
                self.show_detail(&task, window, cx);
            }
            RowAction::Delete => {
                self.details = None;
                self.ask_delete(ids, window, cx);
            }
            RowAction::Restore => {
                self.restore(ids, cx);
                self.dismiss_now(window, cx);
            }
            RowAction::Copy => {
                if !task.source.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        crate::model::variant_origin(&task.source).to_owned(),
                    ));
                    self.message("已复制下载地址", false, cx);
                }
            }
            RowAction::Folder => {
                let dir = task
                    .path
                    .parent()
                    .unwrap_or(&self.store.settings().directory)
                    .to_path_buf();
                self.folder(dir, cx);
            }
        }
        cx.notify();
    }
    fn restore(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.send(Request::Restore(ids), cx);
    }
    fn ask_delete(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if !ids.is_empty() {
            // Don't show an earlier task's success above a new confirmation.
            if matches!(self.toast, Some((_, false))) {
                self.toast = None;
            }
            self.focus.focus(window);
            self.confirm = Some(panels::DeletePrompt::new(self.list.tab, ids));
            cx.notify();
        }
    }
    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.confirm.take() else {
            return;
        };
        self.dismiss_now(window, cx);
        self.send(prompt.request(), cx);
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.close_prompt.is_some() {
            self.close_key(key, window, cx);
            return;
        }
        let mods = &event.keystroke.modifiers;
        let ctrl = shortcut_pressed(mods);
        if self.reselect_key(key, ctrl, window, cx) || self.magnet_key(key, ctrl, window, cx) {
            return;
        }
        if self.showing_appearance()
            && self.motion.closing.is_none()
            && self.appearance_key(key, mods.shift, window, cx)
        {
            return;
        }
        let editing = self.search.read(cx).focus_handle(cx).is_focused(window);
        if self.motion.closing.is_some() {
            // A second shortcut during the exit should address the main window.
            self.dismiss_now(window, cx);
        }
        if key == "escape" {
            if self.verifier.is_some() {
                self.close_verify(window, cx);
            } else if self.inspect.is_some() {
                self.finish_inspect(None, None, window, cx);
            } else if self.dismiss_site_editor(window, cx) {
                // Keep the task draft open.
            } else if self.modal() || self.sorting {
                self.dismiss(window, cx);
            } else if self.paper.recall() {
                self.clock.after_input(window);
            } else if editing || !self.list.query.is_empty() {
                self.clear_search(window, cx);
            } else {
                self.list.clear();
            }
        } else if self.modal() {
            #[cfg(windows)]
            if !editing
                && key == "space"
                && let Some(prompt) = &mut self.confirm
                && prompt.toggle_files()
            {
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.offer_key(key, ctrl, window, cx) {
                return;
            }
            if key == "enter" && ctrl && self.inspect.is_some() {
                self.confirm_inspect(window, cx);
            } else if key == "enter" && ctrl && self.source_edit.is_some() {
                self.change_source(cx);
            } else if key == "enter" && ctrl && self.form.is_some() {
                self.submit_form(cx);
            } else {
                return;
            }
        } else if ctrl && key == "n" {
            self.open_new(String::new(), window, cx);
        } else if ctrl && key == "f" {
            cx.focus_view(&self.search, window);
        } else if editing {
            return;
        } else if ctrl && matches!(key, "1" | "2" | "3" | "4") {
            self.set_tab(
                Tab::PRIMARY[usize::from(key.as_bytes()[0] - b'1')],
                window,
                cx,
            );
        } else if ctrl && key == "v" {
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default();
            if let Some(offers) = incoming::Offers::from_text(&text) {
                self.open_new(text, window, cx);
                self.capture = Some(offers);
                self.focus.focus(window);
            } else {
                self.open_new(text, window, cx);
            }
        } else if ctrl && key == "a" {
            self.list.toggle_all(self.store.tasks());
        } else if key == "delete" || (cfg!(target_os = "macos") && ctrl && key == "backspace") {
            self.ask_delete(self.list.selection(self.store.tasks()), window, cx);
        } else if key == "enter" {
            if let Some(first) = self.list.selection(self.store.tasks()).first() {
                self.row_action(first, RowAction::Details, window, cx);
            }
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }
}
