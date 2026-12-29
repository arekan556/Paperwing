//! A single draft backs all preference pages. Switching pages only changes
//! navigation and focus. The glass material stays attached to the window.
use super::*;
mod sites;
use crate::browser_install::{self, Browser, Status as Registration};
use crate::preferences::{Extra, parse_time, time_text};
use anyhow::{Context as _, Result};
use forms::{form_input, number_field};

type Field = Entity<InputState>;

const RAIL_WIDTH: f32 = 177.;
const HEADER_HEIGHT: f32 = 92.;
pub(super) const GUTTER: f32 = 24.;

#[derive(Default, Clone, Copy, Eq, PartialEq)]
pub(super) enum Page {
    #[default]
    Downloads,
    Files,
    Network,
    Sites,
    Schedule,
    Browser,
    #[cfg(windows)]
    System,
    Appearance,
    #[cfg(windows)]
    Updates,
}

const SECTIONS: &[(Page, &str, &str, &str)] = &[
    (
        Page::Downloads,
        "download",
        "下载设置",
        "管理默认目录、同时下载的任务数和带宽。",
    ),
    (
        Page::Files,
        "folder",
        "文件管理",
        "指定新任务的保存方式，已下载的文件保持原位。",
    ),
    (
        Page::Network,
        "link",
        "网络与协议",
        "新建或恢复下载时生效。代理仅用于 HTTP、HLS 和 DASH。",
    ),
    (
        Page::Sites,
        "speed",
        "站点规则",
        "按下载地址的域名限制并发和带宽，具体子域名的规则优先。",
    ),
    (
        Page::Schedule,
        "clock",
        "分时限速",
        "每天按电脑的本地时间自动切换下载上限。",
    ),
    (
        Page::Browser,
        "all",
        "浏览器扩展",
        "为当前用户注册 Chrome 或 Edge 连接，再到对应浏览器加载扩展。",
    ),
    #[cfg(windows)]
    (
        Page::System,
        "settings",
        "系统与通知",
        "管理 Windows 启动项、电源和托盘提醒。",
    ),
    #[cfg(windows)]
    (
        Page::Appearance,
        "material",
        "外观与声音",
        "调整窗口材质、界面动效和下载提示音。",
    ),
    #[cfg(not(windows))]
    (
        Page::Appearance,
        "material",
        "外观",
        "调整窗口透明度、折纸装饰和界面动效。",
    ),
    #[cfg(windows)]
    (
        Page::Updates,
        "down-circle",
        "软件更新",
        "仅接收签名验证通过的版本，重启前会保留当前程序。",
    ),
];

pub(super) struct Editor {
    pub page: Page,
    pub(super) draft: Box<Extra>,
    site_form: Option<sites::RuleForm>,
    proxy: Field,
    connect: Field,
    idle: Field,
    retries: Field,
    delay: Field,
    magnet: Field,
    hls: Field,
    hls_retry: Field,
    start: Field,
    end: Field,
    limit: Field,
    #[cfg(windows)]
    pub feed: Field,
    #[cfg(windows)]
    pub full_feed: Field,
    #[cfg(windows)]
    startup: Result<bool, String>,
    browsers: [BrowserState; 2],
    pub note: Option<(String, bool)>,
}

struct BrowserState {
    browser: Browser,
    registration: Registration,
    contact: Option<crate::bridge::Heartbeat>,
}

impl BrowserState {
    fn read(browser: Browser, profile: &std::path::Path) -> Self {
        let id = match browser {
            Browser::Chrome => "chrome",
            Browser::Edge => "edge",
        };
        Self {
            browser,
            registration: browser_install::status(browser),
            contact: crate::bridge::heartbeat(profile, id),
        }
    }

