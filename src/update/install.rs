//! Same-user updates for the portable Windows package. The helper runs the old
//! executable, with no paths or commands from the manifest or command line.
//! An interrupted transaction may be retried from a signed image only. Backups
//! on disk are never used as input by a subsequent invocation.
mod health;
mod swap;
#[cfg(test)]
mod tests;
pub use health::confirm;

use super::{PUBLIC_KEY, image, manifest};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PREFIX: &str = ".pf-update-";
const HELPER: &str = "pf-commit.exe";
const MANIFEST: &str = "manifest.json";
const IMAGE: &str = "target.pfi";
const PENDING: &str = "pending";
const PARENT: &str = "parent.lock";
const PREVIOUS: &str = "resuming";
const HANDOFF: &str = "PEREGRINE_UPDATE_HANDOFF";
const PROBE: &str = "PEREGRINE_UPDATE_PROBE";

// The OS releases this lock on process exit, after the engine's shutdown.
// No PID reuse, process enumeration, or termination of the old app.
static EXIT_LOCK: Mutex<Option<File>> = Mutex::new(None);

#[derive(Debug)]
pub struct Staged {
    dir: PathBuf,
    pins: Vec<File>,
    handed_off: bool,
}

fn token(path: &Path) -> Option<&str> {
    let value = path.file_name()?.to_str()?.strip_prefix(PREFIX)?;
    let id = Uuid::parse_str(value).ok()?;
    (id.get_version_num() == 4 && id.simple().to_string() == value).then_some(value)
}

fn root_of_app(exe: &Path) -> Result<&Path> {
    #[cfg(windows)]
    let valid = crate::system::same_executable(exe, &exe.with_file_name(image::APP));
    #[cfg(not(windows))]
    let valid = exe.file_name().is_some_and(|name| name == image::APP);
    ensure!(
        exe.is_absolute() && valid,
        "请在完整解压的 Paperwing 便携版目录内安装更新"
    );
    exe.parent().context("找不到程序目录")
}

fn installed(root: &Path) -> Result<()> {
    let files = image::list(root)?;
    ensure!(
        [image::APP, "PORTABLE.md"]
            .iter()
            .all(|name| files.iter().any(|n| n == name)),
        "找不到便携版标识文件，请将完整安装包解压到单独目录"
    );
    Ok(())
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    image::check_parents(path)?;
    let file = image::open_file(path)?;
    let size = file.metadata()?.len();
    ensure!(size <= limit as u64, "更新文件过大");
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == size, "读取过程中更新文件发生变化");
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

fn newer(release: &manifest::Manifest) -> Result<()> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    ensure!(
        release.version.cmp_precedence(&current).is_gt(),
        "更新版本必须高于当前版本"
    );
    Ok(())
}

fn verify_target(release: &manifest::Manifest, target: &[u8]) -> Result<()> {
    ensure!(
        release.image_size == target.len() && manifest::hash(target) == release.image_sha256,
        "更新镜像与签名清单不一致"
    );
    image::unpack(target)?;
    Ok(())
}

fn verified(dir: &Path) -> Result<(manifest::Manifest, Vec<u8>)> {
    let release = manifest::verify(
        &read(&dir.join(MANIFEST), manifest::MAX_MANIFEST)?,
        PUBLIC_KEY,
    )?;
    newer(&release)?;
    let target = read(&dir.join(IMAGE), release.image_size)?;
    verify_target(&release, &target)?;
    Ok((release, target))
}

fn prepare(root: &Path, signed: &[u8], target: &[u8], hash: &str) -> Result<Staged> {
    installed(root)?;
    let dir = root.join(format!("{PREFIX}{}", Uuid::new_v4().simple()));
    fs::create_dir(&dir).context("无法暂存更新，请检查便携版目录的写入权限")?;
    let mut staged = Staged {
        dir,
        pins: vec![],
        handed_off: false,
    };
    // Stage on the background worker. Deny changes/deletion until spawn so
    // the GUI's final confirmation does not have to re-read the whole bundle.
    let app = root.join(image::APP);
    staged.pins.push(pin(&app)?);
    let executable = read(&app, image::MAX_IMAGE)?;
    for (name, data) in [
        (MANIFEST, signed),
        (IMAGE, target),
        (HELPER, executable.as_slice()),
    ] {
        let path = staged.dir.join(name);
        write_new(&path, data)?;
        staged.pins.push(pin(&path)?);
    }
    ensure!(
        read(&staged.dir.join(MANIFEST), signed.len())? == signed
            && swap::digest(&staged.dir.join(IMAGE))? == hash
            && swap::digest(&staged.dir.join(HELPER))? == manifest::hash(&executable),
        "写入更新缓存后校验失败"
    );
    Ok(staged)
}

