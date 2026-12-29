//! Optional, batch-atomic admission rules for newly submitted downloads.
//! The engine still owns collision numbering and final no-clobber publication.
use crate::{
    engine::http::{files::planned_name, is_dash, is_media, output_name},
    model::{
        Settings, Status, Submission, Task, has_ed2k_scheme, validate_directory, validate_filename,
    },
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

const LAST_DIRECTORY: &str = "last-directory.txt";
const MAX_PATH_BYTES: u64 = 128 * 1024;

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

/// An absent suffix may be created by the queue after a successful preflight.
/// Check from the root down, so even a junction in a parent is refused before
/// fetching metadata for anything below it.
fn check_directory(path: &Path, allow_missing: bool) -> Result<()> {
    validate_directory(path)?;
    ensure!(
        !path.components().any(|c| c == Component::ParentDir),
        "下载路径不能包含上级目录"
    );
    // Query each component without a trailing separator or ".". These suffixes
    // can cause a no-follow metadata call to resolve the last link anyway.
    let mut current = PathBuf::new();
    for component in path.components() {
        if component == Component::CurDir {
            continue;
        }
        current.push(component);
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if allow_missing && err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err).context("无法访问保存目录"),
        };
        #[cfg(target_os = "macos")]
        let meta = crate::macos_paths::system_directory(&current, meta)?;
        ensure!(
            !is_link(&meta),
            "保存目录包含符号链接或重解析点，请更换目录"
        );
        ensure!(meta.is_dir(), "保存目录已被同名文件占用");
    }
    Ok(())
}

fn read_last(profile: &Path) -> Result<PathBuf> {
    check_directory(profile, false)?;
    let path = profile.join(LAST_DIRECTORY);
    let meta = fs::symlink_metadata(&path)?;
    ensure!(meta.is_file() && !is_link(&meta), "上次目录记录无效");
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && !is_link(&meta), "上次目录记录无效");
    let mut value = String::new();
    file.take(MAX_PATH_BYTES + 1).read_to_string(&mut value)?;
    ensure!(value.len() as u64 <= MAX_PATH_BYTES, "目录记录过长");
    let directory = PathBuf::from(value);
    check_directory(&directory, false)?;
    Ok(directory)
}

/// A missing, stale or damaged hint must never prevent creating a new task.
pub fn initial(profile: &Path, settings: &Settings) -> PathBuf {
    if settings.extra.files.remember
        && let Ok(directory) = read_last(profile)
    {
        return directory;
    }
    settings.directory.clone()
}

