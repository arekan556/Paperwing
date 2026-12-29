use super::*;

// The test queue disables discovery, uploads and trackers. No peers or
// network resources are needed to exercise the real storage and stop paths.
async fn running(profile: &Path, bytes: &[u8], files: Option<Vec<usize>>) -> Result<Queue> {
    let mut input = request(profile, false)?;
    fs::write(&input.source, bytes)?;
    input.files = files;
    let mut queue = Queue::load(profile.join("bt"), Settings::default())?;
    queue.jobs.push(Job::new(&queue.root, input, &[])?);
    queue.tick().await?;
    ensure!(matches!(queue.jobs[0].live, Some(Live::Downloading(_))));
    Ok(queue)
}

async fn recycle(mut queue: Queue) -> Result<Task> {
    let mut task = queue.jobs[0].task.clone();
    let (events, rx) = channel();
    queue
        .apply(Command::Remove(vec![task.gid.clone()]), &events)
        .await?;
    assert!(matches!(rx.try_recv()?, Event::Removed(ids) if ids == [task.gid.clone()]));
    queue.tick().await?;
    let root = queue.root.clone();
    drop(queue);
    assert!(Queue::load(root, Settings::default())?.jobs.is_empty());
    task.status = Status::Removed;
    Ok(task)
}

#[tokio::test]
async fn no_writer_never_claims_the_proposed_download_or_the_source() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let mut queue = Queue::load(dir.join("bt"), Settings::default())?;
    let mut input = request(dir, true)?;
    let seed = input.source.clone();
    for magnet in [false, true] {
        if magnet {
            input.source = format!("magnet:?xt=urn:btih:{}&dn=test", "bb".repeat(20));
        }
        queue.jobs.push(Job::new(&queue.root, input.clone(), &[])?);
        let target = queue.jobs[0].task.path.clone();
        fs::create_dir_all(&input.directory)?;
        fs::write(&target, b"existing")?;
        let task = recycle(queue).await?;
        assert!(verify_outputs(dir, &task)?.is_empty());
        assert_eq!(purge_outputs(dir, &task)?, 0);
        assert_eq!(fs::read(&target)?, b"existing");
        assert!(Path::new(&seed).is_file());
        // A lost or legacy manifest may not authorize an existing path.
        forget_archived(dir, std::slice::from_ref(&task.gid));
        assert!(purge_outputs(dir, &task).is_err());
        fs::remove_file(target)?;
        assert_eq!(purge_outputs(dir, &task)?, 0);
        queue = Queue::load(dir.join("bt"), Settings::default())?;
    }
    Ok(())
}

#[tokio::test]
async fn single_file_requires_the_removed_task_and_original_metadata() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let queue = running(dir, &torrent("a.txt"), None).await?;
    let hash = queue.jobs[0].hash.clone();
    let mut task = recycle(queue).await?;
    assert!(task.path.is_file());
    assert_eq!(
        verify_outputs(dir, &task)?,
        std::slice::from_ref(&task.path)
    );
    task.status = Status::Complete;
    assert!(purge_outputs(dir, &task).is_err());
    task.status = Status::Removed;
    let original = task.path.clone();
    task.path = PathBuf::from(&task.source);
    assert!(purge_outputs(dir, &task).is_err());
    task.path = original;
    let cache = dir
        .join("bt/recycled")
        .join(format!("{hash}.{}.torrent", task.gid));
    fs::write(&cache, torrent("other"))?;
    assert!(purge_outputs(dir, &task).is_err());
    fs::write(&cache, torrent("a.txt"))?;
    let manifest = cache.with_file_name(format!("{}.outputs.json", task.gid));
    let bytes = fs::read(&manifest)?;
    let mut altered: serde_json::Value = serde_json::from_slice(&bytes)?;
    altered["payload"]["files"]["outputs"]["files"]["0"] = serde_json::json!([1, 2, 3]);
    fs::write(&manifest, serde_json::to_vec(&altered)?)?;
    assert!(purge_outputs(dir, &task).is_err());
    fs::write(&manifest, &bytes)?;
    assert!(task.path.is_file());
    #[cfg(windows)]
    {
        assert_eq!(purge_outputs(dir, &task)?, 1);
        assert!(!task.path.exists());
        assert_eq!(purge_outputs(dir, &task)?, 0);
        assert!(manifest.is_file() && cache.is_file());
        forget_archived(dir, &[task.gid]);
        assert!(!manifest.exists() && !cache.exists());
    }
    assert_eq!(fs::read(task.source)?, torrent("a.txt"));
    Ok(())
}