pub fn stage(signed: &[u8], target: &[u8]) -> Result<Staged> {
    ensure!(
        cfg!(all(windows, target_arch = "x86_64")),
        "只支持 Windows x64 便携版更新"
    );
    let release = manifest::verify(signed, PUBLIC_KEY)?;
    newer(&release)?;
    verify_target(&release, target)?;
    prepare(
        root_of_app(&env::current_exe()?)?,
        signed,
        target,
        &release.image_sha256,
    )
}

// Remove only files we create in a dedicated transaction directory, never a
// recursive delete, even when an interrupted update contains extra files.
fn discard(dir: &Path, remove_helper: bool) {
    if token(dir).is_none() || image::check_parents(&dir.join(HELPER)).is_err() {
        return;
    }
    for name in [
        MANIFEST,
        IMAGE,
        PENDING,
        PREVIOUS,
        health::READY,
        health::WRITING,
        PARENT,
    ] {
        let _ = fs::remove_file(dir.join(name));
    }
    if remove_helper {
        let _ = fs::remove_file(dir.join(HELPER));
        let _ = fs::remove_dir(dir);
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        self.pins.clear();
        if !self.handed_off {
            discard(&self.dir, true);
        }
    }
}

impl Staged {
    /// Success transfers ownership to the helper. The caller must then close
    /// the window and join all workers normally.
    pub fn launch(mut self) -> Result<()> {
        let exe = env::current_exe()?;
        let root = root_of_app(&exe)?;
        ensure!(
            self.dir.parent() == Some(root),
            "更新暂存目录不属于当前程序"
        );
        let id = token(&self.dir).context("更新暂存目录名称无效")?;
        let mut exit = EXIT_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("无法锁定更新进程"))?;
        ensure!(exit.is_none(), "已有更新正在安装");
        let signed = read(&self.dir.join(MANIFEST), manifest::MAX_MANIFEST)?;
        newer(&manifest::verify(&signed, PUBLIC_KEY)?)?;
        let helper = self.dir.join(HELPER);
        let lock = File::create_new(self.dir.join(PARENT))?;
        lock.try_lock()?;
        Command::new(helper)
            .current_dir(&self.dir)
            .arg("--apply-staged-update")
            .env_remove(PROBE)
            .env(HANDOFF, id)
            .spawn()
            .context("无法启动更新助手，原程序仍可使用")?;
        *exit = Some(lock);
        self.handed_off = true;
        Ok(())
    }
}

// Keep the executable from being changed between its last check and spawn.
fn pin(path: &Path) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    Ok(options.open(path)?)
}

fn wait_for_parent(dir: &Path) -> Result<File> {
    let file = image::open_file(&dir.join(PARENT))?;
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < end => {
                thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(e).context("原程序尚未退出，已取消替换"),
        }
    }
}

#[cfg(windows)]
fn event_name(root: &Path) -> Result<Vec<u16>> {
    let path = root.canonicalize()?.to_string_lossy().to_lowercase();
    let key = manifest::hash(path.as_bytes());
    Ok(format!("Local\\PeregrineFalcon-Update-{key}\0")
        .encode_utf16()
        .collect())
}

#[cfg(windows)]
fn busy(root: &Path) -> bool {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    let Ok(name) = event_name(root) else {
        return false;
    };
    // SAFETY: name is a live NUL-terminated UTF-16 string. Only wrap valid handles.
    unsafe {
        let handle = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        if handle.is_null() {
            return false;
        }
        drop(OwnedHandle::from_raw_handle(handle));
        true
    }
}

/// Do not open a second GUI or native-messaging host halfway through a swap.
/// The helper starts the monitored executable with its own probe context.
pub fn in_progress() -> bool {
    #[cfg(windows)]
    if env::var_os(PROBE).is_none()
        && let Ok(exe) = env::current_exe()
        && let Ok(root) = root_of_app(&exe)
    {
        return busy(root);
    }
    false
}

// A per-installation named event acts as a process-lifetime mutex. It never
// leaves a stale lock file if the machine loses power.
#[cfg(windows)]
fn exclusive(root: &Path) -> Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, SetLastError},
        System::Threading::CreateEventW,
    };
    let name = event_name(root)?;
    // SAFETY: name is NUL-terminated and lives until CreateEventW returns.
    // The unique owned handle releases this process's reference on drop.
    unsafe {
        SetLastError(0);
        let handle = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let owned = OwnedHandle::from_raw_handle(handle);
        ensure!(!existed, "同一程序目录的更新尚未完成");
        Ok(owned)
    }
}

#[cfg(not(windows))]
fn exclusive(_: &Path) -> Result<File> {
    bail!("只支持 Windows x64 便携版更新")
}