/// Remember the selected *base* directory only after the queue acknowledges it.
pub fn remember(profile: &Path, directory: &Path) -> Result<()> {
    check_directory(directory, false)?;
    let value = directory.to_str().context("保存目录编码无效")?;
    ensure!(value.len() as u64 <= MAX_PATH_BYTES, "目录记录过长");
    check_directory(profile, false)?;
    let target = profile.join(LAST_DIRECTORY);
    match fs::symlink_metadata(&target) {
        Ok(meta) => ensure!(meta.is_file() && !is_link(&meta), "上次目录记录无效"),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("读取上次目录记录失败"),
    }
    let mut file = NamedTempFile::new_in(profile)?;
    file.write_all(value.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(target).context("保存上次下载目录失败")?;
    Ok(())
}

/// DASH always outputs MP4. HLS decides TS vs fragmented MP4 only once
/// its playlist resolves. The manifest itself is never the default output.
fn names(item: &Submission) -> Result<Vec<String>> {
    if let Some(name) = &item.filename {
        validate_filename(name)?;
    } else if is_media(&item.source) {
        let formats: &[bool] = if is_dash(&item.source) {
            &[true]
        } else {
            &[false, true]
        };
        let mut names = Vec::with_capacity(formats.len());
        for &mp4 in formats {
            let header = output_name(&item.source, mp4)?;
            if let Some(name) = planned_name(item, Some(&header))
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        return Ok(names);
    }
    Ok(planned_name(item, None).into_iter().collect())
}

pub(crate) fn key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        // Existing directories and explorer selections can use the verbatim
        // prefix while the user enters a regular drive path in the dialog.
        let lower = path.to_string_lossy().to_lowercase().replace('/', "\\");
        if let Some(unc) = lower.strip_prefix(r"\\?\unc\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        PathBuf::from(lower.strip_prefix(r"\\?\").unwrap_or(&lower))
    }
    #[cfg(not(windows))]
    path.to_path_buf()
}

fn reservations(existing: &[Task]) -> HashSet<PathBuf> {
    let mut occupied = HashSet::new();
    for task in existing.iter().filter(|task| {
        matches!(
            task.status,
            Status::Waiting | Status::Active | Status::Paused | Status::Seeding
        )
    }) {
        occupied.insert(key(&task.path));
        // Before the first probe a queued job still displays its manifest
        // name. Reserve its possible media outputs until the name resolves.
        if task
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u8") || ext.eq_ignore_ascii_case("mpd"))
            && is_media(&task.source)
            && let Some(parent) = task.path.parent()
        {
            let request = Submission {
                source: task.source.clone(),
                directory: parent.to_owned(),
                filename: None,
                paused: false,
                files: None,
            };
            if let Ok(outputs) = names(&request) {
                occupied.extend(outputs.iter().map(|name| key(&parent.join(name))));
            }
        }
    }
    occupied
}

fn check_available(directory: &Path, name: &str, occupied: &mut HashSet<PathBuf>) -> Result<()> {
    let path = directory.join(name);
    match fs::symlink_metadata(&path) {
        Ok(_) => anyhow::bail!("同名文件已存在，请修改文件名或保存目录\n“{name}”"),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("无法检查保存目录中的同名文件"),
    }
    ensure!(
        occupied.insert(key(&path)),
        "同名文件已被其他任务占用，请修改文件名或保存目录\n“{name}”"
    );
    Ok(())
}

/// Plan every destination before mutating any request. No directories are
/// created here. Unknown server-provided names and late races remain covered
/// by the queue's no-clobber logic. BT manages its own private output tree.
pub fn apply(batch: &mut [Submission], settings: &Settings, existing: &[Task]) -> Result<()> {
    let rules = &settings.extra.files;
    if !rules.categorize && !rules.reject_duplicate {
        return Ok(());
    }
    let mut occupied = if rules.reject_duplicate {
        reservations(existing)
    } else {
        HashSet::new()
    };
    let mut checked = HashSet::new();
    let mut targets = Vec::new();
    for (index, item) in batch.iter().enumerate() {
        let names = if has_ed2k_scheme(&item.source) {
            ensure!(
                item.filename.is_none() && item.files.is_none(),
                "电驴文件链接不支持自定义文件名或选择子文件"
            );
            vec![planned_name(item, None).context("电驴文件链接或文件名无效")?]
        } else if item.source.starts_with("http://") || item.source.starts_with("https://") {
            names(item)?
        } else {
            continue;
        };
        let mut target = item.directory.clone();
        if rules.categorize {
            let task = Task {
                name: names.first().cloned().unwrap_or_default(),
                ..Task::default()
            };
            target.push(task.category().label());
        }
        if checked.insert(target.clone()) {
            check_directory(&target, true)?;
        }
        if rules.reject_duplicate {
            for name in names {
                check_available(&target, &name, &mut occupied)?;
            }
        }
        targets.push((index, target));
    }
    for (index, target) in targets {
        batch[index].directory = target;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(directory: &Path, source: &str) -> Submission {
        Submission {
            source: source.into(),
            directory: directory.to_owned(),
            filename: None,
            paused: false,
            files: None,
        }
    }

    #[test]
    fn remembers_only_existing_absolute_base_and_ignores_stale_hints() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let root = tempfile::tempdir()?;
        let dir = root.path().join("下载 目录");
        fs::create_dir(&dir)?;
        let mut settings = Settings {
            directory: root.path().join("default"),
            ..Settings::default()
        };
        remember(profile.path(), root.path())?;
        remember(profile.path(), &dir)?;
        assert_eq!(initial(profile.path(), &settings), settings.directory);
        settings.extra.files.remember = true;
        assert_eq!(initial(profile.path(), &settings), dir);
        assert!(remember(profile.path(), Path::new("relative")).is_err());
        assert_eq!(initial(profile.path(), &settings), dir);
        fs::remove_dir(&dir)?;
        assert_eq!(initial(profile.path(), &settings), settings.directory);

        let record = profile.path().join(LAST_DIRECTORY);
        for invalid in [
            b".".to_vec(),
            vec![0xff],
            vec![b'a'; MAX_PATH_BYTES as usize + 1],
        ] {
            fs::write(&record, invalid)?;
            assert_eq!(initial(profile.path(), &settings), settings.directory);
        }
        Ok(())
    }

    #[test]
    fn categorizes_without_creating_directories_or_rewriting_names() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("new");
        let mut settings = Settings::default();
        let mut batch = vec![
            item(&dir, "https://a.test/%E4%B8%AD.ZIP?x=file.exe"),
            item(&dir, "http://a.test/song.mp3"),
            item(&dir, "https://a.test/dynamic?id=2"),
            item(&dir, "https://a.test/dir/stream.M3U8?token=x"),
            item(&dir, "https://a.test/"),
            item(
                &dir,
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            ),
            item(&dir, &root.path().join("set.torrent").to_string_lossy()),
        ];
        batch[2].filename = Some("合同.pdf".into());
        batch[6].files = Some(vec![0, 1]);
        let original = batch.clone();
        apply(&mut batch, &settings, &[])?;
        assert_eq!(batch, original);
        settings.extra.files.categorize = true;
        settings.extra.files.reject_duplicate = true;
        apply(&mut batch, &settings, &[])?;
        for (index, category) in ["压缩包", "音乐", "文档", "视频", "其他"]
            .iter()
            .enumerate()
        {
            assert_eq!(batch[index].directory, dir.join(category));
            assert_eq!(batch[index].filename, original[index].filename);
        }
        assert_eq!(batch[5..], original[5..]);
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    fn ed2k_uses_the_validated_leaf_for_categories_and_shared_reservations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let mut settings = Settings::default();
        settings.extra.files.categorize = true;
        settings.extra.files.reject_duplicate = true;
        let iso = "ed2k://|file|%E4%B8%AD%2011.ISO|6557558784|6DBE9491E4C28661C858D40AFFD97814|/";
        let mut batch = [
            item(dir, "https://a.test/%E4%B8%AD%2011.ISO"),
            item(dir, iso),
        ];
        let original = batch.clone();
        let collision = apply(&mut batch, &settings, &[]).expect_err("duplicate output");
        assert!(collision.to_string().contains("中 11.ISO"));
        assert_eq!(batch, original);

        let category = dir.join("压缩包");
        let path = category.join("中 11.ISO");
        let queued = Task {
            path: path.clone(),
            status: Status::Paused,
            ..Task::default()
        };
        assert!(apply(&mut batch[1..], &settings, &[queued]).is_err());
        assert_eq!(batch, original);
        assert!(!category.exists());
        fs::create_dir(&category)?;
        fs::write(&path, b"keep")?;
        assert!(apply(&mut batch[1..], &settings, &[]).is_err());
        assert_eq!(fs::read(&path)?, b"keep");
        settings.extra.files.reject_duplicate = false;
        apply(&mut batch[1..], &settings, &[])?;
        assert_eq!(batch[1].directory, category);
        assert_eq!(batch[1].source, iso);
        assert!(batch[1].filename.is_none());
        Ok(())
    }

    #[test]
    fn ed2k_checks_the_same_reserved_name_escape_as_the_queue() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let link = "ed2k://|file|.peregrine-falcon-x.part|1|6DBE9491E4C28661C858D40AFFD97814|/";
        let mut batch = [item(root.path(), link)];
        let target = root.path().join("_.peregrine-falcon-x.part");
        fs::write(&target, b"original")?;
        let error = apply(&mut batch, &settings, &[]).expect_err("escaped file already exists");
        assert!(error.to_string().contains("_.peregrine-falcon-x.part"));
        assert_eq!(fs::read(&target)?, b"original");
        Ok(())
    }

    #[test]
    fn invalid_ed2k_names_do_not_redirect_a_mixed_batch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let mut settings = Settings::default();
        settings.extra.files.categorize = true;
        let iso = "ed2k://|file|win.iso|6557558784|6DBE9491E4C28661C858D40AFFD97814|/";
        let mut renamed = item(dir, iso);
        renamed.filename = Some("../other.iso".into());
        for bad in [item(dir, &iso.replace("win", "..%2Fwin")), renamed] {
            let mut batch = [item(dir, "https://a.test/x.zip"), bad];
            let original = batch.clone();
            assert!(apply(&mut batch, &settings, &[]).is_err());
            assert_eq!(batch, original);
        }
        assert_eq!(fs::read_dir(dir)?.count(), 0);
        Ok(())
    }

    #[test]
    fn long_similarly_named_volumes_pass_preflight_and_actual_conflicts_lead_with_the_reason()
    -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let mut batch = [1, 2].map(|n| {
            item(
                dir,
                &format!("https://a.test/{}-part{n:02}.rar", "旅行".repeat(45)),
            )
        });
        let expected = batch.clone();
        apply(&mut batch, &settings, &[])?;
        assert_eq!(batch, expected);
        let leaf = names(&batch[1])?.remove(0);
        let path = dir.join(&leaf);
        let queued = Task {
            path: path.clone(),
            status: Status::Paused,
            ..Task::default()
        };
        let occupied = apply(&mut batch, &settings, &[queued])
            .unwrap_err()
            .to_string();
        assert!(
            occupied
                .chars()
                .take(28)
                .collect::<String>()
                .contains("占用")
        );
        fs::write(&path, b"keep")?;
        let present = apply(&mut batch, &settings, &[]).unwrap_err().to_string();
        assert!(
            present
                .chars()
                .take(28)
                .collect::<String>()
                .contains("已存在")
        );
        assert!(present.contains(&leaf) && occupied.contains(&leaf));
        assert_eq!(fs::read(path)?, b"keep");
        Ok(())
    }

    #[test]
    fn collisions_abort_the_entire_batch_and_preserve_existing_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.categorize = true;
        settings.extra.files.reject_duplicate = true;
        let mut batch = vec![
            item(root.path(), "https://a.test/other.exe"),
            item(root.path(), "https://b.test/%D6%D0.zip"),
            item(root.path(), "https://c.test/%E4%B8%AD.zip"),
        ];
        let original = batch.clone();
        let err = apply(&mut batch, &settings, &[]).unwrap_err();
        assert!(err.to_string().contains("中.zip"));
        assert_eq!(batch, original);
        batch.pop();

        let target = root.path().join("压缩包/中.zip");
        for status in [Status::Paused, Status::Active, Status::Waiting] {
            let queued = Task {
                path: target.clone(),
                status,
                ..Task::default()
            };
            assert!(apply(&mut batch, &settings, &[queued]).is_err());
            assert_eq!(batch, original[..2]);
        }
        fs::create_dir(target.parent().unwrap())?;
        fs::write(&target, b"keep")?;
        let error = apply(&mut batch, &settings, &[]).unwrap_err();
        assert!(error.to_string().contains("已存在"));
        assert_eq!(batch, original[..2]);
        assert_eq!(fs::read(&target)?, b"keep");
        batch[1].filename = Some("new.zip".into());
        let archived = Task {
            path: target.with_file_name("new.zip"),
            status: Status::Removed,
            ..Task::default()
        };
        apply(&mut batch, &settings, &[archived])?;
        assert_eq!(batch[1].directory, root.path().join("压缩包"));
        Ok(())
    }

    #[test]
    fn hls_checks_both_possible_outputs_and_honors_an_explicit_name() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let mut batch = [item(root.path(), "https://example.org/movie%201.m3u8?v=2")];
        fs::write(root.path().join("movie 1.m3u8"), b"playlist")?;
        apply(&mut batch, &settings, &[])?;
        for ext in ["mp4", "ts"] {
            let path = root.path().join(format!("movie 1.{ext}"));
            fs::write(&path, b"old media")?;
            assert!(apply(&mut batch, &settings, &[]).is_err());
            batch[0].filename = Some("different.ts".into());
            apply(&mut batch, &settings, &[])?;
            batch[0].filename = None;
            fs::remove_file(path)?;
        }
        Ok(())
    }

    #[test]
    fn dash_checks_only_mp4_unless_the_user_names_the_output() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let source = format!(
            "https://a.test/movie%201.mpd?v=2#pf-v1=0-{}",
            "ab".repeat(32)
        );
        let mut batch = [item(root.path(), &source)];
        fs::write(root.path().join("movie 1.ts"), b"old ts")?;
        fs::write(root.path().join("movie 1.mpd"), b"manifest")?;
        apply(&mut batch, &settings, &[])?;
        fs::write(root.path().join("movie 1.mp4"), b"old video")?;
        assert!(apply(&mut batch, &settings, &[]).is_err());
        batch[0].filename = Some("other.mp4".into());
        apply(&mut batch, &settings, &[])
    }

    #[test]
    fn queued_dash_reserves_mp4_without_blocking_ts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let mut mp4 = [item(root.path(), "https://b.test/clip.mp4")];
        let mut ts = [item(root.path(), "https://b.test/clip.ts")];
        for status in [Status::Waiting, Status::Paused] {
            let queued = [Task {
                source: format!("https://a.test/clip.MPD?v=2#pf-v1=1-{}", "ab".repeat(32)),
                status,
                path: root.path().join("clip.MPD"),
                ..Task::default()
            }];
            assert!(apply(&mut mp4, &settings, &queued).is_err());
            apply(&mut ts, &settings, &queued)?;
        }
        Ok(())
    }

    #[test]
    fn queued_hls_protects_both_outputs_until_the_playlist_resolves() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.reject_duplicate = true;
        let mut queued = [Task {
            source: "https://a.test/clip.m3u8".into(),
            status: Status::Paused,
            path: root.path().join("clip.m3u8"),
            ..Task::default()
        }];
        let mut ts = [item(root.path(), "https://b.test/clip.ts")];
        let mut mp4 = [item(root.path(), "https://b.test/clip.mp4")];
        assert!(apply(&mut ts, &settings, &queued).is_err());
        assert!(apply(&mut mp4, &settings, &queued).is_err());
        queued[0].path = root.path().join("clip.ts");
        assert!(apply(&mut ts, &settings, &queued).is_err());
        apply(&mut mp4, &settings, &queued)
    }

    #[test]
    fn unsafe_classification_target_aborts_before_creating_any_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::default();
        settings.extra.files.categorize = true;
        let mut batch = [item(root.path(), "https://a.test/song.mp3")];
        let category = root.path().join("音乐");
        fs::write(&category, b"user file")?;
        assert!(apply(&mut batch, &settings, &[]).is_err());
        assert_eq!(batch[0].directory, root.path());
        assert_eq!(fs::read(&category)?, b"user file");
        fs::remove_file(&category)?;

        let outside = tempfile::tempdir()?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &category)?;
        #[cfg(windows)]
        match std::os::windows::fs::symlink_dir(outside.path(), &category) {
            Ok(()) => {}
            Err(err) if err.raw_os_error() == Some(1314) => return Ok(()), // no symlink privilege
            Err(err) => return Err(err.into()),
        }
        #[cfg(any(windows, unix))]
        {
            assert!(apply(&mut batch, &settings, &[]).is_err());
            assert!(remember(root.path(), &category).is_err());
            assert!(remember(root.path(), &category.join(".")).is_err());
            assert!(check_directory(&category.join("more"), true).is_err());
            assert_eq!(fs::read_dir(outside.path())?.count(), 0);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_queue_comparison_normalizes_case_and_verbatim_prefixes() {
        assert_eq!(
            key(Path::new(r"\\?\D:\Docs\One.MP4")),
            key(Path::new("d:/docs/one.mp4"))
        );
        assert_eq!(
            key(Path::new(r"\\?\UNC\host\share\A")),
            key(Path::new(r"\\HOST\share\a"))
        );
    }
}