    fn summary(&self) -> String {
        let registration = match self.registration {
            Registration::Missing => "未注册",
            Registration::Registered => "当前用户已注册",
            Registration::NeedsUpdate => "仅本地版已注册",
            Registration::Conflict if !cfg!(windows) => "现有配置冲突",
            Registration::Conflict => "已有其他安装占用",
            Registration::Unavailable => "无法读取注册状态",
        };
        let Some(last) = &self.contact else {
            return format!("{registration}  ·  尚未检测到扩展");
        };
        let elapsed = match last.seen_secs {
            0..=59 => "刚刚".to_owned(),
            60..=3599 => format!("{} 分钟前", last.seen_secs / 60),
            3600..=86399 => format!("{} 小时前", last.seen_secs / 3600),
            s => format!("{} 天前", s / 86400),
        };
        let mode = if last.automatic {
            "自动接管"
        } else {
            "手动发送"
        };
        format!(
            "{registration}  ·  {elapsed}连接 v{}  ·  {mode}",
            crate::display_version(&last.version)
        )
    }
}

fn removal_notice(browser: Browser) -> &'static str {
    match browser {
        Browser::Chrome => "已移除 Chrome 注册",
        Browser::Edge if cfg!(windows) => {
            "已移除 Edge 注册。Edge 仍可能沿用 Chrome 注册，请在扩展中关闭自动接管。"
        }
        Browser::Edge => "已移除 Edge 注册",
    }
}

fn extension_instructions(store_id: Option<&str>) -> &'static str {
    if store_id.is_some() {
        "Edge 商店版请先注册或更新连接。手动安装请在扩展管理页开启开发人员模式，加载 extension 文件夹。只启用一个版本。"
    } else {
        "在扩展管理页开启开发者模式，选择「加载已解压的扩展」，选中 extension 文件夹。打开扩展即可检测连接并设置规则。"
    }
}

impl Editor {
    pub(super) fn values(&self, cx: &App) -> Result<Extra> {
        let value = |f: &Field| f.read(cx).value().trim().to_owned();
        let int = |f: &Field, label: &str| {
            value(f)
                .parse::<u32>()
                .with_context(|| format!("{label}需要输入整数"))
        };
        let mut e = *self.draft.clone();
        let n = &mut e.network;
        n.proxy = value(&self.proxy);
        n.connect_timeout_s = int(&self.connect, "连接超时")?.into();
        n.idle_timeout_s = int(&self.idle, "读取超时")?.into();
        n.retries = int(&self.retries, "HTTP 重试")?;
        n.retry_delay_ms = int(&self.delay, "重试间隔")?.into();
        n.magnet_timeout_s = int(&self.magnet, "磁力解析超时")?.into();
        n.hls_parallel = int(&self.hls, "HLS / DASH 并发")? as usize;
        n.hls_retries = int(&self.hls_retry, "分片重试")?;
        e.schedule.start_minute = parse_time(&value(&self.start))?;
        e.schedule.end_minute = parse_time(&value(&self.end))?;
        let limit = value(&self.limit);
        if limit != (e.schedule.download_limit / 1024).to_string() {
            e.schedule.download_limit = u64::from(int(&self.limit, "分时下载上限")?) * 1024;
        }
        #[cfg(windows)]
        {
            e.updates.source = value(&self.feed);
            e.updates.full_url = value(&self.full_feed);
        }
        if let Some(form) = &self.site_form {
            form.apply(&mut e.sites, cx).context("站点规则")?;
        }
        e.validate()?;
        Ok(e)
    }

    pub fn page_index(&self) -> usize {
        self.page as usize
    }

    fn refresh(&mut self, profile: &std::path::Path) {
        self.browsers = [Browser::Chrome, Browser::Edge].map(|b| BrowserState::read(b, profile));
    }
}

pub(super) fn minor(id: &'static str, label: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .cursor_pointer()
        .justify_center()
        .px(px(12.))
        .h(px(31.))
        .rounded(px(9.))
        .bg(glass::clear())
        .border_1()
        .border_color(rgba(0xffffffde))
        .text_size(px(13.))
        .text_color(rgb(0x245cab))
        .font_weight(FontWeight::MEDIUM)
        .shadow(glass::soft_shadow())
        .hover(|d| d.bg(rgb(WHITE)).text_color(rgb(BLUE)))
        .active(|d| d.bg(rgb(0xdceaff)))
        .child(label)
}