fn helper_dir(exe: &Path, handoff: &str) -> Result<PathBuf> {
    let dir = exe.parent().context("更新助手位置无效")?;
    ensure!(
        exe.is_absolute()
            && exe.file_name().is_some_and(|name| name == HELPER)
            && token(dir) == Some(handoff),
        "请从 Paperwing 的软件更新页面启动更新"
    );
    image::check_parents(exe)?;
    Ok(dir.to_owned())
}

// Retire only a matching interrupted image *after* its replacement is healthy.
// The original old/ backup is deliberately left for manual inspection.
fn retire_previous(root: &Path, dir: &Path, old_hash: &str, hash: &str) -> Result<()> {
    let prior = String::from_utf8(read(&dir.join(PREVIOUS), 32)?)?;
    let previous = root.join(format!("{PREFIX}{prior}"));
    ensure!(
        token(&previous) == Some(prior.as_str()) && previous != dir,
        "恢复标识无效"
    );
    ensure!(
        read(&previous.join(MANIFEST), manifest::MAX_MANIFEST)?
            == read(&dir.join(MANIFEST), manifest::MAX_MANIFEST)?
            && read(&previous.join(PENDING), 64)? == hash.as_bytes()
            && swap::digest(&previous.join(IMAGE))? == hash
            && swap::digest(&previous.join(HELPER))? == old_hash,
        "中断更新的暂存内容已变化"
    );
    swap::discard_duplicate(&previous.join("new"), root);
    for name in [PENDING, IMAGE, MANIFEST, HELPER] {
        fs::remove_file(previous.join(name))?;
    }
    if read(&previous.join(PARENT), 0).is_ok() {
        let _ = fs::remove_file(previous.join(PARENT));
    }
    let _ = fs::remove_dir(previous);
    Ok(())
}

/// Called before starting GPUI or opening the user's profile.
pub fn apply() -> Result<()> {
    ensure!(
        env::args_os().len() == 2
            && env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--apply-staged-update"),
        "更新助手不接受任何路径或额外参数"
    );
    let dir = helper_dir(&env::current_exe()?, &env::var(HANDOFF)?)?;
    let root = dir.parent().context("缺少便携版目录")?;
    let _single = exclusive(root)?;
    let owner = wait_for_parent(&dir)?;
    installed(root)?;
    let old_hash = swap::digest(&dir.join(HELPER))?;
    ensure!(
        swap::digest(&root.join(image::APP))? == old_hash,
        "程序已改变，取消安装更新"
    );
    let result = (|| {
        let (release, target) = verified(&dir)?;
        swap::replace(root, &dir, &target, &release.image_sha256, || {
            health::launch_and_check(root, &dir, &old_hash, &release.version)
        })?;
        if dir.join(PREVIOUS).is_file() {
            let _ = retire_previous(root, &dir, &old_hash, &release.image_sha256);
        }
        Ok::<(), anyhow::Error>(())
    })();
    drop(owner);
    if let Err(error) = result {
        if dir.join(PENDING).try_exists()? {
            bail!("更新未完成。已保留恢复数据于 {}。{error:#}", dir.display());
        }
        // Only restart the exact pre-update executable we checked above.
        let _pin = pin(&root.join(image::APP))?;
        ensure!(
            swap::digest(&root.join(image::APP))? == old_hash,
            "无法验证恢复后的程序，未自动启动"
        );
        discard(&dir, false);
        health::restart_previous(root, &dir, &old_hash)?;
        bail!("更新失败，已恢复原版本。{error:#}");
    }
    discard(&dir, false);
    Ok(())
}

/// Offer an interrupted transaction as a fresh, user-confirmed installation.
/// A directory name, pending flag, saved paths, or old backups are never trusted.
pub fn interrupted() -> Result<Option<Staged>> {
    let exe = env::current_exe()?;
    let Ok(root) = root_of_app(&exe) else {
        return Ok(None);
    };
    if !cfg!(all(windows, target_arch = "x86_64")) || env::var_os(PROBE).is_some() {
        return Ok(None);
    }
    for entry in fs::read_dir(root)? {
        let dir = entry?.path();
        let Some(id) = token(&dir) else { continue };
        if !dir.join(PENDING).is_file() {
            continue;
        }
        // Ignore malformed, expired, or already applied transactions.
        let Ok((release, target)) = verified(&dir) else {
            continue;
        };
        if read(&dir.join(PENDING), 64).ok().as_deref() != Some(release.image_sha256.as_bytes())
            || swap::digest(&dir.join(HELPER)).ok() != Some(swap::digest(&exe)?)
        {
            continue;
        }
        let signed = read(&dir.join(MANIFEST), manifest::MAX_MANIFEST)?;
        let mut staged = stage(&signed, &target)?;
        let previous = staged.dir.join(PREVIOUS);
        write_new(&previous, id.as_bytes())?;
        staged.pins.push(pin(&previous)?);
        return Ok(Some(staged));
    }
    Ok(None)
}
