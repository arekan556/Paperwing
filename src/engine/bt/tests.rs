use super::*;
use std::sync::mpsc::channel;
mod discovery;
mod metadata_reuse;
mod recycle;
mod reselect;

const ABC: &[u8] = &[
    0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c,
    0x9c, 0xd0, 0xd8, 0x9d,
];

fn torrent(name: &str) -> Vec<u8> {
    let mut data = format!(
        "d4:infod6:lengthi3e4:name{}:{name}12:piece lengthi16384e6:pieces20:",
        name.len()
    )
    .into_bytes();
    // The single piece is the ASCII string "abc".
    data.extend_from_slice(ABC);
    data.extend_from_slice(b"ee");
    data
}

fn multi_file(shared_piece: bool) -> Vec<u8> {
    let (skip_size, keep_size, hashes) = if shared_piece {
        (1, 2, 20)
    } else {
        (16384, 3, 40)
    };
    let mut bytes = format!(
        "d4:infod5:filesld6:lengthi{skip_size}e4:pathl8:skip.bineed6:lengthi{keep_size}e4:pathl5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces{hashes}:"
    ).into_bytes();
    if !shared_piece {
        // SHA-1 for a full 16 KiB unselected piece.
        bytes.extend_from_slice(&[
            0x89, 0x72, 0x56, 0xb6, 0x70, 0x9e, 0x1a, 0x4d, 0xa9, 0xda, 0xba, 0x92, 0xb6, 0xbd,
            0xe3, 0x9c, 0xcf, 0xcc, 0xd8, 0xc1,
        ]);
    }
    bytes.extend_from_slice(ABC);
    bytes.extend_from_slice(b"ee");
    bytes
}

#[test]
fn selection_matches_inspection_order_and_invalid_indices_never_expand() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut input = request(root.path(), true)?;
    fs::write(&input.source, multi_file(false))?;
    assert_eq!(
        inspect(Path::new(&input.source))?,
        vec![("skip.bin".to_string(), 16_384), ("b.txt".to_string(), 3)]
    );
    for ids in [vec![], vec![1, 1], vec![0, 2], vec![usize::MAX]] {
        input.files = Some(ids);
        assert!(Job::new(root.path(), input.clone(), &[]).is_err());
    }
    input.files = None;
    let all = Job::new(root.path(), input.clone(), &[])?;
    assert_eq!(all.task.total, 16_387);
    assert!(all.files.is_none());
    input.files = Some(vec![1]);
    let chosen = Job::new(root.path(), input, &[])?;
    assert_eq!(chosen.task.total, 3);
    assert_eq!(chosen.files, Some(vec![1]));
    Ok(())
}

#[test]
fn hybrid_padding_is_hidden_without_shifting_the_selected_wire_index() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut input = request(root.path(), true)?;
    // Pad the first file to a full piece, as v1/v2 hybrid torrents do.
    let mut bytes = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.txteed4:attr1:p6:lengthi16383e4:pathl4:.pad5:16383eed6:lengthi3e4:pathl5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces40:".to_vec();
    bytes.extend_from_slice(&[0u8; 20]);
    bytes.extend_from_slice(ABC);
    bytes.extend_from_slice(b"ee");
    fs::write(&input.source, bytes)?;
    assert_eq!(
        inspect(Path::new(&input.source))?,
        vec![("a.txt".to_string(), 1), ("b.txt".to_string(), 3)]
    );
    input.files = Some(vec![1]);
    let job = Job::new(root.path(), input, &[])?;
    assert_eq!(job.files, Some(vec![2]));
    assert_eq!(job.task.total, 3);
    Ok(())
}

#[test]
fn bounded_magnet_selection_rejects_overlap_empty_sets_and_unchecked_ranges() -> Result<()> {
    let url = format!("magnet:?xt=urn:btih:{}", "ac".repeat(20));
    assert_eq!(
        metadata::magnet(&format!("{url}&so=4%2C0-2"))?.2,
        Some(vec![0, 1, 2, 4])
    );
    for selected in [
        "",
        "1-0",
        "0-4096",
        "1,1",
        "2,1-4",
        "1,,4",
        "-1",
        "0&so=1",
        "65536",
        "0-18446744073709551615",
    ] {
        assert!(
            metadata::magnet(&format!("{url}&so={selected}")).is_err(),
            "{selected}"
        );
    }
    assert!(metadata::magnet(&format!("{url}&SO=1")).is_err());
    assert!(
        metadata::magnet(&format!(
            "{url}&tr=https://user:secret@invalid.example/announce"
        ))
        .is_err()
    );
    let meta = Metadata::parse(&multi_file(false))?;
    assert!(meta.selected_size(Some(&[2])).is_err());
    Ok(())
}

