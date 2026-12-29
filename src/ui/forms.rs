//! Native task creation and transfer preferences.
mod helpers;
mod incoming_view;
mod magnet;
mod torrent;

pub(super) use torrent::Reselect;

use super::*;
use anyhow::Result;
use gpui_component::input::InputEvent;
use rfd::AsyncFileDialog;

type Field = Entity<InputState>;

/// Keep GPUI's native editor, selection, IME and tab order intact. Style the
/// actual input so its whole surface (including padding) remains clickable.
#[derive(IntoElement)]
struct FormInput {
    field: Field,
    text_height: Option<f32>,
    unit: Option<&'static str>,
}

impl RenderOnce for FormInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focused = self.field.read(cx).focus_handle(cx).is_focused(window);
        Input::new(&self.field)
            .appearance(false)
            .min_h(px(self.text_height.unwrap_or(36.)))
            .rounded(px(if self.text_height.is_some() { 14. } else { 11. }))
            .border_1()
            .border_color(rgba(0x7796c238))
            .bg(glass::tint(163., 0xffffffed, 0xf7fbff95))
            .shadow(vec![elevation(0x35639711, 1., 4., -1.)])
            .text_color(rgb(INK))
            .text_size(px(13.))
            .px(px(11.))
            .when_some(self.text_height, |input, height| {
                // Leave room for whole lines between the two one-pixel borders.
                // The editor remains scrollable and retains the complete link.
                let line = 19.;
                let rows = ((height - 2. - 8.) / line).floor().max(1.);
                let inset = ((height - 2. - rows * line) * 0.5).max(0.);
                input.h(px(height)).line_height(px(line)).py(px(inset))
            })
            .when_some(self.unit, |input, unit| {
                input.suffix(div().text_size(px(12.)).text_color(rgb(GRAY)).child(unit))
            })
            .when(focused, |input| {
                input
                    .bg(glass::tint(163., 0xfffffffd, 0xfbfdffed))
                    .border_color(rgba(0x166bffcb))
                    .shadow(vec![elevation(0x166bff1c, 0., 1.8, 2.5)])
            })
    }
}

pub(super) fn form_input(field: &Field) -> AnyElement {
    FormInput {
        field: field.clone(),
        text_height: None,
        unit: None,
    }
    .into_any_element()
}

pub(super) struct Form {
    directory: Field,
    free_space: Option<u64>,
    expected_bytes: Option<u64>,
    space_probe: Option<gpui::Task<()>>,
    pub(super) from_capture: bool,
    fields: Fields,
    torrent: Option<torrent::Preview>,
    magnets: magnet::Picker,
    media: Option<inspect::Choice>,
    pub(super) error: Option<String>,
    // A delayed acknowledgment can close only the dialog that submitted it.
    pub(super) pending: Option<usize>,
}

// A magnet's xl field is only a display hint. Never make an admission
// decision from it; the BT worker checks the actual selected metadata.
pub(super) fn expected_size(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.len() > 8192 || raw.contains(['\r', '\n']) {
        return None;
    }
    if crate::model::has_ed2k_scheme(raw) {
        return Some(crate::ed2k::FileLink::parse(raw).ok()?.size);
    }
    if !raw.starts_with("magnet:?") {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    // xl describes the whole torrent. Without resolved file sizes it cannot
    // tell us how much space a subset requested via so will need.
    if url.query_pairs().any(|(key, _)| key == "so") {
        return None;
    }
    let mut sizes = url.query_pairs().filter(|(k, _)| k == "xl");
    let value = sizes.next()?.1.parse::<u64>().ok()?;
    (value > 0 && sizes.next().is_none()).then_some(value)
}

fn space_hint(free: u64, sizes: impl IntoIterator<Item = Option<u64>>) -> (String, bool) {
    let mut known = 0_u64;
    let mut unknown = 0_usize;
    for size in sizes {
        match size {
            Some(n) => known = known.saturating_add(n),
            None => unknown += 1,
        }
    }
    let short = known > free;
    let text = if short {
        let qualifier = if unknown == 0 { "" } else { "至少" };
        format!("空间可能不足 · {qualifier}还差 {}", bytes(known - free))
    } else if known == 0 {
        format!("磁盘可用 {}", bytes(free))
    } else if unknown > 0 {
        format!("已知 {} · 另有 {unknown} 项大小未知", bytes(known))
    } else {
        format!("预计 {} · 可用 {}", bytes(known), bytes(free))
    };
    (text, short)
}

fn can_probe_space(path: &std::path::Path) -> bool {
    // A partial path must not probe a network share while the user is typing.
    let text = path.to_string_lossy();
    path.is_absolute()
        && if cfg!(windows) {
            !text.starts_with(['\\', '/'])
        } else {
            !text.starts_with("//")
        }
}

enum Fields {
    New {
        links: Field,
        filename: Field,
        paused: bool,
    },
    Preferences {
        close_to_tray: bool,
        concurrent: Field,
        connections: Field,
        download: Field,
        upload: Field,
    },
}

fn number(text: &str, label: &str, min: u32, max: u32) -> Result<u32> {
    let valid = text
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| (min..=max).contains(n));
    valid.ok_or_else(|| anyhow::anyhow!("{label}请输入 {min} 到 {max} 之间的整数"))
}