pub(super) fn group() -> Div {
    col()
        .rounded(px(15.))
        .border_1()
        .border_color(rgba(0xffffffdc))
        .bg(glass::tint(155., 0xffffffbe, 0xf4f9ff8c))
        .px(px(16.))
        .shadow(glass::soft_shadow())
}

fn separator() -> Div {
    div().h(px(1.)).bg(rgba(0x6195cc25))
}

pub(super) fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(0x607797))
        .child(text.into())
}

fn option_label(title: &'static str, subtitle: &'static str) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .gap(px(3.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(muted(subtitle))
}

fn inner() -> Div {
    col().px(px(GUTTER)).gap(px(14.)).pt(px(1.))
}

impl Desktop {
    pub(super) fn settings_group(&self, radius: f32) -> Div {
        let clarity = f32::from(self.transparency()) / 100.;
        group()
            .relative()
            .rounded(px(radius))
            .border_color(rgba(0xffffffcd))
            .bg(glass::tint(145., 0xffffffbc, 0xe7f4ffa3).opacity(1. - 0.55 * clarity))
            .child(glass::crystal(radius, clarity))
    }

    pub(super) fn prepare_options(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let extra = self.store.settings().extra.clone();
        let net = &extra.network;
        let s = &extra.schedule;
        let mut field = |text, hint| self.field(text, hint, false, w, cx);
        self.options = Some(Editor {
            page: Page::Downloads,
            proxy: field(
                net.proxy.clone(),
                "留空使用系统代理，输入 direct 直连，或填写 http://地址:端口",
            ),
            connect: field(net.connect_timeout_s.to_string(), "3–180"),
            idle: field(net.idle_timeout_s.to_string(), "5–600"),
            retries: field(net.retries.to_string(), "0–10"),
            delay: field(net.retry_delay_ms.to_string(), "100–30000"),
            magnet: field(net.magnet_timeout_s.to_string(), "15–900"),
            hls: field(net.hls_parallel.to_string(), "1–8"),
            hls_retry: field(net.hls_retries.to_string(), "0–10"),
            start: field(time_text(s.start_minute), "09:00"),
            end: field(time_text(s.end_minute), "18:00"),
            limit: field((s.download_limit / 1024).to_string(), "0"),
            #[cfg(windows)]
            feed: field(
                extra.updates.source.clone(),
                if option_env!("PEREGRINE_UPDATE_URL").is_some() {
                    "留空使用内置更新源"
                } else {
                    "https://…/manifest.json"
                },
            ),
            #[cfg(windows)]
            full_feed: field(
                extra.updates.full_url.clone(),
                "留空使用清单地址，也可填写 HTTPS 完整包地址 .pff",
            ),
            draft: extra,
            site_form: None,
            #[cfg(windows)]
            startup: crate::system::startup().map_err(|e| e.to_string()),
            browsers: [Browser::Chrome, Browser::Edge]
                .map(|b| BrowserState::read(b, &self.profile)),
            note: None,
        });
    }

    fn switch_page(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.options
            && !self.busy
        {
            o.page = page;
            o.note = None;
            if page == Page::Browser {
                o.refresh(&self.profile);
            }
            self.focus.focus(w);
            cx.notify();
        }
    }

    fn option_rail(&self, editor: &Editor, position: f32, cx: &Context<Self>) -> Div {
        let active = editor.page;
        let clarity = f32::from(self.transparency()) / 100.;
        let mut rail = col().relative().gap(px(4.)).child(
            canvas(
                |_, _, _| (),
                move |mut b, _, window, _| {
                    b.origin.y += px(position * 38.);
                    window.paint_shadows(
                        b,
                        px(11.).into(),
                        &[
                            elevation(0x215ea333, 2. + 2. * clarity, 9. + clarity, -2.),
                            elevation(0x386fc129, 1., 2., -0.5),
                        ],
                    );
                    window.paint_quad(
                        fill(
                            b,
                            glass::tint(155., 0xffffffff, 0xe2f0ffd9).opacity(1. - clarity * 0.4),
                        )
                        .corner_radii(px(11.))
                        .border_color(rgba(0xfffffff5))
                        .border_widths(px(1.)),
                    );
                    window.paint_quad(
                        fill(
                            b.inset(px(1.)),
                            glass::tint(170., 0xffffff97, 0xb0d3ff1b).opacity(clarity),
                        )
                        .corner_radii(px(10.)),
                    );
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(34.)),
        );
        for &(page, symbol, label, _) in SECTIONS {
            let selected = active == page;
            #[cfg(windows)]
            let update_badge = page == Page::Updates && self.has_update();
            #[cfg(not(windows))]
            let update_badge = false;
            let color = if selected { 0x105edb } else { 0x445d7d };
            rail = rail.child(
                row()
                    .id(("preferences-section", page as usize))
                    .cursor_pointer()
                    .h(px(34.))
                    .gap(px(10.))
                    .px(px(14.))
                    .rounded(px(11.))
                    .text_color(rgb(color))
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(!selected, |d| d.hover(|d| d.bg(rgba(0xffffff7a))))
                    .child(icon(symbol, 17., color))
                    .child(label)
                    .when(update_badge, |d| {
                        d.child(div().flex_1())
                            .child(div().size(px(7.)).rounded_full().bg(rgb(BLUE)))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| this.switch_page(page, w, cx))),
            );
        }
        col()
            .w(px(RAIL_WIDTH))
            .h_full()
            .px(px(13.))
            .flex_shrink_0()
            .child(
                row()
                    .pl(px(12.))
                    .h(px(76.))
                    .gap(px(10.))
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("设置"),
            )
            .child(rail)
            .child(div().flex_1())
            .child(
                row().px(px(12.)).pb(px(21.)).gap(px(7.)).child(
                    div()
                        .when(cfg!(windows), |d| d.font_family("Segoe UI"))
                        .text_size(px(12.))
                        .text_color(rgb(GRAY))
                        .child(format!(
                            "v{}",
                            crate::display_version(env!("CARGO_PKG_VERSION"))
                        )),
                ),
            )
    }

    pub(super) fn options_view(
        &self,
        form: &forms::Form,
        editor: &Editor,
        frame: &motion::Frame,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (_, _, title, subtitle) = SECTIONS[editor.page_index()];
        let body = match editor.page {
            Page::Downloads => self.fields_view(form, cx),
            Page::Files => self.file_options(editor, cx),
            Page::Network => self.network_options(editor, cx),
            Page::Sites => self.site_options(editor, cx),
            Page::Schedule => self.schedule_options(editor, cx),
            #[cfg(windows)]
            Page::System => self.system_options(editor, cx),
            Page::Browser => self.browser_options(editor, cx),
            Page::Appearance => self.appearance_view(cx),
            #[cfg(windows)]
            Page::Updates => self.update_options(editor, cx),
        };
        let ready = self.online && !self.busy;
        let note = if !self.online {
            Some(("下载引擎未就绪，请稍后再试", true))
        } else if let Some(error) = form.error.as_deref() {
            Some((error, true))
        } else {
            editor.note.as_ref().map(|(text, b)| (text.as_str(), *b))
        };
        let footer_text = if let Some((text, error)) = note {
            div()
                .flex_1()
                .min_w_0()
                .line_clamp(3)
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(if error { RED } else { 0x326da5 }))
                .child(text.to_owned())
                .into_any_element()
        } else if matches!(editor.page, Page::Downloads | Page::Appearance) {
            self.form_footer(form, cx)
        } else {
            muted(match editor.page {
                Page::Browser => "连接注册和移除立即生效",
                #[cfg(windows)]
                Page::System => "启动项立即生效",
                #[cfg(windows)]
                Page::Updates => "保存后记住更新偏好",
                _ => "保存时一并应用各页修改",
            })
            .flex_1()
            .into_any_element()
        };
        let clarity = f32::from(self.transparency()) / 100.;
        let opacity = self.settings_opacity();
        // The face follows the material slider, independently of navigation.
        // Only the sheet and its adornments fade. The track is its sibling.
        let face = div()
            .absolute()
            .inset_0()
            .rounded(px(19.))
            .border_1()
            .border_color(rgba(0xffffffef))
            .bg(linear_gradient(
                138.,
                linear_color_stop(
                    Rgba {
                        a: 0.98 - clarity * 0.18,
                        ..rgb(0xeff8ff)
                    },
                    0.,
                ),
                linear_color_stop(
                    Rgba {
                        a: 0.94 - clarity * 0.20,
                        ..rgb(0xcfe6ff)
                    },
                    1.,
                ),
            ))
            .shadow(vec![
                elevation(0x07265e40, 17., 48., -10.),
                elevation(0x05266b16, 4., 12., 0.),
            ])
            .child(glass::crystal(19., clarity))
            .opacity(opacity)
            .when(opacity == 0., |d| d.invisible());
        col()
            .relative()
            .w(px(748.))
            .h(px(500.))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .child(face)
            .child(
                row()
                    .size_full()
                    .p(px(1.))
                    .opacity(opacity)
                    .when(opacity == 0., |d| d.invisible())
                    .child(self.option_rail(editor, frame.settings, cx))
                    .child(div().w(px(1.)).h(px(448.)).bg(rgba(0x608ec632)))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .h_full()
                            .child(
                                row()
                                    .h(px(HEADER_HEIGHT))
                                    .flex_shrink_0()
                                    .px(px(GUTTER))
                                    .gap(px(6.))
                                    .child(
                                        col()
                                            .flex_1()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(20.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(title),
                                            )
                                            .child(muted(subtitle)),
                                    )
                                    .child(
                                        row()
                                            .id("settings-close")
                                            .size(px(30.))
                                            .rounded_full()
                                            .justify_center()
                                            .bg(glass::clear())
                                            .shadow(glass::soft_shadow())
                                            .cursor_pointer()
                                            .hover(|d| d.bg(rgb(WHITE)))
                                            .child(icon("close", 17., GRAY))
                                            .on_click(
                                                cx.listener(|this, _, w, cx| this.dismiss(w, cx)),
                                            ),
                                    ),
                            )
                            .child(div().flex_1().min_h_0().child(body))
                            .child(div().mx(px(GUTTER)).h(px(1.)).bg(rgba(0x7497c632)))
                            .child(
                                panels::footer()
                                    .flex_shrink_0()
                                    .h(px(73.))
                                    .child(footer_text)
                                    .child(button("cancel-settings", "取消", false).on_click(
                                        cx.listener(|this, _, w, cx| this.dismiss(w, cx)),
                                    ))
                                    .child(
                                        button(
                                            "save-settings",
                                            if self.busy {
                                                "保存中…"
                                            } else {
                                                "保存设置"
                                            },
                                            true,
                                        )
                                        .when(!ready, |d| d.opacity(0.5).cursor_default())
                                        .when(ready, |d| {
                                            d.on_click(
                                                cx.listener(|this, _, _, cx| this.submit_form(cx)),
                                            )
                                        }),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(self.tuning(), |d| d.occlude()),
            )
            .when(editor.page == Page::Appearance, |panel| {
                // Match the first card's inner track. The sidebar, divider,
                // header and body gutters stay in place throughout a drag.
                panel.child(
                    div()
                        .absolute()
                        .left(px(1. + RAIL_WIDTH + 1. + GUTTER))
                        .right(px(1. + GUTTER))
                        .top(px(1. + HEADER_HEIGHT + appearance::STRIP_TOP))
                        .h(px(66.))
                        .child(self.material_slider(cx)),
                )
            })
            .into_any_element()
    }

    pub(super) fn option_toggle(
        &self,
        title: &'static str,
        caption: &'static str,
        height: f32,
        enabled: bool,
        value: fn(&mut Extra) -> &mut bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        row()
            .id(title)
            .cursor_pointer()
            .gap(px(12.))
            .h(px(height))
            .child(option_label(title, caption))
            .child(self.switch(enabled))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(e) = &mut this.options
                    && !this.busy
                {
                    let flag = value(&mut e.draft);
                    *flag = !*flag;
                    if let Some(form) = &mut this.form {
                        form.error = None;
                    }
                    cx.notify();
                }
            }))
    }

    fn file_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        inner()
            .child(
                self.settings_group(15.)
                    .child(self.option_toggle(
                        "记住上次保存目录",
                        "新建任务时优先使用上次成功添加的目录。",
                        76.,
                        e.draft.files.remember,
                        |e| &mut e.files.remember,
                        cx,
                    ))
                    .child(separator())
                    .child(self.option_toggle(
                        "按文件类型分类",
                        "将视频、音乐、压缩包、文档和软件放入相应子目录。",
                        76.,
                        e.draft.files.categorize,
                        |e| &mut e.files.categorize,
                        cx,
                    ))
                    .child(separator())
                    .child(self.option_toggle(
                        "新建时检查重名",
                        "预计文件名已被占用时，提示改名或更换目录。",
                        76.,
                        e.draft.files.reject_duplicate,
                        |e| &mut e.files.reject_duplicate,
                        cx,
                    )),
            )
            .child(muted(
                "服务器返回不同文件名或下载时发生冲突，程序会自动编号，保留原文件。",
            ))
    }

    fn network_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        let fields = || row().gap(px(12.));
        inner()
            .gap(px(8.))
            .child(
                col()
                    .gap(px(6.))
                    .child(div().text_size(px(13.)).child("HTTP / HLS / DASH 代理"))
                    .child(form_input(&e.proxy)),
            )
            .child(
                fields()
                    .child(number_field("连接超时", "秒", &e.connect))
                    .child(number_field("读取超时", "秒", &e.idle))
                    .child(number_field("HTTP 重试", "次", &e.retries))
                    .child(number_field("首次重试间隔", "毫秒", &e.delay)),
            )
            .child(
                fields()
                    .child(number_field("磁力解析超时", "秒", &e.magnet))
                    .child(number_field("HLS / DASH 分片并发", "1–8", &e.hls))
                    .child(number_field("单个分片重试", "次", &e.hls_retry)),
            )
            .child(
                self.settings_group(10.)
                    .child(self.option_toggle(
                        "为公开 BT 任务补充 Tracker",
                        "可帮助查找节点。Tracker 会收到你的 IP 和种子哈希。",
                        52.,
                        e.draft.network.public_trackers,
                        |e| &mut e.network.public_trackers,
                        cx,
                    ))
                    .child(separator())
                    .child(self.option_toggle(
                        "为电驴任务启用 Kad 找源",
                        "使用本机数据目录的 nodes.dat 引导。对等节点可见你的 IP 和文件哈希。",
                        52.,
                        e.draft.network.ed2k_kad,
                        |e| &mut e.network.ed2k_kad,
                        cx,
                    )),
            )
    }

    fn schedule_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        inner()
            .gap(px(18.))
            .child(self.settings_group(15.).child(self.option_toggle(
                "启用分时限速",
                "支持跨午夜时段，结束后恢复「下载设置」中的速度。",
                74.,
                e.draft.schedule.enabled,
                |e| &mut e.schedule.enabled,
                cx,
            )))
            .child(
                row()
                    .gap(px(13.))
                    .child(number_field("开始时间", "", &e.start))
                    .child(number_field("结束时间", "", &e.end))
                    .child(number_field("时段下载上限", "KB/s", &e.limit)),
            )
            .child(muted(
                "时间采用 24 小时制。上限填 0 表示时段内不限速。HTTP 和 BT 分别限速。",
            ))
    }

    #[cfg(windows)]
    fn system_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        let startup = row()
            .id("startup-option")
            .h(px(55.))
            .gap(px(12.))
            .child(option_label(
                "登录 Windows 后启动",
                "仅对当前 Windows 账户生效。",
            ))
            .when_some(e.startup.as_ref().ok().copied(), |d, on| {
                d.child(self.switch(on))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let result = crate::system::set_startup(!on);
                        if let Some(options) = &mut this.options {
                            options.startup = crate::system::startup().map_err(|e| e.to_string());
                            options.note = result.err().map(|e| (e.to_string(), true));
                        }
                        cx.notify();
                    }))
            })
            .when(e.startup.is_err(), |d| d.child(muted("不可用")));
        inner()
            .child(
                self.settings_group(15.)
                    .child(startup)
                    .child(separator())
                    .child(self.option_toggle(
                        "复制链接时唤起下载窗口",
                        "仅在运行时识别下载链接，确认后才开始下载。",
                        55.,
                        e.draft.system.clipboard_links,
                        |e| &mut e.system.clipboard_links,
                        cx,
                    ))
                    .child(separator())
                    .child(self.option_toggle(
                        "下载时防止自动休眠",
                        "允许屏幕熄灭，暂停或下载结束后恢复系统设置。",
                        55.,
                        e.draft.system.keep_awake,
                        |e| &mut e.system.keep_awake,
                        cx,
                    )),
            )
            .child(
                self.settings_group(15.)
                    .child(self.option_toggle(
                        "下载完成通知",
                        "在 Windows 通知区显示完成数量。",
                        55.,
                        e.draft.system.notify_success,
                        |e| &mut e.system.notify_success,
                        cx,
                    ))
                    .child(separator())
                    .child(self.option_toggle(
                        "下载失败通知",
                        "只显示失败数量，隐藏文件名与下载链接。",
                        55.,
                        e.draft.system.notify_failure,
                        |e| &mut e.system.notify_failure,
                        cx,
                    )),
            )
            .when_some(e.startup.as_ref().err(), |d, s| d.child(muted(s.clone())))
    }

    fn browser_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        let store_id = browser_install::edge_store_id();
        let mut list = self.settings_group(15.);
        for state in &e.browsers {
            let browser = state.browser;
            let (name, uri) = match browser {
                Browser::Chrome => ("Chrome", "chrome://extensions"),
                Browser::Edge => ("Edge", "edge://extensions"),
            };
            let registered = state.registration == Registration::Registered;
            let upgrade = state.registration == Registration::NeedsUpdate;
            let conflict = matches!(
                state.registration,
                Registration::Conflict | Registration::Unavailable
            );
            if browser == Browser::Edge {
                list = list.child(separator());
            }
            list = list.child(
                row()
                    .id(name)
                    .gap(px(9.))
                    .h(px(74.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                                    .child(
                                        div()
                                            .id(uri)
                                            .text_color(rgb(BLUE))
                                            .text_size(px(12.))
                                            .cursor_pointer()
                                            .child("复制管理页地址")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    uri.to_owned(),
                                                ));
                                                this.option_feedback(
                                                    Ok("已复制地址，请粘贴到浏览器地址栏"),
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                            .child(muted(state.summary()).truncate()),
                    )
                    .when(upgrade, |d| {
                        d.child(
                            minor("remove-legacy-edge", "移除注册").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.option_feedback(
                                        browser_install::unregister(browser)
                                            .map(|_| removal_notice(browser)),
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .child(
                        minor(
                            "register-host",
                            if registered {
                                "移除注册"
                            } else if upgrade {
                                "更新连接"
                            } else {
                                "注册连接"
                            },
                        )
                        .when(conflict, |d| d.opacity(0.45).cursor_default())
                        .when(!conflict, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                let result = if registered {
                                    browser_install::unregister(browser)
                                        .map(|_| removal_notice(browser))
                                } else {
                                    browser_install::register(browser).map(|_| {
                                        if browser == Browser::Edge && store_id.is_some() {
                                            "已注册 Edge 连接，请在扩展中点「重新检测」"
                                        } else {
                                            "已为当前用户注册，请加载扩展并检测连接"
                                        }
                                    })
                                };
                                this.option_feedback(result, cx);
                            }))
                        }),
                    ),
            );
        }
        inner()
            .child(list)
            .child(muted(extension_instructions(store_id)))
            .child(
                row()
                    .gap(px(10.))
                    .when_some(store_id, |d, id| {
                        d.child(minor("edge-store", "Edge 商店").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let link = format!(
                                    "https://microsoftedge.microsoft.com/addons/detail/{id}"
                                );
                                let result = open::that_detached(link)
                                    .map(|_| "已在浏览器中打开商店页面")
                                    .map_err(Into::into);
                                this.option_feedback(result, cx);
                            },
                        )))
                    })
                    .child(
                        minor("show-extension", "打开扩展目录").on_click(cx.listener(
                            |this, _, _, cx| {
                                let result = browser_install::extension_dir().and_then(|p| {
                                    open::that_detached(p)?;
                                    Ok("已打开扩展目录")
                                });
                                this.option_feedback(result, cx);
                            },
                        )),
                    )
                    .child(
                        minor("copy-extension", "复制目录路径").on_click(cx.listener(
                            |this, _, _, cx| {
                                let result = browser_install::extension_dir().map(|p| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        p.display().to_string(),
                                    ));
                                    "已复制扩展目录"
                                });
                                this.option_feedback(result, cx);
                            },
                        )),
                    )
                    .child(minor("refresh-extension", "刷新状态").on_click(cx.listener(
                        |this, _, _, cx| this.option_feedback(Ok("已刷新连接记录"), cx),
                    ))),
            )
            .child(muted(
                "自动接管默认关闭。站点例外、文件类型和最小大小在扩展中设置。",
            ))
    }

    fn option_feedback(&mut self, result: Result<&str>, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.options {
            o.refresh(&self.profile);
            o.note = Some(match result {
                Ok(text) => (text.to_owned(), false),
                Err(e) => (format!("{e:#}"), true),
            });
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Browser, BrowserState, Page, Registration, SECTIONS, extension_instructions, removal_notice,
    };

    #[test]
    fn every_settings_page_has_the_matching_rail_index_and_header() {
        for (index, &(page, _, title, _)) in SECTIONS.iter().enumerate() {
            assert_eq!(page as usize, index, "{title}");
        }
        assert_eq!(SECTIONS[Page::Browser as usize].2, "浏览器扩展");
        assert_eq!(SECTIONS.len(), if cfg!(windows) { 9 } else { 7 });
        #[cfg(windows)]
        {
            assert_eq!(SECTIONS[Page::System as usize].2, "系统与通知");
            assert_eq!(SECTIONS[Page::Appearance as usize].2, "外观与声音");
            assert_eq!(SECTIONS[Page::Updates as usize].2, "软件更新");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(SECTIONS[Page::Appearance as usize].2, "外观");
            for (_, _, title, subtitle) in SECTIONS {
                for unavailable in ["Windows", "托盘", "通知", "提示音", "更新"] {
                    assert!(!title.contains(unavailable) && !subtitle.contains(unavailable));
                }
            }
        }
    }

    #[test]
    fn manual_browser_setup_does_not_advertise_a_store_or_claim_a_connection() {
        let instructions = extension_instructions(None);
        assert!(!instructions.contains("商店"));
        assert!(instructions.contains("extension"));
        for browser in [Browser::Chrome, Browser::Edge] {
            let state = BrowserState {
                browser,
                registration: Registration::Registered,
                contact: None,
            };
            assert!(state.summary().contains("当前用户已注册"));
            assert!(state.summary().contains("尚未检测到扩展"));
        }
        assert_eq!(
            removal_notice(Browser::Edge).contains("Chrome"),
            cfg!(windows)
        );
    }
}
