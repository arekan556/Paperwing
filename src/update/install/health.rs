//! A Ready event from the actual relaunched binary is required. The helper
//! observes its own child only; it never enumerates or terminates other apps.
use super::{
    HANDOFF, HELPER, PARENT, PENDING, PREFIX, PROBE, image, read, root_of_app, swap, token,
    write_new,
};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use std::{
    env, fs,
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

pub(super) const READY: &str = "ready";
pub(super) const WRITING: &str = "checking";

fn start(root: &Path, dir: &Path, old_hash: &str) -> Result<Child> {
    let id = token(dir).context("更新助手标识无效")?;
    Command::new(root.join(image::APP))
        .current_dir(root)
        .env_remove(HANDOFF)
        .env(PROBE, format!("{id}:{old_hash}"))
        .spawn()
        .context("无法重启 Peregrine Falcon")
}

pub(super) fn restart_previous(root: &Path, dir: &Path, old_hash: &str) -> Result<()> {
    start(root, dir, old_hash)?;
    Ok(())
}

fn wait_ready(child: &mut Child, dir: &Path, version: &Version, timeout: Duration) -> Result<()> {
    let expected = format!("{}:{version}", child.id());
    let end = Instant::now() + timeout;
    loop {
        ensure!(child.try_wait()?.is_none(), "新版程序在初始化时退出");
        let marker = dir.join(READY);
        if marker.try_exists()? {
            ensure!(
                read(&marker, 160)? == expected.as_bytes(),
                "新版程序的版本或进程标识不匹配"
            );
            return Ok(());
        }
        ensure!(Instant::now() < end, "新版程序启动超时");
        thread::sleep(Duration::from_millis(80));
    }
}

pub(super) fn launch_and_check(
    root: &Path,
    dir: &Path,
    old_hash: &str,
    version: &Version,
) -> Result<()> {
    let mut child = start(root, dir, old_hash)?;
    if let Err(error) = wait_ready(&mut child, dir, version, Duration::from_secs(90)) {
        if child.try_wait()?.is_none() {
            // Only the unconfirmed instance just created by this transaction.
            if child.kill().is_err() && child.try_wait()?.is_none() {
                bail!("无法关闭未完成初始化的新版进程。{error:#}");
            }
        }
        child.wait()?;
        return Err(error);
    }
    Ok(())
}

fn acknowledge(dir: &Path) -> Result<()> {
    let checking = dir.join(WRITING);
    image::check_parents(&checking)?;
    if dir.join(PENDING).try_exists()? {
        let value = format!("{}:{}", std::process::id(), env!("CARGO_PKG_VERSION"));
        write_new(&checking, value.as_bytes())?;
        fs::rename(checking, dir.join(READY))?;
    }
    Ok(())
}

/// Called once on the desktop's engine-ready event; normally a no-op.
pub fn confirm() {
    let Ok(context) = env::var(PROBE) else { return };
    let Some((id, hash)) = context.split_once(':') else {
        return;
    };
    if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) || hash.len() != 64 {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    let Ok(root) = root_of_app(&exe) else { return };
    let dir = root.join(format!("{PREFIX}{id}"));
    if token(&dir) != Some(id) || acknowledge(&dir).is_err() {
        return;
    }

    // Windows keeps a running executable mapped. The restarted app can
    // remove this one verified copy after the helper has returned.
    let hash = hash.to_owned();
    let _ = thread::Builder::new()
        .name("pf-update-cleanup".into())
        .spawn(move || {
            let helper = dir.join(HELPER);
            let mut verified = false;
            for _ in 0..600 {
                thread::sleep(Duration::from_millis(200));
                if dir.join(PARENT).exists() {
                    continue;
                }
                if !verified {
                    if swap::digest(&helper).as_deref().ok() != Some(hash.as_str()) {
                        return;
                    }
                    verified = true;
                }
                if image::check_parents(&helper).is_err() {
                    return;
                }
                if fs::remove_file(&helper).is_ok() {
                    let _ = fs::remove_dir(&dir);
                    return;
                }
            }
        });
}
