use super::*;

#[test]
fn inspect_magnet_uses_known_info_and_preserves_original_indices() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let root = folder.path().join("bt");
    let mut queue = Queue::load(root.clone(), Settings::default())?;
    let input = request(folder.path(), true)?;
    let mut data = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.txteed4:attr1:p6:lengthi16383e4:pathl4:.pad5:16383eed6:lengthi3e4:pathl3:dir5:b.txteee4:name4:pack12:piece lengthi16384e6:pieces40:".to_vec();
    data.extend_from_slice(&[0; 40]);
    data.extend_from_slice(b"ee");
    fs::write(&input.source, &data)?;
    let old = Job::new(&root, input, &[])?;
    let source = format!("magnet:?xt=urn:btih:{}&so=2", old.hash);
    queue.jobs.push(old);
    queue.save()?;
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let rows = inspect_magnet(
        folder.path().to_owned(),
        source.clone(),
        Default::default(),
        rx,
    )?;
    assert_eq!(
        rows,
        vec![
            (0, "a.txt".into(), 1, false),
            (
                2,
                Path::new("dir")
                    .join("b.txt")
                    .to_string_lossy()
                    .into_owned(),
                3,
                true
            )
        ]
    );
    assert!(!folder.path().join("downloads").exists());
    let incoming = Submission {
        source,
        files: Some(vec![2]),
        filename: None,
        directory: folder.path().join("downloads"),
        paused: true,
    };
    let new = Job::new(&root, incoming, &[])?;
    assert_eq!(new.task.total, 3);
    assert_eq!(new.files, Some(vec![2]));
    assert!(!new.directory.exists());
    Ok(())
}

#[test]
fn inspect_magnet_a_dismissed_picker_never_opens_a_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    drop(tx);
    let err = inspect_magnet(
        root.path().to_owned(),
        format!("magnet:?xt=urn:btih:{}", "12".repeat(20)),
        Default::default(),
        rx,
    )
    .unwrap_err();
    assert!(err.to_string().contains("取消"));
    assert_eq!(fs::read_dir(root.path())?.count(), 0);
    Ok(())
}

fn announced(info: &[u8], tracker: &str) -> Vec<u8> {
    let mut bytes = format!("d8:announce{}:{tracker}", tracker.len()).into_bytes();
    bytes.extend_from_slice(&info[1..]);
    bytes
}

fn magnet(dir: &Path, hash: &str, suffix: &str) -> Submission {
    Submission {
        source: format!("magnet:?xt=urn:btih:{hash}{suffix}"),
        directory: dir.join("output"),
        paused: false,
        files: None,
        filename: None,
    }
}

#[test]
fn info_hash_covers_unknown_fields_but_excludes_the_tracker() -> Result<()> {
    // SHA-1 of the raw info dictionary, including the otherwise unknown x-extra.
    let expected = "710760d7ed83e67e1045df02be050f0cff106e25";
    let mut bare = torrent("a.txt");
    bare.truncate(bare.len() - 2);
    bare.extend_from_slice(b"7:x-extra5:valueee");
    let source = announced(&bare, "https://example.test/announce");
    assert_eq!(Metadata::parse(&source)?.hash, expected);
    assert_eq!(archived::info_only(&source, expected)?, bare);
    let pos = bare.len() - 3;
    bare[pos] ^= 1;
    assert!(archived::info_only(&bare, expected).is_err());
    Ok(())
}

#[test]
fn raw_names_must_survive_validation_and_resume_unchanged() -> Result<()> {
    fn sample(path: &str, aliases: &str) -> Vec<u8> {
        let mut bytes = format!(
            "d4:infod5:filesld6:lengthi3e4:pathl{}:{path}e{aliases}ee4:name4:pack12:piece lengthi16384e6:pieces20:",
            path.len()
        ).into_bytes();
        bytes.extend_from_slice(ABC);
        bytes.extend_from_slice(b"ee");
        bytes
    }
    for path in ["..", ".", "a/b", r"a\b", "NUL", "x.", "x ", ""] {
        assert!(Metadata::parse(&sample(path, "")).is_err(), "{path:?}");
    }
    let long = "a".repeat(256);
    assert!(Metadata::parse(&sample(&long, "")).is_err());
    assert!(Metadata::parse(&torrent(&long)).is_err());
    for extra in [
        "10:path.utf-8l2:..1:xe",
        "10:path.utf-8l5:b.txte",
        "4:attr1:l",
        "12:symlink pathl5:b.txte",
    ] {
        assert!(Metadata::parse(&sample("a.txt", extra)).is_err(), "{extra}");
    }
    let mut single = torrent("a.txt");
    single.truncate(single.len() - 2);
    single.extend_from_slice(b"10:name.utf-85:b.txtee");
    assert!(Metadata::parse(&single).is_err());
    for alias in ["", "10:path.utf-8le", "10:path.utf-8l5:a.txte"] {
        let meta = Metadata::parse(&sample("a.txt", alias))?;
        assert_eq!(
            meta.selected_entries(None).collect::<Vec<_>>(),
            [(Path::new("a.txt"), 3)]
        );
    }
    Ok(())
}

