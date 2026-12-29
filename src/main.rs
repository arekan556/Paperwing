#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod bridge;
mod browser_install;
#[cfg(any(windows, test))]
mod clipboard;
mod ed2k;
mod engine;
mod file_rules;
#[cfg(test)]
mod integration_tests;
mod list;
#[cfg(any(target_os = "macos", all(unix, test)))]
mod macos_paths;
mod model;
mod preferences;
mod session;
mod site_rules;
mod sound;
mod storage;
#[cfg(any(windows, test))]
mod system;
#[cfg(windows)]
mod tray;
mod ui;
// The existing signed feed contains a Windows executable and its installer.
#[cfg(windows)]
mod update;
mod verify;

use anyhow::{Context as _, Result, ensure};
use gpui::{
    App, Application, AssetSource, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use gpui_component::{Root, Theme, ThemeMode};
use std::{
    borrow::Cow,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use storage::Store;
use ui::Desktop;

const TITLE: &str = "Paperwing";
fn display_version(value: &str) -> &str {
    if value.split('.').count() == 3 && value.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        value.strip_suffix(".0").unwrap_or(value)
    } else {
        value
    }
}
struct Artwork;
const ASSETS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/assets.rs"));
impl AssetSource for Artwork {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ASSETS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ASSETS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

fn lock_profile(directory: &Path) -> Result<File> {
    ensure!(directory.is_absolute(), "用户数据目录必须是绝对路径");
    fs::create_dir_all(directory).context("无法创建用户数据目录")?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("profile.lock"))
        .context("无法打开数据目录锁")?;
    lock.try_lock()
        .with_context(|| format!("此数据目录已在使用，请切换到已打开的 {TITLE} 窗口"))?;
    Ok(lock)
}

fn report(error: impl std::fmt::Display) {
    rfd::MessageDialog::new()
        .set_title(TITLE)
        .set_description(error.to_string())
        .set_level(rfd::MessageLevel::Error)
        .show();
}

fn launch() -> Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!(concat!("Paperwing ", env!("CARGO_PKG_VERSION")));
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--apply-staged-update"))
    {
        #[cfg(windows)]
        return update::install::apply();
        #[cfg(not(windows))]
        anyhow::bail!("当前平台请使用同平台发布包更新 Paperwing");
    }
    #[cfg(windows)]
    if update::install::in_progress() {
        // A Native Messaging disconnect leaves the browser's download alone.
        if let Some(arg) = std::env::args_os().nth(1)
            && !arg.to_string_lossy().starts_with("chrome-extension://")
        {
            anyhow::bail!("{TITLE} 正在安装更新，请在重新打开后再添加链接");
        }
        return Ok(());
    }
    // Keep the existing profile, download state and single-instance lock across the rename.
    let dir = std::env::var_os("PEREGRINE_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("PeregrineFalcon")))
        .context("找不到本地数据目录")?;
    if let Some(origin) = std::env::args_os()
        .nth(1)
        .and_then(|s| s.into_string().ok())
        && origin.starts_with("chrome-extension://")
    {
        // No GUI or raw diagnostic on a browser's framed stdio channel.
        if bridge::host(&dir, &origin).is_err() {
            std::process::exit(1);
        }
        return Ok(());
    }
    let _lock = match lock_profile(&dir) {
        Ok(file) => file,
        #[cfg(windows)]
        Err(error)
            if matches!(
                error.downcast_ref::<fs::TryLockError>(),
                Some(fs::TryLockError::WouldBlock)
            ) && std::env::args_os().len() == 1
                && tray::wake_existing(tray::profile_id(&dir)) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    let profile_id = tray::profile_id(&dir);
    #[cfg(windows)]
    if std::env::args_os().len() == 1
        && let Ok(Some(staged)) = update::install::interrupted()
        && rfd::MessageDialog::new()
            .set_title(TITLE)
            .set_description("检测到上次安装中断，已重新验证更新包。要继续安装并重启吗？")
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes
    {
        staged.launch()?;
        return Ok(());
    }
    let profile = dir.clone();
    let store = Store::open(&dir)?;
    let catalog = session::Catalog::from(&store);
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("paperwing-manager".into())
        .spawn(move || session::run(dir, store, input, output))?;
    let sender = commands.clone();
    let args = std::env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    Application::new()
        .with_assets(Artwork)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            let theme = Theme::global_mut(cx);
            #[cfg(windows)]
            {
                theme.font_family = "Microsoft YaHei UI".into();
            }
            theme.font_size = px(14.);
            theme.primary = gpui::rgb(ui::BLUE).into();
            theme.ring = gpui::rgb(ui::BLUE).into();
            theme.radius = px(7.);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let display = cx.primary_display().map(|d| d.bounds().size);
            let width = display.map_or(px(1080.), |s| {
                (s.width - px(60.)).clamp(px(860.), px(1080.))
            });
            let height =
                display.map_or(px(700.), |s| (s.height - px(96.)).clamp(px(560.), px(700.)));
            let bounds = Bounds::centered(None, size(width, height), cx);
            let window = cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some(TITLE.into()),
                        appears_transparent: cfg!(windows),
                        ..Default::default()
                    }),
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(860.), px(560.))),
                    #[cfg(target_os = "linux")]
                    window_decorations: Some(gpui::WindowDecorations::Client),
                    app_id: Some(
                        if cfg!(target_os = "linux") {
                            "paperwing"
                        } else {
                            "paperwing.desktop"
                        }
                        .into(),
                    ),
                    ..Default::default()
                },
                move |window, cx| {
                    #[cfg(windows)]
                    tray::install(window, profile_id, catalog.settings().hides_on_close());
                    let view = cx
                        .new(|cx| Desktop::new(catalog, sender, events, args, profile, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            match window {
                Ok(_) => cx.activate(true),
                Err(err) => {
                    report(err);
                    cx.quit();
                }
            }
        });
    let _ = commands.send(session::Request::Engine(engine::Command::Shutdown));
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("下载引擎异常退出"))??;
    Ok(())
}

fn main() {
    if let Err(error) = launch() {
        report(format!("{error:#}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_label_retains_nonzero_patch_and_full_prerelease() {
        assert_eq!(display_version("1.0.0"), "1.0");
        for value in ["1.0.1", "10.12.6", "1.0.0-beta.0", "1.0", "1.0.0.0"] {
            assert_eq!(display_version(value), value);
        }
    }
    #[test]
    fn one_writer_per_profile_and_release_on_close() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let handle = lock_profile(profile.path())?;
        assert!(lock_profile(profile.path()).is_err());
        drop(handle);
        lock_profile(profile.path())?;
        Ok(())
    }
    #[test]
    fn standalone_artwork_resolves() -> Result<()> {
        for name in [
            "icons/download.svg",
            "app.png",
            "paperwing.svg",
            "paper-inbox.svg",
            "paper-letter.svg",
            "paper-pocket.svg",
            "paper-down.svg",
            "paper-finished.svg",
            "paper-bin.svg",
            "paper-lid.svg",
            "paper-full.svg",
            "paper-search.svg",
            "sprig.svg",
            "vine.svg",
            "ice.svg",
            "refraction.svg",
            "flight-reflection.svg",
            "video.svg",
            "document.svg",
        ] {
            assert!(Artwork.load(name)?.is_some(), "{name}");
        }
        Ok(())
    }
}
