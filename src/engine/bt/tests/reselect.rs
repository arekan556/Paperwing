use super::*;

fn queued(profile: &Path, paused: bool) -> Result<Queue> {
    let mut input = request(profile, paused)?;
    fs::write(&input.source, multi_file(false))?;
    input.files = Some(vec![1]);
    let mut queue = Queue::load(profile.join("bt"), Settings::default())?;
    queue.jobs.push(Job::new(&queue.root, input, &[])?);
    queue.save()?;
    Ok(queue)
}

fn choose(task: &Task, files: Option<Vec<usize>>) -> Command {
    Command::SelectFiles {
        gid: task.gid.clone(),
        files,
    }
}

async fn finish(queue: &mut Queue) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            queue.tick().await?;
            let job = &queue.jobs[0];
            ensure!(job.task.status != Status::Error, "{}", job.task.error);
            if job.task.status == Status::Complete {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn paused_selection_changes_the_existing_job_and_survives_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), true)?;
    let task = queue.jobs[0].task.clone();
    let (events, rx) = channel();
    queue.apply(choose(&task, Some(vec![0])), &events).await?;
    let latest = Queue::load(queue.root.clone(), Settings::default())?;
    assert_eq!(latest.jobs.len(), 1);
    let job = &latest.jobs[0];
    assert_eq!(job.files, Some(vec![0]));
    assert_eq!(job.task.gid, task.gid);
    assert_eq!(job.task.total, 16384);
    assert_eq!(job.task.status, Status::Paused);
    assert!(!job.directory.exists());
    assert!(rx.try_recv().is_err());
    Ok(())
}

#[test]
fn picker_reads_the_original_indices_without_touching_payload_or_cache() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let queue = queued(dir.path(), true)?;
    let job = &queue.jobs[0];
    let cached = cache(&queue.root, &job.task.gid);
    fs::remove_file(&cached)?;
    assert_eq!(
        selection_for_task(dir.path(), &job.task)?,
        vec![
            (0, "skip.bin".into(), 16384, false),
            (1, "b.txt".into(), 3, true)
        ]
    );
    assert!(!cached.exists() && !job.directory.exists());
    fs::write(&job.task.source, torrent("unrelated.bin"))?;
    assert!(selection_for_task(dir.path(), &job.task).is_err());
    Ok(())
}

#[tokio::test]
async fn magnet_reselection_replaces_or_removes_only_so_and_keeps_padding_hidden() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    let mut bytes = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.txteed4:attr1:p6:lengthi16383e4:pathl4:.pad5:16383eed6:lengthi3e4:pathl5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces40:".to_vec();
    bytes.extend_from_slice(&[0u8; 20]);
    bytes.extend_from_slice(ABC);
    bytes.extend_from_slice(b"ee");
    let hash = Metadata::parse(&bytes)?.hash;
    let mut input = request(dir.path(), true)?;
    let base = format!(
        "magnet:?xt=urn:btih:{hash}&dn=pack%20name&tr=https%3a%2f%2fa.example%2fannounce%3fx%3d1%26so%3d42"
    );
    input.source = format!("{base}&so=0#frag");
    let job = Job::new(&queue.root, input, &[])?;
    let task = job.task.clone();
    queue.jobs.push(job);
    queue.save()?;
    assert!(selection_for_task(dir.path(), &task).is_err());
    fs::write(cache(&queue.root, &task.gid), &bytes)?;
    assert_eq!(
        selection_for_task(dir.path(), &task)?,
        vec![(0, "a.txt".into(), 1, true), (2, "b.txt".into(), 3, false),]
    );
    let (events, rx) = channel();
    queue.apply(choose(&task, Some(vec![1])), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, task);
    queue.apply(choose(&task, Some(vec![2])), &events).await?;
    let mut queue = Queue::load(queue.root.clone(), Settings::default())?;
    assert_eq!(queue.jobs[0].task.source, format!("{base}&so=2#frag"));
    assert_eq!(queue.jobs[0].task.total, 3);
    assert_eq!(queue.jobs[0].files, Some(vec![2]));
    assert!(selection_for_task(dir.path(), &task).is_err());
    queue.apply(choose(&task, None), &events).await?;
    let queue = Queue::load(queue.root.clone(), Settings::default())?;
    assert_eq!(queue.jobs[0].task.source, format!("{base}#frag"));
    assert_eq!(queue.jobs[0].task.total, 4);
    assert_eq!(queue.jobs[0].files, None);
    assert!(rx.try_recv().is_err());
    assert!(!queue.jobs[0].directory.exists());
    Ok(())
}

