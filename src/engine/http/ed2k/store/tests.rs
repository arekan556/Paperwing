use super::*;

fn small() -> Result<(tempfile::TempDir, PathBuf, FileLink)> {
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("test.part");
    File::create_new(&part)?;
    let link = FileLink {
        name: "test".into(),
        size: 4,
        hash: part_hash(b"good"),
    };
    Ok((dir, part, link))
}

#[tokio::test]
async fn damaged_part_is_revoked_before_publication_and_can_be_retried() -> Result<()> {
    let (_dir, part, link) = small()?;
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    assert!(store.finish(&cancel).await.is_err());
    assert!(store.write(usize::MAX, b"good", None, &p).await.is_err());
    assert!(store.write(0, b"bad", None, &p).await.is_err());
    assert_eq!(fs::metadata(&part)?.len(), 0);
    store.write(0, b"good", None, &p).await?;
    assert!(store.write(0, b"evil", None, &p).await.is_err());
    assert_eq!(fs::read(&part)?, b"good");
    assert_eq!(progress(&part, &link), 4);
    fs::write(&part, b"evil")?;
    assert!(store.finish(&cancel).await.is_err());
    assert!(!store.complete());
    assert_eq!(progress(&part, &link), 0);

    let mut resumed = Store::open(&part, &link, &p, &cancel).await?;
    assert_eq!(p.done.load(Relaxed), 0);
    resumed.write(0, b"good", None, &p).await?;
    resumed.finish(&cancel).await?;
    assert!(resumed.file.is_none());
    assert_eq!(fs::read(&part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn sparse_tail_and_bad_prefix_are_verified_independently() -> Result<()> {
    let (_dir, part, mut link) = small()?;
    let first = vec![7; PART_SIZE as usize];
    let hashes = [part_hash(&first), link.hash];
    link.hash = part_hash(hashes.as_flattened());
    link.size += PART_SIZE;
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    assert!(store.write(1, b"good", None, &p).await.is_err());
    assert!(
        store
            .write(1, b"good", Some(&[[0; 16]; 2]), &p)
            .await
            .is_err()
    );
    store.write(1, b"good", Some(&hashes), &p).await?;
    assert_eq!(fs::metadata(&part)?.len(), link.size);
    assert_eq!(progress(&part, &link), 4);
    store.write(0, &first, Some(&hashes), &p).await?;
    drop(store);

    File::options().write(true).open(&part)?.write_all(b"!")?;
    let resumed = Store::open(&part, &link, &p, &cancel).await?;
    assert!(!resumed.has(0));
    assert!(resumed.has(1));
    assert!(!resumed.has(usize::MAX));
    assert_eq!(p.done.load(Relaxed), 4);
    assert_eq!(progress(&part, &link), 4);
    drop(resumed);

    File::options()
        .write(true)
        .open(&part)?
        .set_len(link.size - 1)?;
    assert_eq!(progress(&part, &link), 0);
    let truncated = Store::open(&part, &link, &p, &cancel).await?;
    assert!(!truncated.has(1));
    assert_eq!(p.done.load(Relaxed), 0);
    Ok(())
}

#[tokio::test]
async fn emule_empty_terminal_hash_never_becomes_an_extra_part() -> Result<()> {
    let (_dir, part, mut link) = small()?;
    let bytes = vec![0; PART_SIZE as usize];
    let hashes = [part_hash(&bytes), part_hash(&[])];
    link.size = PART_SIZE;
    link.hash = part_hash(hashes.as_flattened());
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    store.write(0, &bytes, Some(&hashes), &p).await?;
    assert!(store.complete() && !store.has(1));
    assert_eq!(progress(&part, &link), PART_SIZE);
    drop(store);
    let mut resumed = Store::open(&part, &link, &p, &cancel).await?;
    resumed.finish(&cancel).await?;
    Ok(())
}

#[tokio::test]
async fn invalid_or_oversized_map_cannot_claim_progress() -> Result<()> {
    let (_dir, part, link) = small()?;
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    store.write(0, b"good", None, &p).await?;
    drop(store);
    let path = checkpoint(&part);
    let valid = fs::read(&path)?;
    for offset in [0, 8, 16, HEADER, valid.len() - 1] {
        let mut forged = valid.clone();
        forged[offset] ^= 0x80;
        fs::write(&path, forged)?;
        assert_eq!(progress(&part, &link), 0);
        assert!(!Store::open(&part, &link, &p, &cancel).await?.complete());
    }
    File::options()
        .write(true)
        .open(&path)?
        .set_len(MAX_MAP as u64 + 1)?;
    assert_eq!(progress(&part, &link), 0);
    assert!(!Store::open(&part, &link, &p, &cancel).await?.complete());
    fs::write(&path, valid)?;
    assert_eq!(progress(&part, &link), 4);
    Ok(())
}

#[tokio::test]
async fn map_commit_failure_cannot_credit_or_mark_the_part() -> Result<()> {
    let (_dir, part, link) = small()?;
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    fs::create_dir(checkpoint(&part))?;
    assert!(store.write(0, b"good", None, &p).await.is_err());
    assert!(!store.has(0));
    assert_eq!(p.done.load(Relaxed), 0);
    assert_eq!(progress(&part, &link), 0);
    Ok(())
}

#[tokio::test]
async fn pause_does_not_acknowledge_completion_or_lose_saved_parts() -> Result<()> {
    let (_dir, part, link) = small()?;
    let p = Progress::default();
    let (tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    store.write(0, b"good", None, &p).await?;
    tx.send(true)?;
    assert!(store.finish(&cancel).await.is_err());
    assert!(Store::open(&part, &link, &p, &cancel).await.is_err());
    assert_eq!(progress(&part, &link), 4);
    tx.send(false)?;
    Store::open(&part, &link, &p, &cancel)
        .await?
        .finish(&cancel)
        .await?;
    Ok(())
}

#[tokio::test]
async fn hard_linked_part_and_checkpoint_are_refused() -> Result<()> {
    let (dir, part, link) = small()?;
    let p = Progress::default();
    let (_tx, cancel) = watch::channel(false);
    let mut store = Store::open(&part, &link, &p, &cancel).await?;
    store.write(0, b"good", None, &p).await?;
    drop(store);
    fs::hard_link(checkpoint(&part), dir.path().join("other-map"))?;
    assert_eq!(progress(&part, &link), 0);
    assert!(Store::open(&part, &link, &p, &cancel).await.is_err());
    let alias = dir.path().join("other.part");
    fs::hard_link(&part, &alias)?;
    assert!(Store::open(&alias, &link, &p, &cancel).await.is_err());
    assert_eq!(fs::read(&part)?, b"good");
    Ok(())
}