#[tokio::test]
async fn completed_magnet_uses_its_verified_cache_after_the_marker_is_gone() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let root = dir.join("bt");
    let mut queue = Queue::load(root.clone(), Settings::default())?;
    let bytes = torrent("a.txt");
    let meta = Metadata::parse(&bytes)?;
    let mut input = request(dir, false)?;
    input.source = format!("magnet:?xt=urn:btih:{}&so=0", meta.hash);
    let mut job = Job::new(&root, input, &[])?;
    persist(&cache(&root, &job.task.gid), &bytes)?;
    // Seed a genuine exclusive creation. Let rqbit verify its complete
    // piece on resume, entirely from disk.
    let folder = meta.allocate(&job.directory, &job.task.gid)?;
    let path = meta.output(&folder);
    let mut outputs = metadata::Outputs::new(&folder)?;
    let mut file = fs::File::create_new(&path)?;
    outputs.created(0, path.clone(), &file)?;
    file.write_all(b"abc")?;
    drop(file);
    outputs.closed();
    job.outputs = Some(outputs);
    job.folder = Some(folder.clone());
    queue.jobs.push(job);
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            queue.tick().await?;
            let task = &queue.jobs[0].task;
            ensure!(task.status != Status::Error, "{}", task.error);
            if task.status == Status::Complete {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    drop(queue);
    assert_eq!(fs::read_dir(&folder)?.count(), 1);
    let task = recycle(Queue::load(root, Settings::default())?).await?;
    assert_eq!(verify_outputs(dir, &task)?, std::slice::from_ref(&path));
    #[cfg(windows)]
    {
        assert_eq!(purge_outputs(dir, &task)?, 1);
        assert_eq!(fs::read_dir(folder)?.count(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn unselected_and_user_added_files_are_outside_the_manifest() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let queue = running(dir, &multi_file(false), Some(vec![1])).await?;
    let folder = queue.jobs[0].task.path.clone();
    fs::write(folder.join("skip.bin"), b"my own")?;
    fs::create_dir(folder.join("extra"))?;
    fs::write(folder.join("extra/private.txt"), b"private")?;
    let task = recycle(queue).await?;
    assert_eq!(verify_outputs(dir, &task)?, [folder.join("b.txt")]);
    #[cfg(windows)]
    assert_eq!(purge_outputs(dir, &task)?, 1);
    assert_eq!(fs::read(folder.join("skip.bin"))?, b"my own");
    assert_eq!(fs::read(folder.join("extra/private.txt"))?, b"private");
    assert!(Path::new(&task.source).is_file());
    Ok(())
}

#[tokio::test]
async fn old_and_new_selections_survive_restart_and_preflight_together() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let mut queue = running(dir, &multi_file(false), Some(vec![0])).await?;
    let gid = queue.jobs[0].task.gid.clone();
    queue.select_files(&gid, Some(vec![1])).await?;
    queue.tick().await?;
    let (events, _rx) = channel();
    queue.apply(Command::Pause(vec![gid]), &events).await?;
    queue.tick().await?;
    drop(queue);
    let task = recycle(Queue::load(dir.join("bt"), Settings::default())?).await?;
    let first = task.path.join("skip.bin");
    let last = task.path.join("b.txt");
    assert_eq!(verify_outputs(dir, &task)?, [first.clone(), last.clone()]);
    let link = dir.join("outside");
    fs::hard_link(&last, &link)?;
    assert!(purge_outputs(dir, &task).is_err());
    assert!(first.exists() && last.exists() && link.exists());
    fs::remove_file(link)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = fs::File::options().read(true).share_mode(0).open(&last)?;
        assert!(purge_outputs(dir, &task).is_err());
        assert!(first.exists());
        drop(lock);
        assert_eq!(purge_outputs(dir, &task)?, 2);
        assert!(!first.exists() && !last.exists());
        assert!(task.path.is_dir());
    }
    Ok(())
}

#[tokio::test]
async fn unchanged_length_and_timestamp_cannot_authorize_a_replacement() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let task = recycle(running(dir, &multi_file(false), None).await?).await?;
    let first = task.path.join("skip.bin");
    let last = task.path.join("b.txt");
    let archived = dir.join("archived");
    let modified = fs::metadata(&last)?.modified()?;
    let data = fs::read(&last)?;
    fs::rename(&last, &archived)?;
    fs::write(&last, &data)?;
    fs::File::options()
        .write(true)
        .open(&last)?
        .set_modified(modified)?;
    assert!(purge_outputs(dir, &task).is_err());
    assert!(first.is_file() && last.is_file() && archived.is_file());
    fs::remove_file(&last)?;
    assert_eq!(verify_outputs(dir, &task)?, std::slice::from_ref(&first));
    #[cfg(windows)]
    {
        assert_eq!(purge_outputs(dir, &task)?, 1);
        assert!(!first.exists());
    }
    assert_eq!(fs::read(&archived)?, data);
    Ok(())
}