#[tokio::test]
async fn reselect_never_replaces_a_bad_cache_and_rolls_back_when_the_queue_cannot_be_saved()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), true)?;
    let task = queue.jobs[0].task.clone();
    let cached = cache(&queue.root, &task.gid);
    let (events, rx) = channel();
    fs::write(&cached, torrent("wrong.txt"))?;
    assert!(selection_for_task(dir.path(), &task).is_err());
    queue.apply(choose(&task, None), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Error(_)));
    assert_eq!(fs::read(&cached)?, torrent("wrong.txt"));
    assert_eq!(queue.jobs[0].task, task);
    fs::remove_file(&cached)?;
    let saved = queue.root.join("queue.json");
    fs::rename(&saved, dir.path().join("saved.json"))?;
    fs::create_dir(&saved)?;
    queue.apply(choose(&task, None), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, task);
    assert_eq!(queue.jobs[0].files, Some(vec![1]));
    fs::remove_dir(&saved)?;
    queue.apply(choose(&task, None), &events).await?;
    assert_eq!(fs::read(cached)?, multi_file(false));
    assert_eq!(queue.jobs[0].task.total, 16387);
    assert!(rx.try_recv().is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_selection_refuses_an_unrelated_file_even_at_the_same_length() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), false)?;
    let (events, _rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    let path = task.path.join("b.txt");
    queue
        .apply(Command::Pause(vec![task.gid.clone()]), &events)
        .await?;
    queue.tick().await?;
    drop(queue);
    fs::rename(&path, dir.path().join("moved.txt"))?;
    fs::write(&path, b"xyz")?;
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    queue
        .apply(Command::Resume(vec![task.gid]), &events)
        .await?;
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Error);
    assert!(queue.jobs[0].live.is_none());
    assert_eq!(fs::read(path)?, b"xyz");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_reselection_stops_the_old_handle_and_rechecks_only_requested_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), false)?;
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    let folder = task.path.clone();
    fs::write(folder.join("b.txt"), b"abc")?;
    let session = queue.session.clone().context("missing session")?;
    queue.apply(choose(&task, Some(vec![0])), &events).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Waiting);
    assert_eq!(session.with_torrents(|jobs| jobs.count()), 0);
    assert!(queue.jobs[0].slot.is_none());
    queue.tick().await?;
    assert_eq!(session.with_torrents(|jobs| jobs.count()), 1);
    assert_eq!(queue.jobs[0].task.status, Status::Active);
    assert_eq!(queue.jobs[0].task.path, folder);
    assert!(folder.join("skip.bin").is_file());
    assert_eq!(fs::read(folder.join("b.txt"))?, b"abc");
    queue
        .apply(Command::Pause(vec![task.gid.clone()]), &events)
        .await?;
    queue.tick().await?;
    drop(queue);
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    queue.apply(choose(&task, Some(vec![1])), &events).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Paused);
    queue
        .apply(Command::Resume(vec![task.gid.clone()]), &events)
        .await?;
    finish(&mut queue).await?;
    assert_eq!(queue.jobs[0].task.done, 3);
    drop(queue);

    // The completed selection can be expanded again after another restart.
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    queue.apply(choose(&task, None), &events).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Waiting);
    assert_eq!(queue.jobs[0].task.total, 16387);
    assert_eq!(queue.jobs[0].task.gid, task.gid);
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Active);
    assert_eq!(queue.jobs[0].task.path, folder);
    queue
        .apply(Command::Remove(vec![task.gid]), &events)
        .await?;
    assert!(matches!(rx.try_recv()?, Event::Removed(_)));
    assert_eq!(fs::read(folder.join("b.txt"))?, b"abc");
    assert!(folder.join("skip.bin").is_file());
    assert_eq!(fs::read_dir(folder)?.count(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reselect_rejects_collisions_before_stopping_and_rechecks_on_launch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), false)?;
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    let other = task.path.join("skip.bin");
    fs::write(&other, b"foreign")?;
    for files in [None, Some(vec![]), Some(vec![0, 0]), Some(vec![2])] {
        queue.apply(choose(&task, files), &events).await?;
        assert!(matches!(rx.try_recv()?, Event::Error(_)));
        assert_eq!(queue.jobs[0].task, task);
        assert!(queue.jobs[0].live.is_some() && queue.jobs[0].slot.is_some());
    }
    assert_eq!(fs::read(&other)?, b"foreign");
    fs::rename(&other, dir.path().join("moved.bin"))?;
    queue.apply(choose(&task, None), &events).await?;
    assert_eq!(queue.jobs[0].task.status, Status::Waiting);
    fs::write(&other, b"race")?;
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Error);
    assert_eq!(fs::read(other)?, b"race");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_job_leaves_a_replacement_directory_untouched() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), false)?;
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    queue
        .apply(Command::Pause(vec![task.gid.clone()]), &events)
        .await?;
    queue.tick().await?;
    fs::rename(&task.path, dir.path().join("moved"))?;
    fs::create_dir(&task.path)?;
    let marker = task.path.join(format!(".peregrine-falcon-{}", task.gid));
    fs::write(&marker, b"")?;
    queue
        .apply(Command::Remove(vec![task.gid]), &events)
        .await?;
    assert!(matches!(rx.try_recv()?, Event::Removed(_)));
    assert!(marker.is_file());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unchanged_selection_or_failed_save_never_interrupts_an_active_transfer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), false)?;
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    let Some(Live::Downloading(old)) = &queue.jobs[0].live else {
        anyhow::bail!("expected a live job")
    };
    let old = old.clone();
    queue.apply(choose(&task, Some(vec![1])), &events).await?;
    assert!(rx.try_recv().is_err());
    let saved = queue.root.join("queue.json");
    fs::rename(&saved, dir.path().join("old.json"))?;
    fs::create_dir(&saved)?;
    queue.apply(choose(&task, None), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task, task);
    assert_eq!(queue.jobs[0].files, Some(vec![1]));
    assert!(queue.jobs[0].slot.is_some());
    assert!(
        matches!(&queue.jobs[0].live, Some(Live::Downloading(handle)) if Arc::ptr_eq(&old, handle))
    );
    assert!(!task.path.join("skip.bin").exists());
    fs::remove_dir(&saved)?;
    queue.apply(Command::Pause(vec![task.gid]), &events).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirming_all_files_from_the_local_picker_keeps_the_active_handle() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut input = request(dir.path(), false)?;
    fs::write(&input.source, multi_file(false))?;
    // The local Add dialog sends visible row numbers even for a full transfer.
    input.files = Some(vec![0, 1]);
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    queue.jobs.push(Job::new(&queue.root, input, &[])?);
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    let Some(Live::Downloading(old)) = &queue.jobs[0].live else {
        anyhow::bail!("expected a live job")
    };
    let old = old.clone();
    queue.apply(choose(&task, None), &events).await?;
    assert!(rx.try_recv().is_err());
    assert_eq!(queue.jobs[0].task, task);
    assert!(
        matches!(&queue.jobs[0].live, Some(Live::Downloading(handle)) if Arc::ptr_eq(&old, handle))
    );
    queue.apply(Command::Pause(vec![task.gid]), &events).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test]