fn settings_from_fields(directory: PathBuf, values: [&str; 4]) -> Result<Settings> {
    crate::model::validate_directory(&directory)?;
    let [concurrent, connections, download, upload] = values;
    Ok(Settings {
        directory,
        concurrent: number(concurrent, "同时下载任务数", 1, 32)?,
        connections: number(connections, "单任务连接数", 1, 16)?,
        download_limit: u64::from(number(download, "下载限速", 0, 1_000_000)?) * 1024,
        upload_limit: u64::from(number(upload, "上传限速", 0, 1_000_000)?) * 1024,
        ..Settings::default()
    })
}

impl Form {
    pub(super) fn directory_focused(&self, w: &Window, cx: &App) -> bool {
        self.directory.read(cx).focus_handle(cx).is_focused(w)
    }

    // Do not reconfigure an active queue, touch a network drive, or rescale
    // a saved byte limit when all the user changed was a UI preference.
    pub(super) fn unchanged_downloads(&self, settings: &Settings, cx: &App) -> bool {
        let Fields::Preferences {
            concurrent,
            connections,
            download,
            upload,
            close_to_tray,
        } = &self.fields
        else {
            return false;
        };
        self.directory.read(cx).value().as_ref() == settings.directory.to_string_lossy()
            && *close_to_tray == settings.close_to_tray
            && [
                (concurrent, u64::from(settings.concurrent)),
                (connections, u64::from(settings.connections)),
                (download, settings.download_limit / 1024),
                (upload, settings.upload_limit / 1024),
            ]
            .iter()
            .all(|(field, expected)| field.read(cx).value().trim().parse::<u64>() == Ok(*expected))
    }

