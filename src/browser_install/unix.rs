//! macOS and Linux use a separate current-user manifest for each browser.
use super::{
    install::{Host, HostFile},
    *,
};
use std::{io::ErrorKind, path::Component};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn current(browser: Browser) -> Result<Host> {
    // Application Support on macOS, XDG_CONFIG_HOME or ~/.config on Linux.
    host(
        Platform::current(),
        &dirs::config_dir().context("无法定位当前用户的配置目录")?,
        &std::env::current_exe()?,
        browser,
        edge_store_id(),
    )
}

fn host(
    platform: Platform,
    config: &Path,
    exe: &Path,
    browser: Browser,
    store_id: Option<&'static str>,
) -> Result<Host> {
    ensure!(
        config.is_absolute() && !config.components().any(|c| c == Component::ParentDir),
        "浏览器配置目录无效"
    );
    ensure!(exe.is_absolute() && exe.to_str().is_some(), "程序路径无效");
    let product = match (platform, browser) {
        (Platform::MacOs, Browser::Chrome) => "Google/Chrome",
        (Platform::MacOs, Browser::Edge) => "Microsoft Edge",
        (Platform::Linux, Browser::Chrome) => "google-chrome",
        (Platform::Linux, Browser::Edge) => "microsoft-edge",
        (Platform::Windows, _) => anyhow::bail!("Windows 浏览器桥接需要使用注册表"),
    };
    Ok(Host {
        platform,
        exe: exe.to_owned(),
        dir: config.join(product).join("NativeMessagingHosts"),
        store_id: store_id.filter(|_| browser == Browser::Edge),
    })
}

enum Directory {
    Missing,
    Present,
    Conflict,
}

/// Check every component before descending. In particular, don't use
/// create_dir_all through an existing link to a different browser profile.
fn directory(dir: &Path, create: bool) -> Result<Directory> {
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if !create {
                    return Ok(Directory::Missing);
                }
                match builder.create(path) {
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    result => result?,
                }
                fs::symlink_metadata(path)?
            }
            result => result?,
        };
        #[cfg(target_os = "macos")]
        let meta = crate::macos_paths::system_directory(path, meta)?;
        if !meta.is_dir() || meta.is_symlink() {
            return Ok(Directory::Conflict);
        }
    }
    Ok(Directory::Present)
}

impl Host {
    pub(super) fn inspect_file(&self) -> Result<Status> {
        match directory(&self.dir, false)? {
            Directory::Missing => return Ok(Status::Missing),
            Directory::Conflict => return Ok(Status::Conflict),
            Directory::Present => {}
        }
        Ok(match self.ownership()? {
            HostFile::Absent => Status::Missing,
            HostFile::Current => Status::Registered,
            HostFile::LocalOnly => Status::NeedsUpdate,
            HostFile::Foreign => Status::Conflict,
        })
    }

    pub(super) fn change_file(&self, install: bool) -> Result<()> {
        match directory(&self.dir, install)? {
            Directory::Missing => return Ok(()),
            Directory::Conflict => anyhow::bail!("浏览器配置路径包含链接或非目录文件"),
            Directory::Present => {}
        }
        // Lock the directory itself to serialize running copies without
        // creating a permanent lock file in a browser's configuration.
        #[cfg(unix)]
        let _guard = {
            let dir = fs::File::open(&self.dir)?;
            dir.try_lock().context("浏览器桥接正在更改，请稍后重试")?;
            dir
        };
        match (self.inspect_file()?, install) {
            (Status::Missing, true) => self.write_manifest(HostFile::Absent),
            (Status::NeedsUpdate, true) => self.write_manifest(HostFile::LocalOnly),
            (Status::Registered | Status::NeedsUpdate, false) => {
                fs::remove_file(self.path()).context("无法移除浏览器桥接清单")
            }
            (Status::Missing, false) | (Status::Registered, true) => Ok(()),
            _ => anyhow::bail!("已有其他安装或无效的桥接配置，请先从原安装位置移除"),
        }
    }
}

#[cfg(test)]
mod tests;