#[tokio::test]
async fn pause_or_recycle_cannot_refresh_an_edited_files_stamp() -> Result<()> {
    for edit_before_recycle in [true, false] {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let mut queue = running(dir, &torrent("a.txt"), None).await?;
        let gid = queue.jobs[0].task.gid.clone();
        let (events, _rx) = channel();
        queue.apply(Command::Pause(vec![gid]), &events).await?;
        let edit = |path: &Path| -> Result<()> {
            let file = fs::File::options().write(true).open(path)?;
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))?;
            Ok(())
        };
        if edit_before_recycle {
            edit(&queue.jobs[0].task.path)?;
        }
        let task = recycle(queue).await?;
        if !edit_before_recycle {
            edit(&task.path)?;
        }
        assert!(purge_outputs(dir, &task).is_err());
        assert!(task.path.is_file());
    }
    Ok(())
}

#[tokio::test]
async fn clean_exit_seals_outputs_but_an_interrupted_writer_is_not_adopted() -> Result<()> {
    for clean_exit in [true, false] {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let mut queue = running(dir, &torrent("a.txt"), None).await?;
        let root = queue.root.clone();
        let interrupted = fs::read(root.join("queue.json"))?;
        let (commands, rx) = channel();
        let (events, _rx) = channel();
        commands.send(Command::Shutdown)?;
        queue.process(&rx, &events).await?;
        drop(queue);
        if !clean_exit {
            // The last active snapshot has a file ID but no final stamp.
            fs::write(root.join("queue.json"), interrupted)?;
        }
        let mut queue = Queue::load(root, Settings::default())?;
        queue.tick().await?;
        let task = recycle(queue).await?;
        if clean_exit {
            assert_eq!(
                verify_outputs(dir, &task)?,
                std::slice::from_ref(&task.path)
            );
        } else {
            assert!(purge_outputs(dir, &task).is_err());
            assert!(task.path.is_file());
            fs::remove_file(&task.path)?;
            assert_eq!(purge_outputs(dir, &task)?, 0);
        }
    }
    Ok(())
}

#[tokio::test]
async fn nested_paths_reject_links_and_exclude_padding() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let mut bytes = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.txteed4:attr1:p6:lengthi16383e4:pathl4:.pad5:16383eed6:lengthi3e4:pathl3:dir5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces40:".to_vec();
    bytes.extend_from_slice(&[0; 40]);
    bytes.extend_from_slice(b"ee");
    let task = recycle(running(dir, &bytes, Some(vec![1])).await?).await?;
    let subdir = task.path.join("dir");
    let file = subdir.join("b.txt");
    let padding = task.path.join(".pad/16383");
    fs::create_dir(task.path.join(".pad"))?;
    fs::write(&padding, b"leave me")?;
    assert_eq!(verify_outputs(dir, &task)?, [file]);
    let moved = dir.join("moved");
    fs::rename(&subdir, &moved)?;
    #[cfg(windows)]
    match std::os::windows::fs::symlink_dir(&moved, &subdir) {
        Ok(()) => {
            assert!(purge_outputs(dir, &task).is_err());
            fs::remove_dir(&subdir)?;
        }
        Err(e) if e.raw_os_error() == Some(1314) => {} // No link privilege
        Err(e) => return Err(e.into()),
    }
    assert_eq!(purge_outputs(dir, &task)?, 0);
    fs::rename(&moved, &subdir)?;
    #[cfg(windows)]
    assert_eq!(purge_outputs(dir, &task)?, 1);
    assert!(subdir.is_dir());
    assert_eq!(fs::read(padding)?, b"leave me");
    Ok(())
}