    fn command(&self, cx: &App) -> Result<Command> {
        let directory = PathBuf::from(self.directory.read(cx).value().trim());
        match &self.fields {
            Fields::New {
                links,
                filename,
                paused,
            } => {
                let filename = filename.read(cx).value();
                let mut tasks = parse_submissions(
                    &links.read(cx).value(),
                    &directory,
                    if self.torrent.is_some() || self.magnets.has_links() {
                        ""
                    } else {
                        &filename
                    },
                    *paused,
                )?;
                torrent::apply_selection(&mut tasks, self.torrent.as_ref())?;
                if let Some(choice) = &self.media {
                    anyhow::ensure!(tasks.len() == 1, "请在下载列表中逐项选择画质");
                    choice.apply(&mut tasks[0])?;
                }
                Ok(Command::Add(tasks))
            }
            Fields::Preferences {
                close_to_tray,
                concurrent,
                connections,
                download,
                upload,
            } => {
                let values =
                    [concurrent, connections, download, upload].map(|f| f.read(cx).value());
                let mut settings =
                    settings_from_fields(directory, values.each_ref().map(|s| s.as_str()))?;
                settings.close_to_tray = *close_to_tray;
                Ok(Command::Configure(settings))
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn has_links(&self, text: &str, cx: &App) -> bool {
        matches!(&self.fields, Fields::New {links, ..} if links.read(cx).value().trim() == text)
    }

    fn append_links(&mut self, text: &str, window: &mut Window, cx: &mut Context<Desktop>) {
        let Fields::New { links, .. } = &self.fields else {
            return;
        };
        if text.trim().is_empty() {
            self.error = Some("剪贴板中没有可粘贴的文本".into());
        } else {
            links.update(cx, |field, cx| {
                let mut full = field.value().to_string();
                if !full.is_empty() && !full.ends_with('\n') {
                    full.push('\n');
                }
                full.push_str(text.trim());
                field.set_value(full, window, cx);
                field.focus(window, cx);
            });
            self.error = None;
        }
        cx.notify();
    }
}

impl Desktop {
    pub(super) fn edit_offer(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || index != 0 {
            return;
        }
        let Some(offers) = &mut self.capture else {
            return;
        };
        let Some(Form {
            fields: Fields::New { links, .. },
            from_capture,
            ..
        }) = &mut self.form
        else {
            return;
        };
        if offers.rows.len() != 1 {
            return;
        }
        offers.editing = true;
        offers.rows[0].selected = true;
        *from_capture = !offers.rows[0].receipts.is_empty();
        let value = crate::model::variant_origin(&offers.rows[0].source).to_owned();
        links.update(cx, |input, cx| input.set_value(value, window, cx));
        cx.focus_view(links, window);
        cx.notify();
    }

    pub(super) fn field(
        &self,
        value: String,
        hint: &'static str,
        multiline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Field {
        let field = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder(hint);
            let input = if multiline {
                input.multi_line(true).rows(5)
            } else {
                input
            };
            input.default_value(value)
        });
        cx.subscribe(&field, |this, _, event, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(form) = &mut this.form
                && form.error.take().is_some()
            {
                cx.notify();
            }
        })
        .detach();
        field
    }

    pub(super) fn open_new(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let expected_bytes = expected_size(&text);
        let mut magnets = magnet::Picker::default();
        magnets.set_links(&text);
        let links = self.field(
            text,
            "每行一个链接，支持 HTTP、HTTPS、磁力、eD2k、迅雷、HLS 和 DASH 点播",
            true,
            window,
            cx,
        );
        let filename = self.field(
            String::new(),
            "单个 HTTP 或 HTTPS 链接可改名，留空使用原名",
            false,
            window,
            cx,
        );
        let directory = self.field(
            crate::file_rules::initial(&self.profile, self.store.settings())
                .display()
                .to_string(),
            "请选择下载目录",
            false,
            window,
            cx,
        );
        cx.focus_view(&links, window);
        cx.subscribe(&directory, |this, field, event, cx| {
            if matches!(event, InputEvent::Change)
                && this.form.as_ref().is_some_and(|f| f.directory == field)
            {
                this.refresh_space(cx);
            }
        })
        .detach();
        let mut previous_len = links.read(cx).value().len();
        cx.subscribe_in(&links, window, move |this, field, event, window, cx| {
            if matches!(event, InputEvent::Change)
                && matches!(this.form.as_ref().map(|f| &f.fields), Some(Fields::New { links, .. }) if links == field)
            {
                let value = field.read(cx).value();
                let pasted = value.len().saturating_sub(previous_len) > 5;
                previous_len = value.len();
                if let Some(draft) = &mut this.capture
                    && draft.editing
                    && draft.rows.first().is_none_or(|row| {
                        crate::model::variant_origin(&row.source) != value.trim()
                    })
                {
                    // From here on this is a manual draft. Editing the URL
                    // must never cancel the original browser download.
                    if let Some(form) = &mut this.form {
                        form.media = draft.rows.first_mut().and_then(|row| row.choice.take());
                    }
                    this.cancel_capture();
                    cx.notify();
                }
                if pasted && this.capture.is_none() && !this.busy
                    && value.lines().filter(|l| !l.trim().is_empty()).count() > 1
                    && let Some(mut offers) = incoming::Offers::from_text(&value)
                {
                    if let Some(choice) = this.form.as_mut().and_then(|form| form.media.take()) {
                        offers.retain_choice(choice);
                    }
                    this.capture = Some(offers);
                    this.focus.focus(window);
                    cx.notify();
                }
                if let Some(form) = &mut this.form {
                    if form.media.as_ref().is_some_and(|choice| {
                        !crate::model::normalize_source(value.trim())
                            .is_ok_and(|url| choice.applies_to(&url))
                    }) {
                        form.media = None;
                    }
                    form.magnets.set_links(&value);
                    form.expected_bytes = form.magnets.expected_size(&value);
                    cx.notify();
                }
                this.refresh_torrent(cx);
            }
        }).detach();
        self.form = Some(Form {
            directory,
            free_space: None,
            expected_bytes,
            space_probe: None,
            from_capture: false,
            torrent: None,
            magnets,
            media: None,
            fields: Fields::New {
                links,
                filename,
                paused: false,
            },
            error: None,
            pending: None,
        });
        self.refresh_torrent(cx);
        self.refresh_space(cx);
        cx.notify();
    }

    fn refresh_space(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        form.free_space = None;
        form.space_probe = None;
        cx.notify();
        let directory = form.directory.clone();
        let value = directory.read(cx).value();
        let path = PathBuf::from(value.trim());
        if !can_probe_space(&path) {
            return;
        }
        form.space_probe = Some(cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_millis(180)).await;
            let free = cx
                .background_executor()
                .spawn(async move { crate::engine::disk::available(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = &mut this.form
                    && form.directory == directory
                    && form.directory.read(cx).value() == value
                {
                    form.free_space = free;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_appearance();
        self.prepare_options(window, cx);
        let settings = self.store.settings();
        let directory = self.field(
            settings.directory.display().to_string(),
            "请选择默认下载目录",
            false,
            window,
            cx,
        );
        let fields = Fields::Preferences {
            close_to_tray: settings.close_to_tray,
            concurrent: self.field(settings.concurrent.to_string(), "1–32", false, window, cx),
            connections: self.field(settings.connections.to_string(), "1–16", false, window, cx),
            download: self.field(
                (settings.download_limit / 1024).to_string(),
                "0",
                false,
                window,
                cx,
            ),
            upload: self.field(
                (settings.upload_limit / 1024).to_string(),
                "0",
                false,
                window,
                cx,
            ),
        };
        cx.focus_view(&directory, window);
        self.form = Some(Form {
            directory,
            free_space: None,
            expected_bytes: None,
            space_probe: None,
            from_capture: false,
            fields,
            torrent: None,
            magnets: Default::default(),
            media: None,
            error: None,
            pending: None,
        });
        cx.notify();
    }

    fn request_for_form(&self, form: &Form, cx: &App) -> Result<Request> {
        if let (Some(a), Some(opts)) = (&self.appearance, &self.options) {
            let original = self.store.settings();
            let mut extra = opts.values(cx)?;
            extra.effects = a.effects;
            let mut next = if form.unchanged_downloads(original, cx) {
                original.clone()
            } else {
                let Command::Configure(settings) = form.command(cx)? else {
                    anyhow::bail!("请重新打开设置");
                };
                settings
            };
            // Changing an unrelated preference must not answer the first-close
            // prompt, nor should rebuilding the form discard a saved choice.
            next.close_choice_made =
                original.close_choice_made || next.close_to_tray != original.close_to_tray;
            next.extra = Box::new(extra);
            return if &next == original {
                Ok(Request::Appearance(a.percent, a.sounds))
            } else {
                Ok(Request::Preferences(next, a.percent, a.sounds))
            };
        }
        let mut request = if let Some(offers) = &self.capture
            && let Fields::New {
                links,
                filename,
                paused,
            } = &form.fields
        {
            if offers.editing {
                anyhow::ensure!(
                    offers.rows.len() == 1
                        && crate::model::variant_origin(&offers.rows[0].source)
                            == links.read(cx).value().trim(),
                    "请重新确认下载链接"
                );
            }
            let directory = PathBuf::from(form.directory.read(cx).value().trim());
            offers.request(&directory, &filename.read(cx).value(), *paused)?
        } else {
            Request::Engine(form.command(cx)?)
        };
        form.magnets.apply(&mut request)?;
        Ok(request)
    }

    pub(super) fn submit_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        if self.busy || !self.online || self.inspect.is_some() || form.magnets.active.is_some() {
            return;
        }
        let request = self.request_for_form(form, cx);
        match request {
            Ok(request) => {
                let expected = match &request {
                    Request::Engine(Command::Add(items)) => items.len(),
                    Request::ReceiveBatch(items) => items.len(),
                    _ => 1,
                };
                if self.send(request, cx)
                    && let Some(form) = &mut self.form
                {
                    form.pending = Some(expected);
                    form.error = None;
                    // The session now owns the receipt until the durable ACK.
                    if let Some(offers) = &mut self.capture {
                        offers.release(&self.profile, true);
                    }
                }
            }
            Err(e) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(format!("{e:#}"));
                }
                cx.notify();
            }
        }
    }

    pub(super) fn pick_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_none() {
            self.open_new(String::new(), window, cx);
        }
        let Some(Form {
            fields: Fields::New { links, .. },
            ..
        }) = &self.form
        else {
            return;
        };
        let id = links.entity_id();
        let picker = AsyncFileDialog::new()
            .set_parent(window)
            .set_title("选择 BT 种子")
            .add_filter("BT 种子", &["torrent"]);
        cx.spawn_in(window, async move |this, cx| {
            let Some(files) = picker.pick_files().await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(form) = &mut this.form else { return };
                if !matches!(&form.fields, Fields::New { links, .. } if links.entity_id() == id) {
                    return;
                }
                let paths: Option<Vec<_>> = files.iter().map(|f| f.path().to_str()).collect();
                if let Some(paths) = paths {
                    form.append_links(&paths.join("\n"), window, cx);
                } else {
                    form.error = Some("种子路径包含无法识别的字符，请重命名后重试".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn pick_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        let id = form.directory.entity_id();
        let picker = AsyncFileDialog::new()
            .set_parent(window)
            .set_title("选择下载目录")
            .set_directory(form.directory.read(cx).value().as_str());
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = picker.pick_folder().await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                // A picker can outlive its form. Never change a newly opened form.
                let Some(form) = this.form.as_mut().filter(|f| f.directory.entity_id() == id)
                else {
                    return;
                };
                if let Some(path) = folder.path().to_str() {
                    form.directory
                        .update(cx, |field, cx| field.set_value(path.to_owned(), window, cx));
                    form.error = None;
                } else {
                    form.error = Some("目录路径包含无法识别的字符，请换一个目录".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn directory_row(&self, label: &'static str, directory: &Field, cx: &Context<Self>) -> Div {
        row()
            .gap(px(10.))
            .child(field_label(label).w(px(64.)))
            .child(div().min_w_0().flex_1().child(form_input(directory)))
            .child(
                button("browse", "浏览", false)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_directory(window, cx))),
            )
    }

    pub(super) fn fields_view(&self, form: &Form, cx: &Context<Self>) -> Div {
        let body = col().px(px(24.)).pb(px(18.));
        let magnets = form.magnets.has_links();
        let mixed = magnets && form.torrent.is_some();
        let editing = self.capture.as_ref().and_then(|o| o.rows.first());
        let choice = editing
            .and_then(|o| o.choice.as_ref())
            .or(form.media.as_ref());
        let media = editing.is_some_and(|o| o.media)
            || matches!(&form.fields, Fields::New { links, .. }
                if crate::engine::http::is_media(links.read(cx).value().trim()));
        let action = if choice.is_some() {
            "更改画质"
        } else if media {
            "选择画质"
        } else {
            "解析"
        };
        match &form.fields {
            Fields::New {
                links,
                filename,
                paused,
            } => body
                .gap(px(if mixed { 10. } else { 14. }))
                .child(
                    col()
                        .gap(px(7.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(8.))
                                        .child(field_label("下载链接").flex_shrink_0())
                                        .when_some(choice, |d, c| {
                                            d.child(
                                                options::muted(c.summary.clone())
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate(),
                                            )
                                        }),
                                )
                                .when(
                                    (self.capture.is_none() || media)
                                        && form.torrent.is_none()
                                        && !magnets,
                                    |d| {
                                        d.child(
                                            link_button("inspect-url", "search", action).on_click(
                                                cx.listener(|this, _, w, cx| {
                                                    this.inspect_draft(w, cx)
                                                }),
                                            ),
                                        )
                                        .child(div().w(px(1.)).h(px(13.)).bg(rgba(0x6593cc38)))
                                    },
                                )
                                .child(
                                    link_button("paste-links", "clipboard", "粘贴链接").on_click(
                                        cx.listener(|this, _, window, cx| {
                                            if let Some(form) = &mut this.form {
                                                let text = cx
                                                    .read_from_clipboard()
                                                    .and_then(|c| c.text())
                                                    .unwrap_or_default();
                                                form.append_links(&text, window, cx);
                                            }
                                        }),
                                    ),
                                )
                                .child(div().w(px(1.)).h(px(13.)).bg(rgba(0x6593cc38)))
                                .child(link_button("bt-links", "torrent", "添加种子").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.pick_torrent(window, cx)
                                    }),
                                )),
                        )
                        .child(FormInput {
                            field: links.clone(),
                            text_height: Some(if form.torrent.is_some() {
                                48.
                            } else if magnets {
                                88.
                            } else {
                                115.
                            }),
                            unit: None,
                        }),
                )
                .when_some(form.torrent.as_ref(), |body, preview| {
                    body.child(preview.view(if mixed { 2 } else { 4 }, cx))
                })
                .when(magnets, |body| body.child(form.magnets.manual_view(cx)))
                .when(!magnets && form.torrent.is_none(), |body| {
                    body.child(
                        row()
                            .gap(px(10.))
                            .child(field_label("文件名").w(px(64.)))
                            .child(div().min_w_0().flex_1().child(form_input(filename))),
                    )
                })
                .child(self.directory_row("保存到", &form.directory, cx))
                .child(
                    row().relative().child(
                        row()
                            .id("start-now")
                            .h(px(22.))
                            .cursor_pointer()
                            .gap(px(8.))
                            .text_size(px(13.))
                            .text_color(rgb(0x425370))
                            .hover(|d| d.text_color(rgb(BLUE)))
                            .child(self.switch(!*paused))
                            .child("添加后立即下载")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(Form {
                                    fields: Fields::New { paused, .. },
                                    ..
                                }) = &mut this.form
                                {
                                    *paused = !*paused;
                                    cx.notify();
                                }
                            })),
                    ),
                ),
            Fields::Preferences {
                concurrent,
                connections,
                download,
                upload,
                ..
            } => body
                .gap(px(12.))
                .child(self.directory_row("默认目录", &form.directory, cx))
                .child(div().h(px(1.)).bg(rgba(0x6593cc28)))
                .child(
                    row()
                        .gap(px(16.))
                        .child(number_field("同时下载任务数", "1–32", concurrent))
                        .child(number_field("单任务连接数", "1–16", connections)),
                )
                .child(
                    row()
                        .gap(px(16.))
                        .child(number_field("下载限速", "KB/s", download))
                        .child(number_field("上传限速", "KB/s", upload)),
                )
                .child(
                    row()
                        .gap(px(7.))
                        .px(px(10.))
                        .h(px(32.))
                        .rounded(px(8.))
                        .bg(glass::tint(116., 0xcfe6ff8a, 0xe1efff4f))
                        .text_size(px(12.))
                        .text_color(rgb(0x4e6487))
                        .child(icon("info", 15., BLUE))
                        .child("填 0 不限速。HTTP 和 BT 分别限速，BT 最低限速为 16 KB/s。"),
                ),
        }
    }

    pub(super) fn form_view(&self, frame: &motion::Frame, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        if let Some(editor) = &self.options {
            return self.options_view(form, editor, frame, cx);
        }
        if let Some(preview) = &form.magnets.active {
            return self.magnet_view(preview, cx);
        }
        if let Some(offers) = &self.capture
            && !offers.editing
        {
            return self.incoming_view(form, offers, cx);
        }
        let (symbol, title, action) = match &form.fields {
            Fields::New { .. }
                if form.from_capture && (self.capture.is_some() || form.pending.is_some()) =>
            {
                ("link", "接管浏览器下载", "确认接管")
            }
            Fields::New { paused, .. } => (
                "download",
                "新建下载任务",
                if *paused {
                    "添加任务"
                } else {
                    "立即下载"
                },
            ),
            Fields::Preferences { .. } => ("settings", "设置", "保存设置"),
        };
        let enabled = self.online
            && !self.busy
            && form
                .torrent
                .as_ref()
                .is_none_or(torrent::Preview::can_submit);
        let message = if !self.online {
            Some("下载引擎未就绪，请稍后再试")
        } else {
            form.error.as_deref()
        };
        floating_panel(if form.torrent.is_some() || form.magnets.has_links() {
            620.
        } else {
            510.
        })
        .child(
            row()
                .gap(px(10.))
                .px(px(24.))
                .h(px(if form.magnets.has_links() { 62. } else { 74. }))
                .child(panels::panel_title(symbol, title, BLUE).flex_1())
                .child(
                    row()
                        .id("close-form")
                        .size(px(30.))
                        .rounded_full()
                        .bg(glass::clear())
                        .shadow(vec![elevation(0x224c7920, 1., 5., -1.)])
                        .justify_center()
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(PALE)))
                        .active(|el| el.bg(rgb(0xd6e6fc)))
                        .child(icon("close", 17., GRAY))
                        .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                ),
        )
        .child(self.fields_view(form, cx))
        .when_some(message, |panel, text| {
            panel.child(
                row()
                    .gap(px(7.))
                    .mx(px(24.))
                    .mb(px(12.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(glass::tint(122., 0xffeff2dd, 0xffe6eba8))
                    .text_color(rgb(0xbf354b))
                    .text_size(px(13.))
                    .child(icon("alert", 15., RED))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .line_height(px(17.))
                            .line_clamp(2)
                            .child(text.to_owned()),
                    ),
            )
        })
        .child(
            panels::footer()
                .child(self.form_footer(form, cx))
                .child(
                    button("cancel-form", "取消", false)
                        .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                )
                .child(
                    button(
                        "submit-form",
                        if form.pending.is_some() {
                            "处理中…"
                        } else {
                            action
                        },
                        true,
                    )
                    .when(!enabled, |el| el.opacity(0.5).cursor_default())
                    .when(enabled, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.submit_form(cx)))
                    }),
                ),
        )
        .into_any_element()
    }

    pub(super) fn switch(&self, enabled: bool) -> impl IntoElement + use<> {
        let clock = self.clock.clone();
        let allows_motion = self.motion.allowed && self.effects().motion;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let t = window.with_global_id("switch".into(), |id, window| {
                    window.with_element_state(id, |old: Option<motion::Tween>, window| {
                        let target = enabled as u8 as f32;
                        let now = std::time::Instant::now();
                        let mut knob = old.unwrap_or_default();
                        if old.is_none() || !allows_motion || !motion::foreground(window) {
                            knob.jump(target);
                        }
                        knob.move_to(target, 170., now);
                        let position = knob.sample(now).clamp(0., 1.);
                        if (position - target).abs() > 0.001 {
                            clock.request(window);
                        }
                        (position, knob)
                    })
                });
                let shade = |off, on| rgb(off).blend(Rgba { a: t, ..rgb(on) });
                let track = linear_gradient(
                    165.,
                    linear_color_stop(shade(0xb1bfd3, 0x0a61ec), 0.),
                    linear_color_stop(shade(0xd3ddeb, 0x39a6ff), 1.),
                );
                let diameter = bounds.size.height - px(4.);
                let left = px(2.) + (bounds.size.width - bounds.size.height) * t;
                let thumb = Bounds::new(
                    bounds.origin + point(left, px(2.)),
                    size(diameter, diameter),
                );
                window.paint_quad(fill(bounds, track).corner_radii(bounds.size.height * 0.5));
                // A narrow highlight follows the inner edge at any display scale.
                let inset = px(1. / window.scale_factor());
                window.paint_quad(
                    fill(
                        bounds.inset(inset),
                        glass::tint(180., 0xffffff39, 0xffffff00),
                    )
                    .corner_radii(bounds.size.height * 0.5 - inset),
                );
                window.paint_shadows(
                    thumb,
                    (diameter * 0.5).into(),
                    &[elevation(0x0e305735, 1., 3., 0.)],
                );
                window.paint_quad(
                    fill(thumb, glass::tint(156., 0xffffffff, 0xeaf5ffff))
                        .corner_radii(diameter * 0.5)
                        .border_widths(inset)
                        .border_color(rgba(0xffffffea)),
                );
            },
        )
        .w(px(34.))
        .h(px(20.))
        .flex_shrink_0()
    }

    pub(super) fn form_footer(&self, form: &Form, cx: &Context<Self>) -> AnyElement {
        if form.from_capture {
            return options::muted(if self.capture.is_some() || form.pending.is_some() {
                "入队后取消浏览器下载"
            } else {
                "手动添加，保留浏览器下载"
            })
            .flex_1()
            .into_any_element();
        }
        if self.showing_appearance() {
            return self.appearance_footer(cx);
        }
        if let Fields::New { .. } = &form.fields
            && let Some(free) = form.free_space
        {
            let (text, short) = space_hint(free, [form.expected_bytes]);
            return div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(if short { RED } else { GRAY }))
                .child(text)
                .into_any_element();
        }
        #[cfg(windows)]
        if let Fields::Preferences { close_to_tray, .. } = &form.fields {
            return row()
                .id("close-to-tray")
                .flex_1()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(rgb(0x425370))
                .hover(|d| d.text_color(rgb(BLUE)))
                .child(self.switch(*close_to_tray))
                .child("关闭窗口时收至托盘")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(Form {
                        fields: Fields::Preferences { close_to_tray, .. },
                        pending: None,
                        ..
                    }) = &mut this.form
                    {
                        *close_to_tray = !*close_to_tray;
                        cx.notify();
                    }
                }))
                .into_any_element();
        }
        row()
            .flex_1()
            .gap(px(5.))
            .text_size(px(12.))
            .text_color(rgb(GRAY))
            .child(keycap(SHORTCUT_KEY))
            .child("+")
            .child(keycap(if cfg!(target_os = "macos") {
                "Return"
            } else {
                "Enter"
            }))
            .child("提交")
            .into_any_element()
    }
}

