//! Current-user Native Messaging registration. Merely reading settings must
//! never create keys, write files, or modify the browser's extension list.
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const EXTENSION_ID: &str = "ibmcjdmkoiibgppmlaojiffhajnemknk";

/// Only a reviewed ID embedded by the publisher can extend the trust list.
/// Registration files are outputs of this decision, never inputs to it.
pub(crate) fn edge_store_id() -> Option<&'static str> {
    parse_store_id(include_str!("../browser/edge-store-id.txt"))
}

fn parse_store_id(raw: &'static str) -> Option<&'static str> {
    let id = raw.trim();
    (id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))).then_some(id)
}

fn extension_ids(store: Option<&'static str>) -> impl Iterator<Item = &'static str> {
    std::iter::once(EXTENSION_ID).chain(store.filter(|&id| id != EXTENSION_ID))
}

fn origin_matches(origin: &str, store: Option<&'static str>) -> bool {
    origin
        .strip_prefix("chrome-extension://")
        .and_then(|host| host.strip_suffix('/'))
        .is_some_and(|caller| extension_ids(store).any(|id| caller == id))
}

pub(crate) fn trusted_extension_origin(origin: &str) -> bool {
    origin_matches(origin, edge_store_id())
}

const MANIFEST_LIMIT: u64 = 64 * 1024;
const EXTENSION_FILES: &[&str] = &[
    "background.js",
    "capture.js",
    "common.js",
    "popup.html",
    "popup.js",
    "popup.css",
    "icons/16.png",
    "icons/32.png",
    "icons/48.png",
    "icons/128.png",
];
const OBSERVER_FILES: &[&str] = &["observer.js", "overlay.js"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Chrome,
    Edge,
}

/// Only the browser's own user registration, not the extension's load state.
/// On Windows, Edge may also find Chromium or Chrome hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Missing,
    Registered,
    NeedsUpdate,
    Conflict,
    Unavailable,
}

fn read_manifest(file: &Path) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    fs::File::open(file)?
        .take(MANIFEST_LIMIT + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= MANIFEST_LIMIT, "清单文件过大");
    Ok(buf)
}

fn check_extension(dir: &Path) -> Result<()> {
    let bytes = read_manifest(&dir.join("manifest.json"))
        .context("未找到浏览器扩展，请完整解压安装包并保留 browser/extension 文件夹")?;
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).context("无法解析浏览器扩展清单")?;
    let key = json["key"].as_str().context("浏览器扩展缺少公钥")?;
    let digest = Sha256::digest(STANDARD.decode(key).context("浏览器扩展公钥无效")?);
    let id: String = digest[..16]
        .iter()
        .flat_map(|&v| [char::from(b'a' + (v >> 4)), char::from(b'a' + (v & 15))])
        .collect();
    ensure!(id == EXTENSION_ID, "扩展 ID 不匹配，请使用随附的浏览器扩展");
    let present = |name: &&str| {
        dir.join(name)
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() != 0)
    };
    let observer = json["optional_permissions"]
        .as_array()
        .is_some_and(|p| p.iter().any(|v| v == "webRequest"));
    let sites = json.get("optional_host_permissions");
    ensure!(
        json["manifest_version"] == 3
            && json["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == "nativeMessaging")
                    && !p.iter().any(|v| v == "webRequest"))
            && json.get("host_permissions").is_none()
            && json["background"]["service_worker"] == "background.js"
            && EXTENSION_FILES.iter().all(present),
        "浏览器扩展文件不完整或版本不兼容，请重新解压安装包"
    );
    if observer {
        ensure!(
            sites.and_then(|v| v.as_array()).is_some_and(|p| {
                p.len() == 2
                    && p.iter().any(|v| v == "http://*/*")
                    && p.iter().any(|v| v == "https://*/*")
            }) && OBSERVER_FILES.iter().all(present),
            "浏览器扩展的可选网站权限或媒体检测脚本不完整，请重新解压安装包"
        );
    } else {
        // The previous 1.0.0 package had neither script nor site permission.
        ensure!(
            sites.is_none() && OBSERVER_FILES.iter().all(|name| !dir.join(name).exists()),
            "浏览器扩展文件与清单不匹配，请重新解压安装包"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Windows,
    MacOs,
    Linux,
}

impl Platform {
    fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Windows
        }
    }
}

