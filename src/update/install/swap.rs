//! Every changed file has a durable, verified backup before the first swap.
//! Put the executable in place last, by same-volume replacement (never by
//! deleting it first). A failed health probe restores the exact previous bytes.
use super::{PENDING, image, manifest, pin, write_new};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

pub(super) fn digest(path: &Path) -> Result<String> {
    image::check_parents(path)?;
    let file = image::open_file(path)?;
    let size = file.metadata()?.len();
    ensure!(size <= image::MAX_IMAGE as u64, "受管文件过大");
    let mut hash = Sha256::new();
    ensure!(
        io::copy(&mut file.take(size + 1), &mut hash)? == size,
        "受管文件在检查时发生变化"
    );
    Ok(format!("{:x}", hash.finalize()))
}

struct Bundle {
    path: PathBuf,
    keep: bool,
}

impl Bundle {
    fn fresh(path: PathBuf) -> Result<Self> {
        fs::create_dir(&path)?;
        Ok(Self { path, keep: false })
    }
}

fn remove_empty_dirs(path: &Path) {
    for dir in [
        "browser/extension/icons",
        "browser/extension",
        "browser",
        "",
    ] {
        let _ = fs::remove_dir(path.join(dir));
    }
}

pub(super) fn discard_duplicate(previous: &Path, installed: &Path) {
    if let Ok(names) = image::list(previous) {
        for name in names {
            let path = previous.join(&name);
            if let (Ok(a), Ok(b)) = (digest(&path), digest(&installed.join(name)))
                && a == b
            {
                let _ = fs::remove_file(path);
            }
        }
        remove_empty_dirs(previous);
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Ok(names) = image::list(&self.path) {
            for name in names {
                let _ = fs::remove_file(self.path.join(name));
            }
            remove_empty_dirs(&self.path);
        }
    }
}

struct Change {
    name: String,
    before: Option<String>,
    after: Option<String>,
}

fn backup(root: &Path, incoming: &Path, saved: &Path) -> Result<Vec<Change>> {
    let current = image::list(root)?;
    let fresh = image::list(incoming)?;
    let mut changes = Vec::new();
    let mut budget = image::MAX_IMAGE as u64;
    for name in current.iter().chain(&fresh).collect::<BTreeSet<_>>() {
        image::validate_path(name)?;
        let path = root.join(name);
        let before = current.contains(name).then(|| digest(&path)).transpose()?;
        let after = fresh
            .contains(name)
            .then(|| digest(&incoming.join(name)))
            .transpose()?;
        if before == after {
            continue;
        }
        if let Some(hash) = &before {
            let destination = saved.join(name);
            fs::create_dir_all(destination.parent().context("备份目录无效")?)?;
            let mut out = File::create_new(&destination)?;
            let mut original = image::open_file(&path)?.take(budget + 1);
            let copied = io::copy(&mut original, &mut out)?;
            budget = budget.checked_sub(copied).context("更新备份超过大小上限")?;
            out.sync_all()?;
            drop(out);
            ensure!(digest(&destination)? == *hash, "旧文件备份校验失败 {name}");
        }
        changes.push(Change {
            name: name.clone(),
            before,
            after,
        });
    }
    changes.sort_by_key(|change| change.name == image::APP);
    Ok(changes)
}

fn switch(
    root: &Path,
    source: &Path,
    name: &str,
    previous: Option<&str>,
    next: Option<&str>,
) -> Result<()> {
    let to = root.join(name);
    let from = source.join(name);
    if next.is_some() {
        fs::create_dir_all(to.parent().context("安装目录无效")?)?;
    }
    // A virus scanner can hold the file briefly after the parent has exited.
    for attempt in 0..=20 {
        image::check_parents(&to)?;
        if let Some(hash) = previous {
            ensure!(digest(&to)? == hash, "文件已被其他程序修改 {name}");
        } else {
            ensure!(
                matches!(fs::symlink_metadata(&to), Err(err) if err.kind() == io::ErrorKind::NotFound),
                "文件已被其他程序创建 {name}"
            );
        }
        if let Some(hash) = next {
            ensure!(digest(&from)? == hash, "替换源文件校验失败 {name}");
        }
        let result = if next.is_some() {
            fs::rename(&from, &to)
        } else {
            fs::remove_file(&to)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(err) if attempt < 20 && matches!(err.raw_os_error(), Some(5 | 32 | 33)) => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err).with_context(|| format!("无法替换 {name}")),
        }
    }
    unreachable!()
}

pub(super) fn replace(
    root: &Path,
    dir: &Path,
    target: &[u8],
    hash: &str,
    health: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let incoming = Bundle::fresh(dir.join("new"))?;
    image::extract(target, &incoming.path)?;
    let mut saved = Bundle::fresh(dir.join("old"))?;
    let changes = backup(root, &incoming.path, &saved.path)?;
    ensure!(
        manifest::hash(&image::pack(&incoming.path)?) == hash,
        "暂存文件与签名清单不一致"
    );
    // A partial operation can be recognized after a power loss. Only the
    // signed target will ever be used for an interrupted installation.
    write_new(&dir.join(PENDING), hash.as_bytes())?;
    let mut applied = 0;
    let result = (|| {
        for change in &changes {
            switch(
                root,
                &incoming.path,
                &change.name,
                change.before.as_deref(),
                change.after.as_deref(),
            )?;
            applied += 1;
        }
        let _pin = pin(&root.join(image::APP))?;
        ensure!(
            manifest::hash(&image::pack(root)?) == hash,
            "安装后校验失败"
        );
        health()
    })();
    if let Err(error) = result {
        let mut failed = Vec::new();
        for change in changes[..applied].iter().rev() {
            if let Err(reason) = switch(
                root,
                &saved.path,
                &change.name,
                change.after.as_deref(),
                change.before.as_deref(),
            ) {
                failed.push(reason.to_string());
            }
        }
        if !failed.is_empty() {
            saved.keep = true;
            bail!("{error:#}。部分文件无法恢复，{}", failed.join("，"));
        }
        fs::remove_file(dir.join(PENDING))?;
        return Err(error);
    }
    Ok(())
}