async fn legacy_completed_jobs_without_proof_and_competing_jobs_cannot_claim_the_output()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), true)?;
    let (events, rx) = channel();
    let job = &mut queue.jobs[0];
    job.task.status = Status::Complete;
    job.task.done = job.task.total;
    let task = job.task.clone();
    fs::create_dir_all(&task.path)?;
    fs::write(task.path.join("b.txt"), b"abc")?;
    job.folder = Some(task.path.clone());
    queue.save()?;
    queue.apply(choose(&task, None), &events).await?;
    let Event::Error(reason) = rx.try_recv()? else {
        anyhow::bail!("missing ownership error")
    };
    assert!(reason.contains("目录"));
    assert_eq!(queue.jobs[0].task, task);
    let other = Submission {
        source: task.source.clone(),
        directory: dir.path().join("other"),
        filename: None,
        files: None,
        paused: true,
    };
    queue.apply(Command::Add(vec![other]), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Added(_)));
    queue.apply(choose(&task, None), &events).await?;
    let Event::Error(reason) = rx.try_recv()? else {
        anyhow::bail!("missing duplicate error")
    };
    assert!(reason.contains("相同内容"));
    assert_eq!(queue.jobs[0].task, task);
    assert_eq!(fs::read(task.path.join("b.txt"))?, b"abc");
    assert!(!task.path.join("skip.bin").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expanding_after_completion_requests_only_the_missing_piece_from_a_loopback_peer()
-> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir()?;
    let mut queue = queued(dir.path(), true)?;
    let (events, rx) = channel();
    let task = queue.jobs[0].task.clone();
    queue.apply(choose(&task, Some(vec![0])), &events).await?;
    queue
        .apply(Command::Resume(vec![task.gid.clone()]), &events)
        .await?;
    queue.tick().await?;
    queue
        .apply(Command::Pause(vec![task.gid.clone()]), &events)
        .await?;
    let folder = queue.jobs[0].task.path.clone();
    fs::write(folder.join("skip.bin"), [0; 16384])?;
    queue
        .apply(Command::Resume(vec![task.gid.clone()]), &events)
        .await?;
    finish(&mut queue).await?;
    assert!(!folder.join("b.txt").exists());
    queue.apply(choose(&task, None), &events).await?;
    assert_eq!(queue.jobs[0].task.done, 16384);
    assert_eq!(queue.jobs[0].task.total, 16387);
    drop(queue);

    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    assert_eq!(queue.jobs[0].task.status, Status::Waiting);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let peer = async move {
        let (mut stream, _) = listener.accept().await?;
        let mut handshake = [0u8; 68];
        stream.read_exact(&mut handshake).await?;
        handshake[20..28].fill(0);
        handshake[48..].fill(0x42);
        stream.write_all(&handshake).await?;
        // Advertise both pieces. The 16 KiB piece already verifies locally.
        stream
            .write_all(&[0, 0, 0, 2, 5, 192, 0, 0, 0, 1, 1])
            .await?;
        loop {
            let length = stream.read_u32().await? as usize;
            ensure!(length <= 4096);
            let mut bytes = vec![0; length];
            stream.read_exact(&mut bytes).await?;
            if bytes.first() == Some(&6) {
                assert_eq!(bytes, [6, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 3]);
                stream
                    .write_all(&[0, 0, 0, 12, 7, 0, 0, 0, 1, 0, 0, 0, 0, b'a', b'b', b'c'])
                    .await?;
                return Ok::<_, anyhow::Error>(());
            }
        }
    };
    let session = Session::new_with_opts(queue.root.clone(), session_options(false)).await?;
    let bytes = fs::read(cache(&queue.root, &task.gid))?;
    queue.jobs[0]
        .start_bytes(&session, bytes, vec![addr])
        .await?;
    queue.jobs[0].task.status = Status::Active;
    queue.session = Some(session);
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::try_join!(peer, finish(&mut queue))
    })
    .await??;
    assert_eq!(queue.jobs[0].task.done, 16387);
    assert_eq!(fs::read(folder.join("skip.bin"))?, [0; 16384]);
    assert_eq!(fs::read(folder.join("b.txt"))?, b"abc");
    assert!(rx.try_recv().is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn narrowing_a_completed_shared_piece_never_restarts_the_transfer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = request(dir.path(), false)?;
    fs::write(&input.source, multi_file(true))?;
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    queue.jobs.push(Job::new(&queue.root, input, &[])?);
    let (events, rx) = channel();
    queue.tick().await?;
    let task = queue.jobs[0].task.clone();
    queue
        .apply(Command::Pause(vec![task.gid.clone()]), &events)
        .await?;
    fs::write(task.path.join("skip.bin"), b"a")?;
    fs::write(task.path.join("b.txt"), b"bc")?;
    queue
        .apply(Command::Resume(vec![task.gid.clone()]), &events)
        .await?;
    finish(&mut queue).await?;
    queue.apply(choose(&task, Some(vec![1])), &events).await?;
    queue.tick().await?;
    assert_eq!(queue.jobs[0].task.status, Status::Complete);
    assert_eq!(queue.jobs[0].task.total, 2);
    assert_eq!(queue.jobs[0].task.done, 2);
    assert!(queue.session.is_none());
    assert_eq!(fs::read(task.path.join("skip.bin"))?, b"a");
    assert!(rx.try_recv().is_err());

    // A matching name, length and marker cannot turn another directory into
    // the completed download. No files may be created in the replacement.
    fs::rename(&task.path, dir.path().join("moved"))?;
    fs::create_dir(&task.path)?;
    fs::write(
        task.path.join(format!(".peregrine-falcon-{}", task.gid)),
        b"",
    )?;
    fs::write(task.path.join("b.txt"), b"xy")?;
    queue.apply(choose(&task, None), &events).await?;
    assert!(matches!(rx.try_recv()?, Event::Error(_)));
    assert_eq!(queue.jobs[0].task.status, Status::Complete);
    assert!(!task.path.join("skip.bin").exists());
    assert_eq!(fs::read(task.path.join("b.txt"))?, b"xy");
    Ok(())
}