fn extension_dir_for(exe: &Path, platform: Platform) -> Result<PathBuf> {
    let bin = exe.parent().context("无法定位程序目录")?;
    let local = bin.join("browser").join("extension");
    // A damaged portable installation must not silently fall back to another
    // copy. Only search the system package layout when the local dir is absent.
    let dir = match (platform, bin.parent()) {
        (Platform::MacOs, Some(contents)) if bin.ends_with("MacOS") => {
            contents.join("Resources/browser/extension")
        }
        (Platform::Linux, Some(prefix)) if !local.try_exists()? => {
            prefix.join("share/paperwing/browser/extension")
        }
        _ => local,
    };
    check_extension(&dir)?;
    Ok(dir)
}

pub fn extension_dir() -> Result<PathBuf> {
    extension_dir_for(&std::env::current_exe()?, Platform::current())
}

#[cfg(windows)]
pub fn status(browser: Browser) -> Status {
    install::Host::current()
        .and_then(|host| host.inspect(&registry::User, browser))
        .unwrap_or(Status::Unavailable)
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn register(browser: Browser) -> Result<()> {
    if browser != Browser::Edge || edge_store_id().is_none() {
        extension_dir()?;
    }
    #[cfg(windows)]
    {
        install::Host::current()?.change(&registry::User, browser, true)
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    unix::current(browser)?.change_file(true)
}

#[cfg(windows)]
pub fn unregister(browser: Browser) -> Result<()> {
    // Removal still works after the extension directory has been deleted.
    install::Host::current()?.change(&registry::User, browser, false)
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
mod unix;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn status(browser: Browser) -> Status {
    unix::current(browser)
        .and_then(|host| host.inspect_file())
        .unwrap_or(Status::Unavailable)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn unregister(browser: Browser) -> Result<()> {
    unix::current(browser)?.change_file(false)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn status(_: Browser) -> Status {
    Status::Unavailable
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn register(_: Browser) -> Result<()> {
    anyhow::bail!("当前系统不支持浏览器桥接")
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn unregister(_: Browser) -> Result<()> {
    anyhow::bail!("当前系统不支持浏览器桥接")
}

#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
mod install {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::io::{ErrorKind, Write};

    // Keep the published native host ID and per-user manifest directory stable.
    pub(super) const HOST_NAME: &str = "app.peregrine_falcon.bridge";

    #[cfg(any(windows, test))]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Entry {
        Absent,
        Owned,
        Foreign,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum HostFile {
        Absent,
        Current,
        LocalOnly,
        Foreign,
    }

    #[cfg(any(windows, test))]
    impl HostFile {
        fn ours(self) -> bool {
            matches!(self, Self::Current | Self::LocalOnly)
        }
    }

    #[cfg(any(windows, test))]
    pub(super) trait Registry {
        fn read(&self, browser: Browser, path: &Path) -> Result<Entry>;
        /// Recheck the value on the actual handle before writing/removing it.
        fn change(&self, browser: Browser, path: &Path, install: bool) -> Result<()>;
    }

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Manifest {
        name: String,
        description: String,
        path: PathBuf,
        #[serde(rename = "type")]
        kind: String,
        allowed_origins: Vec<String>,
    }

    pub(super) fn matches_path(actual: &Path, expected: &Path) -> bool {
        actual
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str())
    }

    pub(super) struct Host {
        pub(super) platform: Platform,
        pub(super) exe: PathBuf,
        pub(super) dir: PathBuf,
        pub(super) store_id: Option<&'static str>,
    }

    impl Host {
        #[cfg(windows)]
        pub(super) fn current() -> Result<Self> {
            let dir = dirs::data_local_dir()
                .context("无法定位本机用户目录")?
                .join("PeregrineFalcon")
                .join("NativeMessaging");
            Ok(Self {
                platform: Platform::Windows,
                exe: std::env::current_exe()?,
                dir,
                store_id: edge_store_id(),
            })
        }

        pub(super) fn path(&self) -> PathBuf {
            self.dir.join(format!("{HOST_NAME}.json"))
        }

        fn manifest(&self) -> Manifest {
            Manifest {
                name: HOST_NAME.into(),
                description: "Paperwing desktop link bridge".into(),
                path: self.exe.clone(),
                kind: "stdio".into(),
                allowed_origins: extension_ids(self.store_id)
                    .map(|id| format!("chrome-extension://{id}/"))
                    .collect(),
            }
        }

        pub(super) fn ownership(&self) -> Result<HostFile> {
            let path = self.path();
            let meta = match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(HostFile::Absent),
                Err(e) => return Err(e.into()),
                Ok(m) => m,
            };
            if !meta.is_file() || meta.len() > MANIFEST_LIMIT {
                return Ok(HostFile::Foreign);
            }
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                return Ok(HostFile::Foreign);
            }
            let Ok(existing) = serde_json::from_slice::<Manifest>(&read_manifest(&path)?) else {
                return Ok(HostFile::Foreign);
            };
            let expected = self.manifest();
            // Existing Windows registrations may vary in case or description.
            // On Unix paths can be case-sensitive, including on macOS volumes.
            let same_install = if self.platform == Platform::Windows {
                matches_path(&existing.path, &expected.path)
            } else {
                existing.path.as_os_str() == expected.path.as_os_str()
                    && existing.description == expected.description
            };
            if existing.name != expected.name || !same_install || existing.kind != expected.kind {
                return Ok(HostFile::Foreign);
            }
            Ok(if existing.allowed_origins == expected.allowed_origins {
                HostFile::Current
            } else if expected.allowed_origins.len() == 2
                && existing.allowed_origins == expected.allowed_origins[..1]
            {
                HostFile::LocalOnly
            } else {
                HostFile::Foreign
            })
        }

        #[cfg(any(windows, test))]
        pub(super) fn inspect(&self, registry: &impl Registry, browser: Browser) -> Result<Status> {
            Ok(
                match (registry.read(browser, &self.path())?, self.ownership()?) {
                    (Entry::Foreign, _) | (_, HostFile::Foreign) => Status::Conflict,
                    (Entry::Owned, HostFile::LocalOnly) if browser == Browser::Edge => {
                        Status::NeedsUpdate
                    }
                    (Entry::Owned, HostFile::Current | HostFile::LocalOnly) => Status::Registered,
                    _ => Status::Missing,
                },
            )
        }

        #[cfg(any(windows, test))]
        fn remove_unused(&self, registry: &impl Registry) -> Result<()> {
            let path = self.path();
            for browser in [Browser::Chrome, Browser::Edge] {
                if registry.read(browser, &path)? == Entry::Owned {
                    return Ok(());
                }
            }
            if self.ownership()?.ours() {
                fs::remove_file(path)?;
            }
            Ok(())
        }

        pub(super) fn write_manifest(&self, previous: HostFile) -> Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
            serde_json::to_writer_pretty(&mut tmp, &self.manifest())?;
            tmp.flush()?;
            tmp.as_file().sync_all()?;
            match previous {
                HostFile::Absent => {
                    tmp.persist_noclobber(self.path())
                        .context("无法安全地创建浏览器桥接清单")?;
                }
                HostFile::LocalOnly => {
                    ensure!(
                        self.ownership()? == HostFile::LocalOnly,
                        "原桥接清单已更改，请刷新后重试"
                    );
                    tmp.persist(self.path()).context("无法更新浏览器桥接清单")?;
                }
                _ => anyhow::bail!("拒绝替换其他桥接清单"),
            }
            Ok(())
        }

        #[cfg(any(windows, test))]
        pub(super) fn change(
            &self,
            registry: &impl Registry,
            browser: Browser,
            install: bool,
        ) -> Result<()> {
            let path = self.path();
            // Serialize both browsers' edits across multiple running copies.
            fs::create_dir_all(&self.dir)?;
            let lock = fs::File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.dir.join("registration.lock"))?;
            lock.try_lock().context("浏览器桥接正在更改，请稍后重试")?;
            let key = registry.read(browser, &path)?;
            let file = self.ownership()?;
            ensure!(
                key != Entry::Foreign && file != HostFile::Foreign,
                "已有其他安装或无效的桥接配置，请先从原安装位置移除"
            );
            if install {
                if file == HostFile::Absent {
                    self.write_manifest(file)?;
                }
                if key == Entry::Absent
                    && let Err(err) = registry.change(browser, &path, true)
                {
                    if file == HostFile::Absent {
                        self.remove_unused(registry)
                            .context("注册失败，无法确认清单是否仍被引用")?;
                    }
                    return Err(err.context("无法写入当前用户的浏览器桥接注册"));
                }
                // Only an explicit Edge registration upgrades an existing
                // local-only host. A failed key write leaves its permissions intact.
                if browser == Browser::Edge
                    && file == HostFile::LocalOnly
                    && let Err(err) = self.write_manifest(file)
                {
                    if key == Entry::Absent {
                        registry
                            .change(browser, &path, false)
                            .context("更新清单失败，无法撤销新增的桥接注册")?;
                    }
                    return Err(err);
                }
            } else {
                if key == Entry::Owned {
                    registry.change(browser, &path, false)?;
                }
                if let Err(err) = self.remove_unused(registry) {
                    if key == Entry::Owned && self.ownership()?.ours() {
                        registry
                            .change(browser, &path, true)
                            .context("清理失败，无法恢复原桥接注册")?;
                    }
                    return Err(err.context("无法清理浏览器桥接清单"));
                }
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
mod registry {
    use super::{
        install::{Entry, HOST_NAME, Registry, matches_path},
        *,
    };
    use std::{
        ffi::{OsStr, OsString},
        os::windows::ffi::{OsStrExt, OsStringExt},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::*,
    };

    /// HKCU\Software is shared between 32- and 64-bit processes. Do not edit
    /// HKLM, Chromium's keys or any of the browsers' profile files.
    pub(super) struct User;
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn check(code: u32) -> Result<()> {
        if code != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    pub(super) fn name(browser: Browser) -> Vec<u16> {
        let product = match browser {
            Browser::Chrome => r"Google\Chrome",
            Browser::Edge => r"Microsoft\Edge",
        };
        wide(OsStr::new(&format!(
            r"Software\{product}\NativeMessagingHosts\{HOST_NAME}"
        )))
    }

    impl Key {
        fn open(name: &[u16], write: bool) -> Result<Option<Self>> {
            let mut raw = null_mut();
            let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
            let code =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, access, &mut raw) };
            if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
                return Ok(None);
            }
            check(code)?;
            Ok(Some(Self(raw)))
        }

        fn create(name: &[u16]) -> Result<(Self, bool)> {
            let mut raw = null_mut();
            let mut disposition = 0;
            check(unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    name.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    null(),
                    &mut raw,
                    &mut disposition,
                )
            })?;
            Ok((Self(raw), disposition == REG_CREATED_NEW_KEY))
        }

        fn read(&self, path: &Path) -> Result<Entry> {
            // A longer REG_SZ cannot equal this installation's manifest path.
            let mut buf = vec![0u16; path.as_os_str().encode_wide().count() + 1];
            let mut size = std::mem::size_of_val(buf.as_slice()) as u32;
            let mut kind = 0;
            let code = unsafe {
                RegQueryValueExW(
                    self.0,
                    null(),
                    null(),
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            match code {
                ERROR_FILE_NOT_FOUND => return Ok(Entry::Absent),
                ERROR_MORE_DATA => return Ok(Entry::Foreign),
                _ => check(code)?,
            }
            if kind != REG_SZ || !size.is_multiple_of(2) {
                return Ok(Entry::Foreign);
            }
            buf.truncate(size as usize / 2);
            let Some(units) = buf.strip_suffix(&[0]) else {
                return Ok(Entry::Foreign);
            };
            let value = OsString::from_wide(units);
            Ok(if matches_path(Path::new(&value), path) {
                Entry::Owned
            } else {
                Entry::Foreign
            })
        }

        // Deleting the default value unregisters the host. Only tidy up a
        // completely empty leaf, preserving other values and children.
        fn prune_if_empty(&self, name: &[u16]) {
            let (mut children, mut values) = (0, 0);
            unsafe {
                let result = RegQueryInfoKeyW(
                    self.0,
                    null_mut(),
                    null_mut(),
                    null(),
                    &mut children,
                    null_mut(),
                    null_mut(),
                    &mut values,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                if result == ERROR_SUCCESS && children == 0 && values == 0 {
                    RegDeleteKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, 0);
                }
            }
        }
    }

    impl Registry for User {
        fn read(&self, browser: Browser, path: &Path) -> Result<Entry> {
            match Key::open(&name(browser), false)? {
                Some(key) => key.read(path),
                None => Ok(Entry::Absent),
            }
        }

        fn change(&self, browser: Browser, path: &Path, install: bool) -> Result<()> {
            let name = name(browser);
            let (key, created) = match Key::open(&name, true)? {
                Some(key) => (key, false),
                None if install => Key::create(&name)?,
                None => return Ok(()),
            };
            match (key.read(path)?, install) {
                (Entry::Foreign, _) => anyhow::bail!("桥接注册已被其他安装更改"),
                (Entry::Absent, true) => {
                    let data = wide(path.as_os_str());
                    let size = std::mem::size_of_val(data.as_slice()) as u32;
                    let result = check(unsafe {
                        RegSetValueExW(key.0, null(), 0, REG_SZ, data.as_ptr().cast(), size)
                    });
                    if result.is_err() && created {
                        key.prune_if_empty(&name);
                    }
                    result
                }
                (Entry::Owned, false) => {
                    check(unsafe { RegDeleteValueW(key.0, null()) })?;
                    key.prune_if_empty(&name);
                    Ok(())
                }
                _ => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        install::{Entry, Host, Registry},
        *,
    };
    use Browser::{Chrome, Edge};
    use std::cell::Cell;

    // Never access a real browser key, even in Windows CI.
    struct Fake {
        entries: [Cell<Entry>; 2],
        deny_write: Cell<bool>,
        deny_read: Cell<Option<Browser>>,
    }

    impl Registry for Fake {
        fn read(&self, browser: Browser, _: &Path) -> Result<Entry> {
            ensure!(self.deny_read.get() != Some(browser), "read denied");
            Ok(self.entries[browser as usize].get())
        }

        fn change(&self, browser: Browser, _: &Path, install: bool) -> Result<()> {
            ensure!(!self.deny_write.get(), "write denied");
            let value = &self.entries[browser as usize];
            assert_ne!(value.get(), Entry::Foreign);
            value.set(if install { Entry::Owned } else { Entry::Absent });
            Ok(())
        }
    }

    fn setup() -> (tempfile::TempDir, Host, Fake) {
        let root = tempfile::tempdir().unwrap();
        let host = Host {
            platform: Platform::Windows,
            exe: root.path().join("测试 文件夹").join("Paperwing.exe"),
            dir: root.path().join("NativeMessaging"),
            store_id: None,
        };
        let registry = Fake {
            entries: [Cell::new(Entry::Absent), Cell::new(Entry::Absent)],
            deny_write: Cell::new(false),
            deny_read: Cell::new(None),
        };
        (root, host, registry)
    }

    const STORE: &str = "ponmlkjihgfedcbaponmlkjihgfedcba";
    const LOCAL_ORIGIN: &str = "chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/";
    const STORE_ORIGIN: &str = "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba/";

    #[test]
    fn optional_store_id_is_exact_and_never_supersedes_the_bundled_id() {
        let store = parse_store_id("  ponmlkjihgfedcbaponmlkjihgfedcba\r\n");
        assert_eq!(store, Some(STORE));
        assert!(origin_matches(LOCAL_ORIGIN, store));
        assert!(origin_matches(STORE_ORIGIN, store));
        for invalid in [
            "",
            " \r\n ",
            "ponmlkjihgfedcbaponmlkjihgfedcb",
            "ponmlkjihgfedcbaponmlkjihgfedcbaa",
            "ponmlkjihgfedcbaponmlkjihgfedcbq",
            "Ponmlkjihgfedcbaponmlkjihgfedcba",
            "ponmlkjihgfedcba ponmlkjihgfedcba",
            "ponmlkjihgfedcbaponmlkjihgfedcba\nibmcjdmkoiibgppmlaojiffhajnemknk",
            STORE_ORIGIN,
        ] {
            let absent = parse_store_id(invalid);
            assert_eq!(absent, None, "{invalid:?}");
            assert!(origin_matches(LOCAL_ORIGIN, absent));
            assert!(!origin_matches(STORE_ORIGIN, absent));
        }
        for foreign in [
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba//",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba/popup.html",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba/?id=1",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba.evil/",
            "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba@other/",
            "https://ponmlkjihgfedcbaponmlkjihgfedcba/",
            "chrome-extension://*/",
        ] {
            assert!(!origin_matches(foreign, store), "{foreign}");
        }
    }

    #[test]
    fn matching_store_id_writes_a_single_origin() -> Result<()> {
        let (_root, mut host, reg) = setup();
        host.store_id = parse_store_id(EXTENSION_ID);
        assert_eq!(host.store_id, Some(EXTENSION_ID));
        host.change(&reg, Edge, true)?;
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(host.path())?)?;
        assert_eq!(
            manifest["allowed_origins"],
            serde_json::json!([LOCAL_ORIGIN])
        );
        assert_eq!(host.inspect(&reg, Edge)?, Status::Registered);
        Ok(())
    }

    #[test]
    fn existing_local_registration_upgrades_only_on_request() -> Result<()> {
        let (_root, mut host, reg) = setup();
        host.change(&reg, Chrome, true)?;
        host.change(&reg, Edge, true)?;
        let local = fs::read(host.path())?;
        host.store_id = Some(STORE);
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Registered);
        assert_eq!(host.inspect(&reg, Edge)?, Status::NeedsUpdate);
        host.change(&reg, Chrome, true)?;
        assert_eq!(fs::read(host.path())?, local);
        reg.deny_write.set(true); // Both keys already point at this manifest.
        host.change(&reg, Edge, true)?;
        let upgraded = fs::read(host.path())?;
        let json: serde_json::Value = serde_json::from_slice(&upgraded)?;
        assert_eq!(
            json["allowed_origins"],
            serde_json::json!([LOCAL_ORIGIN, STORE_ORIGIN])
        );
        assert_eq!(host.inspect(&reg, Edge)?, Status::Registered);
        host.change(&reg, Edge, true)?;
        reg.deny_write.set(false);
        host.change(&reg, Edge, false)?;
        assert_eq!(fs::read(host.path())?, upgraded);
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Registered);
        host.change(&reg, Chrome, false)?;
        assert!(!host.path().exists());
        Ok(())
    }

    #[test]
    fn local_only_edge_registration_can_be_removed_without_upgrading() -> Result<()> {
        let (_root, mut host, reg) = setup();
        host.change(&reg, Edge, true)?;
        host.store_id = Some(STORE);
        assert_eq!(host.inspect(&reg, Edge)?, Status::NeedsUpdate);
        host.change(&reg, Edge, false)?;
        assert!(!host.path().exists());
        assert_eq!(host.inspect(&reg, Edge)?, Status::Missing);
        host.change(&reg, Edge, true)?;
        let json: serde_json::Value = serde_json::from_slice(&fs::read(host.path())?)?;
        assert_eq!(
            json["allowed_origins"],
            serde_json::json!([LOCAL_ORIGIN, STORE_ORIGIN])
        );
        Ok(())
    }

    #[test]
    fn concurrent_manifest_change_preserves_other_owner_and_rolls_back_new_key() -> Result<()> {
        struct ConcurrentRegistration(Fake);
        impl Registry for ConcurrentRegistration {
            fn read(&self, browser: Browser, path: &Path) -> Result<Entry> {
                self.0.read(browser, path)
            }
            fn change(&self, browser: Browser, path: &Path, install: bool) -> Result<()> {
                self.0.change(browser, path, install)?;
                if install {
                    fs::write(path, b"other registration")?;
                }
                Ok(())
            }
        }
        let (_root, mut host, reg) = setup();
        host.change(&reg, Chrome, true)?;
        host.store_id = Some(STORE);
        let reg = ConcurrentRegistration(reg);
        assert!(host.change(&reg, Edge, true).is_err());
        let path = host.path();
        assert_eq!(fs::read(&path)?, b"other registration");
        assert_eq!(reg.read(Edge, &path)?, Entry::Absent);
        assert_eq!(reg.read(Chrome, &path)?, Entry::Owned);
        Ok(())
    }

    #[test]
    fn failed_registration_and_legacy_uninstall_do_not_expand_permissions() -> Result<()> {
        let (_root, mut host, reg) = setup();
        host.change(&reg, Chrome, true)?;
        let old = fs::read(host.path())?;
        host.store_id = Some(STORE);
        reg.deny_write.set(true);
        assert!(host.change(&reg, Edge, true).is_err());
        assert_eq!(fs::read(host.path())?, old);
        reg.deny_write.set(false);
        host.change(&reg, Chrome, false)?;
        assert!(!host.path().exists());
        Ok(())
    }

    #[test]
    fn migration_rejects_foreign_paths_and_noncanonical_origin_lists() -> Result<()> {
        let (_root, mut host, reg) = setup();
        host.change(&reg, Edge, true)?;
        let original: serde_json::Value = serde_json::from_slice(&fs::read(host.path())?)?;
        host.store_id = Some(STORE);
        for origins in [
            vec![],
            vec![STORE_ORIGIN],
            vec![LOCAL_ORIGIN, LOCAL_ORIGIN],
            vec![LOCAL_ORIGIN, STORE_ORIGIN, "chrome-extension://unknown/"],
            vec![
                LOCAL_ORIGIN,
                "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
            ],
            vec![LOCAL_ORIGIN],
        ] {
            let mut altered = original.clone();
            if origins == [LOCAL_ORIGIN] {
                altered["path"] = "D:\\Other\\Paperwing.exe".into();
            }
            altered["allowed_origins"] = serde_json::json!(origins);
            let before = serde_json::to_vec(&altered)?;
            fs::write(host.path(), &before)?;
            assert_eq!(host.inspect(&reg, Edge)?, Status::Conflict);
            assert!(host.change(&reg, Edge, true).is_err());
            assert!(host.change(&reg, Edge, false).is_err());
            assert_eq!(fs::read(host.path())?, before);
            assert_eq!(reg.entries[Edge as usize].get(), Entry::Owned);
        }
        Ok(())
    }

    #[test]
    fn share_native_manifest_and_remove_only_after_last_browser() -> Result<()> {
        let (_root, host, reg) = setup();
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Missing);
        assert!(!host.dir.exists());
        host.change(&reg, Chrome, true)?;
        host.change(&reg, Chrome, true)?;
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Registered);
        assert_eq!(host.inspect(&reg, Edge)?, Status::Missing);
        let first = fs::read(host.path())?;
        let json: serde_json::Value = serde_json::from_slice(&first)?;
        assert_eq!(json["name"], "app.peregrine_falcon.bridge");
        assert_eq!(json["description"], "Paperwing desktop link bridge");
        assert_eq!(json["path"], host.exe.to_str().unwrap());
        assert_eq!(json["type"], "stdio");
        assert_eq!(
            json["allowed_origins"],
            serde_json::json!(["chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/"])
        );
        host.change(&reg, Edge, true)?;
        host.change(&reg, Chrome, false)?;
        assert_eq!(host.inspect(&reg, Edge)?, Status::Registered);
        assert_eq!(fs::read(host.path())?, first);
        host.change(&reg, Edge, false)?;
        host.change(&reg, Edge, false)?;
        assert!(!host.path().exists());
        Ok(())
    }

    #[test]
    fn preserve_other_installations_and_unexpected_permissions() -> Result<()> {
        let (_root, host, reg) = setup();
        reg.entries[0].set(Entry::Foreign);
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Conflict);
        assert!(host.change(&reg, Chrome, true).is_err());
        assert!(host.change(&reg, Chrome, false).is_err());
        assert!(!host.path().exists());
        host.change(&reg, Edge, true)?;
        let valid = fs::read(host.path())?;
        let mut altered: serde_json::Value = serde_json::from_slice(&valid)?;
        altered["allowed_origins"]
            .as_array_mut()
            .unwrap()
            .push("chrome-extension://other/".into());
        let mut other: serde_json::Value = serde_json::from_slice(&valid)?;
        other["path"] = "D:\\Elsewhere\\Paperwing.exe".into();
        for bytes in [
            serde_json::to_vec(&altered)?,
            serde_json::to_vec(&other)?,
            b"{".to_vec(),
        ] {
            fs::write(host.path(), &bytes)?;
            assert_eq!(host.inspect(&reg, Edge)?, Status::Conflict);
            assert!(host.change(&reg, Edge, true).is_err());
            assert!(host.change(&reg, Edge, false).is_err());
            assert_eq!(fs::read(host.path())?, bytes);
            assert_eq!(reg.entries[1].get(), Entry::Owned);
        }
        Ok(())
    }

    #[test]
    fn write_failure_rolls_back_only_new_unreferenced_files() -> Result<()> {
        let (_root, host, reg) = setup();
        reg.deny_write.set(true);
        assert!(host.change(&reg, Chrome, true).is_err());
        assert!(!host.path().exists());
        reg.deny_write.set(false);
        host.change(&reg, Edge, true)?;
        fs::remove_file(host.path())?;
        assert_eq!(host.inspect(&reg, Edge)?, Status::Missing);
        reg.deny_write.set(true);
        assert!(host.change(&reg, Chrome, true).is_err());
        assert_eq!(host.inspect(&reg, Edge)?, Status::Registered);
        assert!(host.change(&reg, Edge, false).is_err());
        assert_eq!(host.inspect(&reg, Edge)?, Status::Registered);
        Ok(())
    }

    #[test]
    fn unreadable_other_browser_restores_registration_on_cleanup_failure() -> Result<()> {
        let (_root, host, reg) = setup();
        host.change(&reg, Chrome, true)?;
        reg.deny_read.set(Some(Edge));
        assert!(host.change(&reg, Chrome, false).is_err());
        assert_eq!(host.inspect(&reg, Chrome)?, Status::Registered);
        Ok(())
    }

    #[test]
    fn validate_packaged_extension_and_reject_missing_files_or_another_id() -> Result<()> {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("browser/extension");
        check_extension(&bundled)?;
        let temp = tempfile::tempdir()?;
        assert!(check_extension(temp.path()).is_err());
        let mut json: serde_json::Value =
            serde_json::from_slice(&read_manifest(&bundled.join("manifest.json"))?)?;
        let dest = temp.path().join("manifest.json");
        fs::write(&dest, serde_json::to_vec(&json)?)?;
        assert!(check_extension(temp.path()).is_err());
        json["key"] = "YWJj".into();
        fs::write(dest, serde_json::to_vec(&json)?)?;
        assert!(
            check_extension(temp.path())
                .unwrap_err()
                .to_string()
                .contains("ID")
        );
        Ok(())
    }

    #[test]
    fn observer_scripts_and_optional_site_permissions_must_match_the_manifest() -> Result<()> {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("browser/extension");
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::create_dir(dir.join("icons"))?;
        for name in EXTENSION_FILES {
            fs::copy(bundled.join(name), dir.join(name))?;
        }
        let manifest = dir.join("manifest.json");
        fs::copy(bundled.join("manifest.json"), &manifest)?;
        let json: serde_json::Value = serde_json::from_slice(&read_manifest(&manifest)?)?;
        assert_eq!(json["name"], "Paperwing");
        assert_eq!(json["version"], "1.0.0");
        assert!(check_extension(dir).is_err());
        for name in OBSERVER_FILES {
            fs::copy(bundled.join(name), dir.join(name))?;
            assert!(check_extension(dir).is_err());
            fs::remove_file(dir.join(name))?;
        }
        for name in OBSERVER_FILES {
            fs::copy(bundled.join(name), dir.join(name))?;
        }
        check_extension(dir)?;
        for (field, bad) in [
            (
                "permissions",
                serde_json::json!(["nativeMessaging", "webRequest"]),
            ),
            ("host_permissions", serde_json::json!(["https://*/*"])),
            (
                "optional_host_permissions",
                serde_json::json!(["<all_urls>"]),
            ),
            (
                "optional_host_permissions",
                serde_json::json!(["https://*/*"]),
            ),
        ] {
            let mut altered = json.clone();
            altered[field] = bad;
            fs::write(&manifest, serde_json::to_vec(&altered)?)?;
            assert!(check_extension(dir).is_err());
        }
        let mut legacy = json;
        legacy["optional_permissions"] = serde_json::json!(["downloads"]);
        legacy
            .as_object_mut()
            .unwrap()
            .remove("optional_host_permissions");
        fs::write(&manifest, serde_json::to_vec(&legacy)?)?;
        assert!(check_extension(dir).is_err());
        for name in OBSERVER_FILES {
            fs::remove_file(dir.join(name))?;
        }
        check_extension(dir)?;
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn registry_paths_match_the_user_registration_script() {
        for (browser, product) in [(Chrome, r"Google\Chrome"), (Edge, r"Microsoft\Edge")] {
            let expected =
                format!(r"Software\{product}\NativeMessagingHosts\app.peregrine_falcon.bridge");
            assert_eq!(
                registry::name(browser),
                expected.encode_utf16().chain([0]).collect::<Vec<_>>()
            );
        }
    }
}
