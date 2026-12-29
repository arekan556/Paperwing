//! Read a saved selection without starting a session or opening payload paths.
use super::{FORMAT, Job, Metadata, Saved, cache, metadata, metadata::MAX_META};
use crate::model::{Task, validate_directory};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_QUEUE: u64 = 16 * 1024 * 1024;
const MAX_FILES: usize = 65_536;

#[derive(Clone, Debug)]
pub(crate) struct Info {
    pub hash: String,
    pub files: Vec<(String, u64)>,
}

pub(super) fn check_root(root: &Path) -> Result<()> {
    validate_directory(root)?;
    #[cfg(windows)]
    {
        use std::path::Prefix;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        let Some(Component::Prefix(prefix)) = root.components().next() else {
            anyhow::bail!("BT 缓存路径无效")
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            anyhow::bail!("仅支持本地 BT 缓存")
        };
        let drive = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
        // SAFETY: drive is a NUL-terminated UTF-16 drive root.
        let kind = unsafe { GetDriveTypeW(drive.as_ptr()) };
        ensure!(matches!(kind, 2 | 3 | 5 | 6), "仅支持本地 BT 缓存");
    }
    let mut part = PathBuf::new();
    for component in root.components() {
        ensure!(component != Component::ParentDir, "BT 缓存路径无效");
        part.push(component);
        if let Component::Normal(_) = component {
            let entry = fs::symlink_metadata(&part)?;
            #[cfg(target_os = "macos")]
            let entry = crate::macos_paths::system_directory(&part, entry)?;
            ensure!(
                entry.is_dir() && !metadata::linked(&entry),
                "BT 缓存目录无效"
            );
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let (file, opened, _) = metadata::open_regular(path, false).context("BT 缓存文件无效")?;
    ensure!(opened.len() <= limit, "BT 缓存过大");
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == opened.len(), "BT 缓存已更换");
    Ok(bytes)
}

pub(super) fn saved_job(root: &Path, task: &Task) -> Result<Job> {
    ensure!(
        task.gid
            .strip_prefix("bt-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())),
        "BT 任务编号无效"
    );
    check_root(root)?;
    let saved: Saved<Vec<Job>> =
        serde_json::from_slice(&read(&root.join("queue.json"), MAX_QUEUE)?)?;
    ensure!(saved.version == FORMAT, "不支持的 BT 队列版本");
    let mut matches = saved
        .jobs
        .into_iter()
        .filter(|job| job.task.gid == task.gid);
    let job = matches.next().context("未找到 BT 任务")?;
    ensure!(matches.next().is_none(), "BT 任务编号重复");
    if job.task.source.starts_with("magnet:") {
        let (hash, _, selected) = metadata::magnet(&job.task.source)?;
        ensure!(
            hash == job.hash && selected == job.files,
            "磁力链接与 BT 队列不一致"
        );
    }
    // Storage can retain the original local source after a magnet restore.
    if !task.source.starts_with("magnet:") {
        ensure!(
            Path::new(&task.source).is_absolute()
                && task.source.to_ascii_lowercase().ends_with(".torrent"),
            "种子来源无效"
        );
    }
    ensure!(
        task.source == job.task.source
            || (!task.source.starts_with("magnet:") && job.task.source.starts_with("magnet:")),
        "BT 任务来源不一致"
    );
    Ok(job)
}

pub(crate) fn files(profile: &Path, task: &Task) -> Result<Info> {
    let root = profile.join("bt");
    let job = saved_job(&root, task)?;
    let bytes = read(&cache(&root, &task.gid), MAX_META)?;
    let meta = Metadata::parse(&bytes)?;
    verify_totals(&job, &meta, task.total)?;

    // Filter on validated wire indices before hiding BEP 47 padding.
    let mut files = Vec::new();
    for (path, len) in meta.selected_entries(job.files.as_deref()) {
        ensure!(files.len() < MAX_FILES, "种子文件数量过多");
        files.push((path.to_string_lossy().into_owned(), len));
    }
    ensure!(!files.is_empty(), "种子中没有可显示的文件");
    Ok(Info {
        hash: job.hash,
        files,
    })
}

pub(super) fn verify_totals(job: &Job, meta: &Metadata, reported: u64) -> Result<()> {
    let total = job.verified_size(meta)?;
    // A legacy unfiltered job can have the full size including padding.
    let padded = meta.size_with_padding();
    for recorded in [job.task.total, reported] {
        ensure!(
            recorded == 0 || recorded == total || (job.files.is_none() && recorded == padded),
            "种子文件选择与原任务不一致"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Submission;

    fn sample() -> Result<(tempfile::TempDir, Job)> {
        let profile = tempfile::tempdir()?;
        let root = profile.path().join("bt");
        fs::create_dir(&root)?;
        let source = profile.path().join("input.torrent");
        let mut bytes = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.txteed4:attr1:p6:lengthi16383e4:pathl4:.pad5:16383eed6:lengthi3e4:pathl3:dir5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces40:".to_vec();
        bytes.extend_from_slice(&[0; 40]);
        bytes.extend_from_slice(b"ee");
        fs::write(&source, bytes)?;
        let request = Submission {
            source: source.to_string_lossy().into_owned(),
            directory: profile.path().join("absent"),
            filename: None,
            paused: true,
            files: Some(vec![1]),
        };
        let job = Job::new(&root, request, &[])?;
        Ok((profile, job))
    }

    fn save(profile: &Path, job: &Job) -> Result<()> {
        let saved = Saved {
            version: FORMAT,
            jobs: [job],
        };
        fs::write(profile.join("bt/queue.json"), serde_json::to_vec(&saved)?)?;
        Ok(())
    }

    #[test]
    fn uses_wire_indices_and_only_cached_metadata() -> Result<()> {
        let (profile, job) = sample()?;
        save(profile.path(), &job)?;
        assert_eq!(job.files, Some(vec![2]));
        let info = files(profile.path(), &job.task)?;
        assert_eq!(info.hash, job.hash);
        assert_eq!(
            info.files,
            [(format!("dir{}b.txt", std::path::MAIN_SEPARATOR), 3)]
        );
        assert!(!job.directory.exists());
        let path = cache(&profile.path().join("bt"), &job.task.gid);
        fs::rename(path, profile.path().join("moved.torrent"))?;
        assert!(Path::new(&job.task.source).is_file());
        assert!(files(profile.path(), &job.task).is_err());
        Ok(())
    }

    #[test]
    fn legacy_total_may_include_padding_but_never_expands_a_partial_selection() -> Result<()> {
        let (profile, mut job) = sample()?;
        job.task.total = 16_387;
        let mut saved = serde_json::to_value(Saved {
            version: FORMAT,
            jobs: [&job],
        })?;
        saved["jobs"][0].as_object_mut().unwrap().remove("files");
        fs::write(
            profile.path().join("bt/queue.json"),
            serde_json::to_vec(&saved)?,
        )?;
        let info = files(profile.path(), &job.task)?;
        assert_eq!(info.files.len(), 2);
        assert_eq!(info.files[0], ("a.txt".to_owned(), 1));
        job.task.total = 3;
        assert!(files(profile.path(), &job.task).is_err());
        Ok(())
    }

    #[test]
    fn magnet_must_agree_with_saved_hash_and_selection() -> Result<()> {
        let (profile, mut job) = sample()?;
        job.task.source = format!("magnet:?xt=urn:btih:{}&so=2", job.hash);
        save(profile.path(), &job)?;
        assert_eq!(files(profile.path(), &job.task)?.files.len(), 1);
        job.files = None;
        job.task.total = 0;
        save(profile.path(), &job)?;
        assert!(files(profile.path(), &job.task).is_err());
        job.files = Some(vec![2]);
        job.task.source = format!("magnet:?xt=urn:btih:{}&so=2", "ab".repeat(20));
        save(profile.path(), &job)?;
        assert!(files(profile.path(), &job.task).is_err());
        Ok(())
    }

    #[test]
    fn rejects_stale_hash_invalid_indices_and_unsafe_cache_entries() -> Result<()> {
        let (profile, mut job) = sample()?;
        for ids in [vec![1], vec![2, 2], vec![3]] {
            job.files = Some(ids);
            save(profile.path(), &job)?;
            assert!(files(profile.path(), &job.task).is_err());
        }
        job.files = Some(vec![2]);
        let hash = std::mem::replace(&mut job.hash, "ab".repeat(20));
        save(profile.path(), &job)?;
        assert!(files(profile.path(), &job.task).is_err());
        job.hash = hash;
        save(profile.path(), &job)?;
        let path = cache(&profile.path().join("bt"), &job.task.gid);
        fs::hard_link(&path, profile.path().join("linked.torrent"))?;
        assert!(files(profile.path(), &job.task).is_err());
        job.task.gid = "bt-../outside".into();
        assert!(files(profile.path(), &job.task).is_err());
        Ok(())
    }
}