#[test]
fn malformed_piece_hash_table_is_rejected_before_admission() {
    for n in [0, 19, 21, 40] {
        let mut bytes =
            format!("d4:infod6:lengthi3e4:name5:a.txt12:piece lengthi16384e6:pieces{n}:")
                .into_bytes();
        bytes.extend(vec![0; n]);
        bytes.extend_from_slice(b"ee");
        assert!(Metadata::parse(&bytes).is_err(), "{n}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_hash_reuses_only_exact_info_with_the_new_selection_and_tracker() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut queue = Queue::load(dir.path().join("bt"), Settings::default())?;
    let mut first = request(dir.path(), true)?;
    let mut bare = multi_file(false);
    bare.truncate(bare.len() - 2);
    bare.extend_from_slice(b"7:x-extra5:valueee");
    fs::write(
        &first.source,
        announced(&bare, "https://old.example/private/token"),
    )?;
    first.files = Some(vec![0]);
    let mut old = Job::new(&queue.root, first.clone(), &[])?;
    fs::remove_file(first.source)?;
    old.set_status(Status::Complete);
    let hash = old.hash.clone();
    let original_id = old.task.gid.clone();
    queue.jobs.push(old);
    let source = magnet(
        dir.path(),
        &hash,
        "&so=1&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce",
    );
    let now = Instant::now();
    let mut new = Job::new(&queue.root, source.clone(), &queue.jobs)?;
    eprintln!(
        "BT verified local history hit including new cache commit in {:?}",
        now.elapsed()
    );
    assert_ne!(new.task.gid, original_id);
    assert_eq!(new.task.source, source.source);
    assert_eq!(new.files, Some(vec![1]));
    assert_eq!(new.task.name, "pack");
    assert_eq!(new.task.total, 3);
    let bytes = fs::read(cache(&queue.root, &new.task.gid))?;
    assert_eq!(bytes, bare);
    new.public_trackers = true;
    assert_eq!(
        new.transfer_trackers(&Metadata::parse(&bytes)?)?,
        ["udp://127.0.0.1:1/announce"]
    );
    queue.jobs.push(new);
    queue.tick().await?;
    assert!(matches!(&queue.jobs[1].live, Some(Live::Downloading(_))));
    assert_eq!(queue.jobs[1].task.peers, Some(PeerPhase::Checking));
    let id = queue.jobs[1].task.gid.clone();
    let (tx, _rx) = channel();
    queue.apply(Command::Pause(vec![id]), &tx).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test]
async fn retry_of_a_legacy_unresolved_job_recovers_without_network_discovery() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path().join("bt");
    let mut queue = Queue::load(root.clone(), Settings::default())?;
    let mut known = Job::new(&root, request(profile.path(), true)?, &[])?;
    known.set_status(Status::Complete);
    let mut waiting = Job::new(&root, magnet(profile.path(), &known.hash, ""), &[])?;
    waiting.set_status(Status::Error);
    waiting.task.error = "timeout".into();
    let gid = waiting.task.gid.clone();
    queue.jobs.extend([known, waiting]);
    queue.save()?;
    drop(queue);
    let mut queue = Queue::load(root.clone(), Settings::default())?;
    let (events, _rx) = channel();
    queue
        .apply(Command::Resume(vec![gid.clone()]), &events)
        .await?;
    queue.tick().await?;
    let job = &queue.jobs[1];
    assert_eq!(job.task.gid, gid);
    assert_eq!(job.task.total, 3);
    assert!(matches!(job.live, Some(Live::Downloading(_))));
    assert_eq!(fs::read(cache(&root, &gid))?, torrent("a.txt"));
    queue.apply(Command::Pause(vec![gid]), &events).await?;
    queue.tick().await?;
    Ok(())
}

#[tokio::test]
async fn recycled_info_survives_restart_until_the_matching_record_is_forgotten() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path().join("bt");
    let mut queue = Queue::load(root.clone(), Settings::default())?;
    let local = request(profile.path(), true)?;
    let bare = torrent("a.txt");
    fs::write(
        &local.source,
        announced(&bare, "https://private.example/announce?passkey=secret"),
    )?;
    let job = Job::new(&root, local.clone(), &[])?;
    let gid = job.task.gid.clone();
    let hash = job.hash.clone();
    queue.jobs.push(job);
    let (events, _rx) = channel();
    queue
        .apply(Command::Remove(vec![gid.clone()]), &events)
        .await?;
    assert!(!cache(&root, &gid).exists());
    drop(queue);
    let queue = Queue::load(root.clone(), Settings::default())?;
    let source = magnet(profile.path(), &hash, "");
    let mut recovered = Job::new(&root, source.clone(), &queue.jobs)?;
    assert_eq!(recovered.task.total, 3);
    assert_eq!(fs::read(cache(&root, &recovered.task.gid))?, bare);
    recovered.public_trackers = true;
    assert!(
        recovered
            .transfer_trackers(&Metadata::parse(&bare)?)?
            .is_empty()
    );
    let dir = root.join("recycled");
    let files = fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 1);
    assert_eq!(fs::read(files[0].path())?, bare);
    let unrelated = dir.join("other.torrent");
    fs::write(&unrelated, b"untouched")?;
    forget_archived(
        profile.path(),
        &["bt-../other".into(), recovered.task.gid.clone()],
    );
    assert!(files[0].path().is_file());
    forget_archived(profile.path(), &[gid]);
    assert!(!files[0].path().exists());
    assert_eq!(fs::read(unrelated)?, b"untouched");
    assert!(Path::new(&local.source).is_file());
    assert_eq!(Job::new(&root, source, &queue.jobs)?.task.total, 0);
    Ok(())
}