fn keycap(key: &'static str) -> Div {
    row()
        .h(px(21.))
        .px(px(6.))
        .bg(glass::clear())
        .rounded(px(5.))
        .border_1()
        .border_color(rgba(0x7393c02e))
        .text_color(rgb(0x526786))
        .child(key)
}

fn field_label(label: &'static str) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(0x364964))
        .child(label)
}

pub(super) fn check(on: bool, partial: bool) -> Div {
    row()
        .justify_center()
        .size(px(16.))
        .flex_shrink_0()
        .rounded(px(5.))
        .border_1()
        .bg(glass::clear())
        .border_color(rgba(0x7491b899))
        .when(on || partial, |d| {
            d.border_color(rgba(0x1268f580))
                .bg(glass::tint(152., 0x3293fffe, 0x115bf3ff))
                .child(icon(if partial { "minimize" } else { "check" }, 13., WHITE))
        })
}

fn link_button(id: &'static str, symbol: &'static str, text: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .gap(px(5.))
        .px(px(7.))
        .h(px(26.))
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|el| el.bg(glass::clear()))
        .active(|el| el.bg(rgba(0x96c9ff65)))
        .text_size(px(13.))
        .text_color(rgb(BLUE))
        .child(icon(symbol, 15., BLUE))
        .child(text)
}