#[test]
fn legacy_queue_entries_without_a_selection_keep_the_default_all_files_mode() -> Result<()> {
    let root = tempfile::tempdir()?;
    let input = request(root.path(), true)?;
    fs::write(&input.source, multi_file(false))?;
    let job = Job::new(root.path(), input, &[])?;
    let mut saved = serde_json::to_value(&job)?;
    saved.as_object_mut().expect("saved job").remove("files");
    let restored: Job = serde_json::from_value(saved)?;
    assert!(restored.files.is_none());
    assert_eq!(restored.task.total, 16_387);
    restored.validate_retry(root.path())?;
    // The same missing field must not silently expand an existing partial
    // task into a much larger "download all" request.
    let mut damaged = restored;
    damaged.task.total = 3;
    assert!(damaged.validate_retry(root.path()).is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_files_restart_without_recreating_or_opening_unselected_paths() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("bt");
    let mut input = request(root.path(), false)?;
    fs::write(&input.source, multi_file(false))?;
    input.files = Some(vec![1]);
    let mut queue = Queue::load(profile.clone(), Settings::default())?;
    let (events, rx) = channel();
    queue
        .apply(Command::Add(vec![input.clone()]), &events)
        .await?;
    let Event::Added(ids) = rx.try_recv()? else {
        anyhow::bail!("missing ACK")
    };
    queue.tick().await?;
    let folder = queue.jobs[0].task.path.clone();
    assert!(folder.join("b.txt").is_file());
    assert!(!folder.join("skip.bin").exists());
    queue.apply(Command::Pause(ids.clone()), &events).await?;
    queue.tick().await?;
    drop(queue);
    fs::remove_file(input.source)?;
    fs::write(folder.join("b.txt"), b"abc")?;
    let mut queue = Queue::load(profile, Settings::default())?;
    assert_eq!(queue.jobs[0].files, Some(vec![1]));
    queue.apply(Command::Resume(ids), &events).await?;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            queue.tick().await?;
            let task = &queue.jobs[0].task;
            ensure!(task.status != Status::Error, "{}", task.error);
            if task.status == Status::Complete {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert_eq!(queue.jobs[0].task.done, 3);
    assert_eq!(queue.jobs[0].task.total, 3);
    assert_eq!(fs::read(folder.join("b.txt"))?, b"abc");
    assert!(!folder.join("skip.bin").exists());
    Ok(())
}

fn request(root: &Path, paused: bool) -> Result<Submission> {
    named_request(root, "a.txt", paused)
}

fn named_request(root: &Path, name: &str, paused: bool) -> Result<Submission> {
    let file = root.join(format!("{name}.torrent"));
    fs::write(&file, torrent(name))?;
    Ok(Submission {
        source: file.to_string_lossy().into_owned(),
        directory: root.join("下载"),
        filename: None,
        files: None,
        paused,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disk_space_failure_keeps_the_selected_torrent_and_retries_the_same_job() -> Result<()> {
    use crate::engine::disk::TEST_FREE;
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let mut queue = Queue::load(profile.clone(), Settings::default())?;
    let mut input = request(root.path(), false)?;
    fs::write(&input.source, multi_file(false))?;
    input.files = Some(vec![1]); // 3 bytes selected out of 16,387
    let job = Job::new(&profile, input.clone(), &[])?;
    let gid = job.task.gid.clone();
    queue.jobs.push(job);
    TEST_FREE.scope(Some(2), queue.tick()).await?;
    let failed = &queue.jobs[0];
    assert_eq!(failed.task.status, Status::Error);
    assert!(failed.task.error.contains("空间不足") && failed.task.error.contains("3 B"));
    assert!(failed.folder.is_none() && failed.live.is_none());
    assert!(!input.directory.exists());
    assert_eq!(fs::read(cache(&profile, &gid))?, multi_file(false));
    drop(queue);

    let mut queue = Queue::load(profile, Settings::default())?;
    let (events, _rx) = channel();
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    TEST_FREE.scope(Some(3), queue.tick()).await?;
    assert_eq!(queue.jobs[0].task.gid, gid);
    assert_eq!(queue.jobs[0].task.status, Status::Active);
    let folder = queue.jobs[0].task.path.clone();
    queue
        .apply(Command::Pause(vec![gid.clone()]), &events)
        .await?;
    fs::write(folder.join("b.txt"), b"ab")?;
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    TEST_FREE.scope(Some(0), queue.tick()).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Error);
    assert!(queue.jobs[0].task.error.contains("1 B"));
    assert_eq!(fs::read(folder.join("b.txt"))?, b"ab");
    assert!(!folder.join("skip.bin").exists());
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    TEST_FREE.scope(Some(1), queue.tick()).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Active);
    queue.apply(Command::Pause(vec![gid]), &events).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disk_space_for_a_magnet_uses_the_verified_selection_instead_of_xl() -> Result<()> {
    use crate::engine::disk::TEST_FREE;
    let root = tempfile::tempdir()?;
    let bytes = multi_file(false);
    let hash = Metadata::parse(&bytes)?.hash;
    let mut input = request(root.path(), false)?;
    input.source = format!("magnet:?xt=urn:btih:{hash}&so=1&xl=1");
    let mut job = Job::new(root.path(), input, &[])?;
    assert_eq!(job.task.total, 0);
    let session = Session::new_with_opts(root.path().to_owned(), session_options(false)).await?;
    let error = TEST_FREE
        .scope(Some(2), job.start_bytes(&session, bytes, vec![]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("3 B"), "{error}");
    assert_eq!(job.task.total, 3);
    assert_eq!(job.task.name, "pack");
    assert_eq!(session.with_torrents(|jobs| jobs.count()), 0);
    assert!(!job.directory.exists());
    session.cancellation_token().cancel();
    Ok(())
}

#[test]
fn failed_starts_cannot_strand_the_next_waiting_torrent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("bt");
    let settings = Settings {
        concurrent: 1,
        ..Settings::default()
    };
    let mut queue = Queue::load(profile.clone(), settings.clone())?;
    for name in ["missing.txt", "replaced.txt", "ready.txt", "waiting.txt"] {
        let request = named_request(root.path(), name, false)?;
        queue.jobs.push(Job::new(&profile, request, &queue.jobs)?);
    }
    fs::remove_file(cache(&profile, &queue.jobs[0].task.gid))?;
    // The second task fails later, after parsing metadata, because this
    // existing directory does not belong to the task.
    let foreign = queue.jobs[1].directory.join("replaced");
    fs::create_dir_all(&foreign)?;
    let untouched = foreign.join("replaced.txt");
    fs::write(&untouched, b"xyz")?;
    queue.jobs[1].folder = Some(foreign);
    queue.save()?;
    drop(queue);

    let (commands, input) = channel();
    let (events, output) = channel();
    let worker = std::thread::spawn(move || run(profile, settings, input, events));
    // Send no wake-up commands. The first scheduling pass must fill the only
    // slot, even though the first two jobs cannot start.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let result = loop {
        match output.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(Event::Ready(_)) => {}
            Ok(Event::Snapshot(tasks)) if tasks.iter().all(|job| job.status == Status::Waiting) => {
            }
            Ok(Event::Snapshot(tasks)) => break Ok(tasks),
            event => break Err(anyhow::anyhow!("missing scheduling result: {event:?}")),
        }
    };
    let _ = commands.send(Command::Shutdown);
    worker.join().expect("BT worker");
    let tasks = result?;
    assert_eq!(
        tasks.iter().map(|task| task.status).collect::<Vec<_>>(),
        [
            Status::Error,
            Status::Error,
            Status::Active,
            Status::Waiting
        ]
    );
    assert_eq!(tasks[2].name, "ready.txt");
    assert_eq!(fs::read(untouched)?, b"xyz");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reducing_concurrency_requeues_transfers_and_cancels_magnet_discovery() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("bt");
    let mut settings = Settings {
        concurrent: 3,
        ..Settings::default()
    };
    let mut queue = Queue::load(profile.clone(), settings.clone())?;
    let (events, input) = channel();
    let batch = vec![
        request(root.path(), false)?,
        named_request(root.path(), "b.txt", false)?,
    ];
    queue.apply(Command::Add(batch), &events).await?;
    assert!(matches!(input.try_recv()?, Event::Added(ids) if ids.len() == 2));
    queue.tick().await?;
    let active_count = |queue: &Queue| {
        queue
            .session
            .as_ref()
            .expect("session")
            .with_torrents(|entries| entries.count())
    };
    assert_eq!(active_count(&queue), 2);
    let original = queue.jobs[1].task.clone();
    let mut magnet = named_request(root.path(), "c.txt", false)?;
    magnet.source = format!("magnet:?xt=urn:btih:{}", "ab".repeat(20));
    let mut discovery = Job::new(&profile, magnet, &queue.jobs)?;
    let handle = tokio::spawn(std::future::pending());
    let cancel = handle.abort_handle();
    discovery.live = Some(Live::Resolving(handle));
    discovery.set_status(Status::Active);
    queue.jobs.push(discovery);

    settings.concurrent = 1;
    queue
        .apply(Command::Configure(settings.clone()), &events)
        .await?;
    assert!(matches!(input.try_recv()?, Event::Configured(actual) if actual == settings));
    assert!(cancel.is_finished());
    assert_eq!(active_count(&queue), 1);
    assert!(queue.jobs[0].live.is_some());
    for job in &queue.jobs[1..] {
        assert!(job.live.is_none());
        assert_eq!(job.task.status, Status::Waiting);
    }
    // Inspect the persisted statuses directly, as Queue::load also converts
    // interrupted Active jobs into Waiting jobs.
    let saved: Saved<Vec<Job>> = serde_json::from_slice(&fs::read(profile.join("queue.json"))?)?;
    assert_eq!(saved.jobs[0].task.status, Status::Active);
    assert_eq!(saved.jobs[1].task.status, Status::Waiting);
    assert_eq!(saved.jobs[2].task.status, Status::Waiting);
    assert_eq!(saved.jobs[1].task.path, original.path);
    queue.tick().await?;
    assert_eq!(active_count(&queue), 1);

    settings.concurrent = 2;
    queue.apply(Command::Configure(settings), &events).await?;
    queue.tick().await?;
    assert_eq!(active_count(&queue), 2);
    assert_eq!(queue.jobs[1].task.status, Status::Active);
    assert_eq!(queue.jobs[1].task.gid, original.gid);
    assert_eq!(queue.jobs[1].task.path, original.path);
    assert_eq!(queue.jobs[2].task.status, Status::Waiting);
    let ids = queue.jobs.iter().map(|job| job.task.gid.clone()).collect();
    queue.apply(Command::Pause(ids), &events).await?;
    queue.tick().await?;
    assert!(queue.session.is_none());
    Ok(())
}

#[test]
fn resume_refuses_substituted_directory_and_future_queues_are_preserved() -> Result<()> {
    let root = tempfile::tempdir()?;
    let input = request(root.path(), true)?;
    let job = Job::new(root.path(), input, &[])?;
    let metadata = Metadata::parse(&torrent("a.txt"))?;
    let folder = metadata.allocate(&job.directory, &job.task.gid)?;
    metadata.check_resume(&folder, &job.task.gid, None)?;
    fs::rename(&folder, root.path().join("old"))?;
    fs::create_dir(&folder)?;
    fs::write(folder.join("a.txt"), b"other data")?;
    assert!(metadata.check_resume(&folder, &job.task.gid, None).is_err());
    assert_eq!(fs::read(folder.join("a.txt"))?, b"other data");
    let path = root.path().join("queue.json");
    let newer = br#"{"version":999,"jobs":[]}"#;
    fs::write(&path, newer)?;
    assert!(Queue::load(root.path().to_owned(), Settings::default()).is_err());
    assert_eq!(fs::read(path)?, newer);
    Ok(())
}

#[test]
fn invalid_metainfo_and_unsupported_magnets_are_rejected_before_network_access() {
    assert!(Metadata::parse(b"not a torrent").is_err());
    for name in ["../a", "..", "CON", "d:stream", "", "a/b"] {
        assert!(Metadata::parse(&torrent(name)).is_err(), "{name}");
    }
    let v2 = format!("magnet:?xt=urn:btmh:1220{}", "ab".repeat(32));
    assert!(metadata::magnet(&v2).is_err());
    let v1 = format!("magnet:?xt=urn:btih:{}", "cd".repeat(20));
    assert!(metadata::magnet(&format!("{v1}&so=1-9999999999")).is_err());
    assert!(metadata::magnet(&v1).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_and_resume_use_cached_metadata_and_never_replace_other_downloads() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let first = request(root.path(), true)?;
    let other = first.directory.join("a/a.txt");
    fs::create_dir_all(other.parent().expect("parent"))?;
    fs::write(&other, b"preserve me")?;
    let mut queue = Queue::load(profile.clone(), Settings::default())?;
    let (events, input) = channel();
    queue
        .apply(Command::Add(vec![first.clone(), first.clone()]), &events)
        .await?;
    assert!(matches!(input.try_recv()?, Event::Error(_)));
    let Event::Added(ids) = input.try_recv()? else {
        anyhow::bail!("missing ACK")
    };
    assert_eq!(ids.len(), 1);
    queue.tick().await?;
    assert!(queue.session.is_none());
    fs::remove_file(first.source)?;
    queue.apply(Command::Resume(ids.clone()), &events).await?;
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Active);
    let target = queue.jobs[0].task.path.clone();
    assert_ne!(target, other);
    queue.apply(Command::Pause(ids.clone()), &events).await?;
    queue.tick().await?;
    drop(queue);
    let mut queue = Queue::load(profile, Settings::default())?;
    assert_eq!(queue.jobs[0].task.status, Status::Paused);
    fs::write(&target, b"abc")?;
    queue.apply(Command::Resume(ids.clone()), &events).await?;
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            queue.tick().await?;
            let task = &queue.jobs[0].task;
            ensure!(task.status != Status::Error, "{}", task.error);
            if task.status == Status::Complete {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert!(queue.session.is_none());
    assert_eq!(queue.jobs[0].task.done, 3);
    queue.apply(Command::Remove(ids.clone()), &events).await?;
    assert!(matches!(input.try_recv()?, Event::Removed(removed) if removed == ids));
    assert_eq!(fs::read(target)?, b"abc");
    assert_eq!(fs::read(other)?, b"preserve me");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_reuses_verified_files_and_original_identity_after_an_engine_error() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("bt");
    let mut queue = Queue::load(profile.clone(), Settings::default())?;
    let (events, input) = channel();
    let first = request(root.path(), false)?;
    queue
        .apply(Command::Add(vec![first.clone()]), &events)
        .await?;
    let Event::Added(ids) = input.try_recv()? else {
        anyhow::bail!("missing ACK")
    };
    queue.tick().await?;
    let target = queue.jobs[0].task.path.clone();
    queue.apply(Command::Pause(ids.clone()), &events).await?;
    queue.tick().await?;
    fs::write(&target, b"abc")?;

    // The cache was replaced between pausing and starting the next transfer.
    // Never let the new metadata write to the old torrent's directory.
    let cached = cache(&profile, &ids[0]);
    fs::write(&cached, torrent("other.txt"))?;
    queue.apply(Command::Resume(ids.clone()), &events).await?;
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Error);
    assert!(!queue.jobs[0].task.error.is_empty());
    assert!(!target.with_file_name("other.txt").exists());
    assert_eq!(fs::read(&target)?, b"abc");
    drop(queue);

    let mut queue = Queue::load(profile.clone(), Settings::default())?;
    let failed = queue.jobs[0].task.clone();
    queue.apply(Command::Resume(ids.clone()), &events).await?;
    assert!(matches!(input.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, failed);
    fs::remove_file(&cached)?;
    queue
        .apply(
            Command::Resume(vec![ids[0].clone(), ids[0].clone()]),
            &events,
        )
        .await?;
    assert_eq!(queue.jobs.len(), 1);
    let retried = &queue.jobs[0].task;
    assert_eq!(retried.status, Status::Waiting);
    assert!(retried.error.is_empty());
    assert_eq!(retried.gid, ids[0]);
    assert_eq!(retried.path, target);
    assert_eq!(retried.created, failed.created);
    assert_eq!(fs::read(&cached)?, fs::read(&first.source)?);
    drop(queue);

    let mut queue = Queue::load(profile, Settings::default())?;
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            queue.tick().await?;
            let task = &queue.jobs[0].task;
            ensure!(task.status != Status::Error, "{}", task.error);
            if task.status == Status::Complete {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert_eq!(queue.jobs[0].task.path, target);
    assert_eq!(fs::read(&target)?, b"abc");
    assert_eq!(fs::read_dir(first.directory)?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn retry_refuses_competing_hashes_and_changed_destinations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut queue = Queue::load(root.path().join("bt"), Settings::default())?;
    let (events, input) = channel();
    let source = request(root.path(), true)?;
    let mut failed = Job::new(&queue.root, source.clone(), &[])?;
    let gid = failed.task.gid.clone();
    failed.set_status(Status::Error);
    failed.task.error = "interrupted".to_owned();
    let meta = Metadata::parse(&torrent("a.txt"))?;
    let folder = meta.allocate(&failed.directory, &gid)?;
    let target = meta.output(&folder);
    failed.folder = Some(folder.clone());
    failed.task.path = target.clone();
    queue.jobs.push(failed);
    queue.apply(Command::Add(vec![source]), &events).await?;
    let Event::Added(other) = input.try_recv()? else {
        anyhow::bail!("missing ACK")
    };
    let original = queue.jobs[0].task.clone();
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    assert!(matches!(input.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, original);
    assert_eq!(queue.jobs[1].task.status, Status::Paused);
    queue.apply(Command::Remove(other), &events).await?;
    assert!(matches!(input.try_recv()?, Event::Removed(_)));
    fs::write(&target, b"an unrelated larger file")?;
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    assert!(matches!(input.try_recv()?, Event::Error(_)));
    assert_eq!(fs::read(&target)?, b"an unrelated larger file");
    fs::rename(&folder, root.path().join("old"))?;
    fs::create_dir(&folder)?;
    fs::write(&target, b"abc")?;
    queue.apply(Command::Resume(vec![gid]), &events).await?;
    assert!(matches!(input.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, original);
    assert_eq!(fs::read(&target)?, b"abc");
    Ok(())
}

#[tokio::test]
async fn low_rate_never_rejects_a_full_peer_block() -> Result<()> {
    use librqbit::limits::Limits;
    let block = NonZeroU32::new(BT_MIN_RATE).context("invalid block size")?;
    let limits = Limits::new(LimitsConfig {
        upload_bps: limit(1024),
        download_bps: limit(1),
    });
    limits.prepare_for_download(block).await?;
    limits.prepare_for_upload(block).await?;
    assert_eq!(limit(0), None);
    assert_eq!(limit(512 * 1024), NonZeroU32::new(512 * 1024));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn magnet_resolution_honours_the_configured_deadline() {
    for timeout_s in [15, Settings::default().extra.network.magnet_timeout_s, 900] {
        let start = tokio::time::Instant::now();
        let Err(error) = resolve_metadata(std::future::pending(), timeout_s).await else {
            panic!("idle discovery must time out");
        };
        assert!(error.to_string().contains(&format!("{timeout_s} 秒")));
        let deadline = Duration::from_secs(timeout_s);
        // Tokio rounds deadlines to its millisecond timer granularity.
        assert!((deadline..=deadline + Duration::from_millis(1)).contains(&start.elapsed()));
    }
    let Err(error) = resolve_metadata(async { anyhow::bail!("invalid magnet") }, 20).await else {
        panic!("expected discovery error");
    };
    assert_eq!(error.to_string(), "invalid magnet");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolver_handoff_does_not_wait_for_progress_tick_or_delay_commands() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut queue = Queue::load(root.path().join("bt"), Settings::default())?;
    queue.session = Some(Session::new_with_opts(queue.root.clone(), session_options(false)).await?);
    let mut input = request(root.path(), false)?;
    input.source = format!("magnet:?xt=urn:btih:{}", "ab".repeat(20));
    let mut job = Job::new(&queue.root, input, &[])?;
    job.set_status(Status::Active);
    let (finish, ready) = tokio::sync::oneshot::channel();
    let resolver = tokio::spawn(async move {
        ready.await?;
        tokio::time::sleep(Duration::from_millis(2)).await;
        anyhow::bail!("simulated resolver result")
    });
    let completed = resolver.abort_handle();
    job.live = Some(Live::Resolving(resolver));
    queue.jobs.push(job);
    let (tx, rx) = channel();
    tx.send(Command::Restart)?;
    assert!(matches!(queue.wait_for_command(&rx), Ok(Command::Restart)));
    assert!(!completed.is_finished());
    let start = Instant::now();
    finish.send(()).expect("resolver still active");
    assert!(matches!(
        queue.wait_for_command(&rx),
        Err(RecvTimeoutError::Timeout)
    ));
    let elapsed = start.elapsed();
    assert!(completed.is_finished());
    assert!(
        elapsed < PROGRESS_INTERVAL,
        "resolver wake took {elapsed:?}"
    );
    eprintln!("BT resolver handoff including the simulated 2 ms delay in {elapsed:?}");
    tx.send(Command::Shutdown)?;
    assert!(matches!(queue.wait_for_command(&rx), Ok(Command::Shutdown)));
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Error);
    assert!(queue.session.is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_switches_during_a_transfer_and_reapplies_after_idle() -> Result<()> {
    use chrono::Timelike;
    use futures_util::FutureExt;
    let root = tempfile::tempdir()?;
    let mut settings = Settings {
        download_limit: 256 * 1024,
        upload_limit: 16 * 1024,
        ..Settings::default()
    };
    let now = (chrono::Local::now().num_seconds_from_midnight() / 60) as u16;
    let schedule = &mut settings.extra.schedule;
    schedule.enabled = true;
    schedule.start_minute = (now + 120) % 1440;
    schedule.end_minute = (now + 240) % 1440;
    schedule.download_limit = 64 * 1024;
    let mut queue = Queue::load(root.path().join("bt"), settings)?;
    let (events, input) = channel();
    queue
        .apply(Command::Add(vec![request(root.path(), false)?]), &events)
        .await?;
    let Event::Added(ids) = input.try_recv()? else {
        anyhow::bail!("missing ACK")
    };
    queue.tick().await?;
    let session = queue.session.clone().context("missing BT session")?;
    assert_eq!(queue.applied_limits.download_bps, limit(256 * 1024));
    assert_eq!(queue.applied_limits.upload_bps, limit(16 * 1024));

    // Move the window across local time without sending Configure. The
    // regular scheduling tick must apply it to the existing live session.
    queue.settings.extra.schedule.start_minute = (now + 1320) % 1440;
    queue.tick().await?;
    assert_eq!(queue.applied_limits.download_bps, limit(64 * 1024));
    assert!(Arc::ptr_eq(
        &session,
        queue.session.as_ref().context("live session")?
    ));
    let upload = NonZeroU32::new(16 * 1024).unwrap();
    let download = NonZeroU32::new(64 * 1024).unwrap();
    session.ratelimits.prepare_for_upload(upload).await?;
    session.ratelimits.prepare_for_download(download).await?;
    queue.apply_limits();
    assert!(
        session
            .ratelimits
            .prepare_for_download(download)
            .now_or_never()
            .is_none()
    );
    queue.settings.extra.schedule.end_minute = (now + 1380) % 1440;
    queue.apply_limits();
    assert_eq!(queue.applied_limits.download_bps, limit(256 * 1024));
    assert!(
        session
            .ratelimits
            .prepare_for_upload(upload)
            .now_or_never()
            .is_none()
    );

    queue.apply(Command::Pause(ids.clone()), &events).await?;
    queue.tick().await?;
    assert!(queue.session.is_none());
    assert_eq!(queue.applied_limits, LimitsConfig::default());
    queue.apply(Command::Resume(ids.clone()), &events).await?;
    queue.tick().await?;
    assert_eq!(queue.applied_limits.download_bps, limit(256 * 1024));
    assert_eq!(queue.applied_limits.upload_bps, limit(16 * 1024));
    queue.apply(Command::Pause(ids), &events).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_magnet_metadata_piece_verification_and_no_seeding() -> Result<()> {
    loopback(torrent("a.txt"), 0, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magnet_selection_verifies_a_shared_piece_but_only_stores_requested_bytes() -> Result<()> {
    loopback(multi_file(true), 0, Some(b"bc")).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magnet_selection_requests_only_the_second_piece_when_files_are_aligned() -> Result<()> {
    loopback(multi_file(false), 1, Some(b"abc")).await
}

async fn loopback(bytes: Vec<u8>, piece: u8, selected: Option<&[u8]>) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = tempfile::tempdir()?;
    let hash = Metadata::parse(&bytes)?.hash;
    let mut input = request(root.path(), false)?;
    input.source = format!("magnet:?xt=urn:btih:{hash}");
    if selected.is_some() {
        input.source.push_str("&so=1");
    }
    let mut job = Job::new(root.path(), input, &[])?;
    let session = Session::new_with_opts(
        root.path().to_owned(),
        SessionOptions {
            disable_upload: true,
            ..session_options(false)
        },
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let peer = tokio::spawn(async move {
        // Serve BEP 9 metadata using a loopback peer, with no DHT or tracker.
        let info = &bytes[7..bytes.len() - 1];
        let (mut discovery, _) = listener.accept().await?;
        let mut handshake = [0u8; 68];
        discovery.read_exact(&mut handshake).await?;
        handshake[20..28].fill(0);
        handshake[25] = 0x10;
        handshake[48..].fill(0x42);
        discovery.write_all(&handshake).await?;
        let hello = format!("d1:md11:ut_metadatai3ee13:metadata_sizei{}ee", info.len());
        discovery.write_u32(hello.len() as u32 + 2).await?;
        discovery.write_all(&[20, 0]).await?;
        discovery.write_all(hello.as_bytes()).await?;
        loop {
            let n = discovery.read_u32().await? as usize;
            ensure!(n <= 4096);
            let mut msg = vec![0u8; n];
            discovery.read_exact(&mut msg).await?;
            if msg.starts_with(&[20, 3]) {
                let reply = format!("d8:msg_typei1e5:piecei0e10:total_sizei{}ee", info.len());
                discovery
                    .write_u32((reply.len() + 2 + info.len()) as u32)
                    .await?;
                discovery.write_all(&[20, 3]).await?;
                discovery.write_all(reply.as_bytes()).await?;
                discovery.write_all(info).await?;
                break;
            }
        }
        // Metadata discovery returns this peer to the actual download session.
        let (mut stream, _) = listener.accept().await?;
        let mut handshake = [0u8; 68];
        stream.read_exact(&mut handshake).await?;
        handshake[20..28].fill(0);
        handshake[25] = 0x10;
        handshake[48..].fill(0x42);
        stream.write_all(&handshake).await?;
        let length = stream.read_u32().await? as usize;
        ensure!((2..=4096).contains(&length));
        let mut ext = vec![0u8; length];
        stream.read_exact(&mut ext).await?;
        ensure!(ext.starts_with(&[20, 0]));
        ensure!(
            ext.windows(b"ut_metadatai0e".len())
                .any(|w| w == b"ut_metadatai0e"),
            "download-only session offered metainfo"
        );
        ensure!(
            !ext.windows(b"metadata_size".len())
                .any(|w| w == b"metadata_size")
        );
        stream.write_u32(9).await?;
        stream.write_all(b"\x14\0d1:mdee").await?;
        // Advertise every piece, including the large unselected first one
        // in the aligned fixture. Only the requested range may be fetched.
        let bitfield = if piece == 0 { 128 } else { 192 };
        stream
            .write_all(&[0, 0, 0, 2, 5, bitfield, 0, 0, 0, 1, 1])
            .await?;
        loop {
            let n = stream.read_u32().await? as usize;
            ensure!(n <= 4096);
            let mut msg = vec![0u8; n];
            stream.read_exact(&mut msg).await?;
            if msg.first() == Some(&6) {
                ensure!(msg == [6, 0, 0, 0, piece, 0, 0, 0, 0, 0, 0, 0, 3]);
                stream
                    .write_all(&[0, 0, 0, 12, 7, 0, 0, 0, piece, 0, 0, 0, 0, b'a', b'b', b'c'])
                    .await?;
                return Ok::<_, anyhow::Error>(());
            }
        }
    });
    job.live = Some(Live::Resolving(tokio::spawn(resolve(
        session.clone(),
        job.task.source.clone(),
        vec![addr],
        Settings::default().extra.network.magnet_timeout_s,
    ))));
    tokio::time::timeout(Duration::from_secs(8), async {
        while job.task.status != Status::Complete {
            job.poll(root.path(), &session).await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        peer.await??;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(job.task.status, Status::Complete);
    assert!(job.live.is_none());
    assert_eq!(
        Metadata::parse(&fs::read(cache(root.path(), &job.task.gid))?)?.hash,
        hash
    );
    if let Some(expected) = selected {
        assert_eq!(job.task.done, expected.len() as u64);
        assert_eq!(job.task.total, expected.len() as u64);
        assert_eq!(fs::read(job.task.path.join("b.txt"))?, expected);
        assert!(!job.task.path.join("skip.bin").exists());
    } else {
        assert_eq!(fs::read(&job.task.path)?, b"abc");
    }
    assert_eq!(session.with_torrents(|jobs| jobs.count()), 0);
    session.cancellation_token().cancel();
    Ok(())
}