#[test]
fn legacy_or_substituted_cache_cannot_supply_a_different_hash_or_external_file() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path().join("bt");
    fs::create_dir(&root)?;
    let local = request(profile.path(), true)?;
    let mut old = Job::new(&root, local.clone(), &[])?;
    old.set_status(Status::Complete);
    let cache_path = cache(&root, &old.task.gid);
    let miss = |old: &Job| -> Result<()> {
        let job = Job::new(
            &root,
            magnet(profile.path(), &old.hash, ""),
            std::slice::from_ref(old),
        )?;
        assert_eq!(job.task.total, 0);
        assert!(!cache(&root, &job.task.gid).exists());
        Ok(())
    };
    fs::write(&cache_path, torrent("unrelated.txt"))?;
    miss(&old)?;
    fs::remove_file(&cache_path)?;
    miss(&old)?;
    fs::hard_link(&local.source, &cache_path)?;
    miss(&old)?;
    old.task.gid = "bt-../escape".to_string();
    miss(&old)?;
    assert_eq!(fs::read(&local.source)?, torrent("a.txt"));
    Ok(())
}

#[test]
fn extra_trackers_require_public_metadata_and_current_permission() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = request(dir.path(), true)?;
    let mut job = Job::new(dir.path(), local, &[])?;
    let bare = torrent("a.txt");
    let public = Metadata::parse(&bare)?;
    assert!(job.transfer_trackers(&public)?.is_empty());
    job.public_trackers = true;
    assert!(!job.transfer_trackers(&public)?.is_empty());
    let mut private = bare.clone();
    private.truncate(private.len() - 2);
    private.extend_from_slice(b"7:privatei1eee");
    let sensitive = announced(&bare, "https://example.test/announce?passkey=secret");
    for bytes in [&private, &sensitive] {
        let meta = Metadata::parse(bytes)?;
        assert!(meta.restrict_trackers);
        assert!(job.transfer_trackers(&meta)?.is_empty());
    }
    let source = magnet(
        dir.path(),
        &public.hash,
        "&tr=https%3A%2F%2Fexample.test%2Fprivate",
    );
    let mut job = Job::new(dir.path(), source, &[])?;
    job.public_trackers = true;
    assert_eq!(
        job.transfer_trackers(&public)?,
        ["https://example.test/private"]
    );
    Ok(())
}