pub(super) fn number_field(label: &'static str, unit: &'static str, field: &Field) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .gap(px(6.))
        .child(field_label(label))
        .child(FormInput {
            field: field.clone(),
            text_height: None,
            unit: Some(unit),
        })
}

#[cfg(test)]
mod tests {
    use super::{can_probe_space, settings_from_fields};
    use std::path::Path;

    #[test]
    fn free_space_probe_accepts_local_absolute_paths_but_skips_unc_and_relative_paths() {
        assert!(!can_probe_space(Path::new("Downloads")));
        assert!(!can_probe_space(Path::new("//host/share")));
        assert!(!can_probe_space(Path::new(r"\\host\share")));
        #[cfg(unix)]
        assert!(can_probe_space(Path::new("/home/user/下载")));
        #[cfg(windows)]
        assert!(can_probe_space(Path::new(r"C:\Users\user\下载")));
    }

    #[test]
    fn capacity_hint_distinguishes_unknown_files_and_handles_overflow() {
        assert_eq!(
            super::space_hint(10, [Some(5), Some(5)]),
            ("预计 10 B · 可用 10 B".into(), false)
        );
        assert_eq!(
            super::space_hint(10, [Some(5), Some(7), None]),
            ("空间可能不足 · 至少还差 2 B".into(), true)
        );
        assert_eq!(
            super::space_hint(10, [None, Some(7)]),
            ("已知 7 B · 另有 1 项大小未知".into(), false)
        );
        assert_eq!(
            super::space_hint(10, [None]),
            ("磁盘可用 10 B".into(), false)
        );
        assert!(super::space_hint(10, [Some(u64::MAX), Some(1)]).1);
    }

    #[test]
    fn size_hint_is_limited_to_one_unambiguous_link() {
        let link = "ed2k://|file|test.iso|6557558784|6DBE9491E4C28661C858D40AFFD97814|/";
        let magnet = "magnet:?xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584&xl=6557558784";
        assert_eq!(super::expected_size(link), Some(6_557_558_784));
        assert_eq!(super::expected_size(magnet), Some(6_557_558_784));
        assert_eq!(super::expected_size(&format!("{magnet}&so=1")), None);
        assert_eq!(super::expected_size(&format!("{magnet}&xl=9")), None);
        assert_eq!(super::expected_size(&format!("{link}\n{magnet}")), None);
        assert_eq!(super::expected_size("https://example.com/file?xl=42"), None);
    }

    #[test]
    fn limits_convert_to_bytes_once_and_accept_zero() -> anyhow::Result<()> {
        let settings = settings_from_fields(std::env::temp_dir(), ["32", "16", "0", "1000000"])?;
        assert_eq!(settings.download_limit, 0);
        assert_eq!(settings.upload_limit, 1_024_000_000);
        Ok(())
    }

    #[test]
    fn invalid_preferences_cannot_be_dispatched() {
        let valid = ["1", "1", "0", "0"];
        for (i, bad) in [
            (0, "0"),
            (0, "33"),
            (1, "17"),
            (2, "-1"),
            (2, ""),
            (3, "1000001"),
            (3, "4294967296"),
        ] {
            let mut values = valid;
            values[i] = bad;
            assert!(
                settings_from_fields(std::env::temp_dir(), values).is_err(),
                "{values:?}"
            );
        }
        assert!(settings_from_fields("relative".into(), valid).is_err());
    }
}
