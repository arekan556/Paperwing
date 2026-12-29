use super::*;
use std::fs;

fn completed(root: &Path, gid: &str) -> Result<Task> {
    let mut task = sample(gid, Status::Complete);
    task.name = format!("{gid}.bin");
    task.path = root.join(&task.name);
    fs::write(&task.path, gid)?;
    task.total = gid.len() as u64;
    task.done = task.total;
    task.output_stamp = Some(output::capture(&task.path)?.context("missing test output")?);
    Ok(task)
}

#[test]
fn legacy_rows_never_acquire_identity_by_name_even_after_restore() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let task = completed(root, "http-legacy")?;
    let ids = [task.gid.clone()];
    store.ingest(vec![task.clone()])?;
    store.db.execute(
        "UPDATE download_history SET meta=json_remove(meta, '$.output_stamp')",
        [],
    )?;
    drop(store);
    let mut store = Store::open(root)?;
    assert!(row(&store, &task.gid).output_stamp.is_none());
    store.trash(&ids)?;
    store.restore(&ids)?;
    store.trash(&ids)?;
    assert!(store.delete_recycled(root, &ids, true).is_err());
    assert_eq!(fs::read(&task.path)?, task.gid.as_bytes());
    assert!(row(&store, &task.gid).output_stamp.is_none());
    fs::remove_file(&task.path)?;
    assert_eq!(store.delete_recycled(root, &ids, true)?, 0);
    assert!(Store::open(root)?.tasks().is_empty());
    Ok(())
}

#[test]
fn stamp_only_changes_are_persisted_but_planned_paths_cannot_inherit_them() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let task = completed(root, "http-stamped")?;
    store.ingest(vec![Task {
        output_stamp: None,
        ..task.clone()
    }])?;
    store.ingest(vec![task.clone()])?;
    assert_eq!(Store::open(root)?.tasks(), std::slice::from_ref(&task));
    store.ingest(vec![Task {
        path: PathBuf::new(),
        ..task.clone()
    }])?;
    assert_eq!(row(&store, &task.gid).path, task.path);
    assert!(row(&store, &task.gid).output_stamp.is_none());
    store.ingest(vec![Task {
        status: Status::Error,
        ..task.clone()
    }])?;
    assert!(row(&store, &task.gid).output_stamp.is_none());
    store.forget(std::slice::from_ref(&task.gid))?;
    assert_eq!(fs::read(&task.path)?, task.gid.as_bytes());
    Ok(())
}

#[test]
fn purge_rejects_live_ids_shared_outputs_and_replacement_directories() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let task = completed(root, "http-owned")?;
    let ids = [task.gid.clone()];
    let mut other = sample("http-queued", Status::Paused);
    other.path = task.path.clone();
    store.ingest(vec![task.clone(), other.clone()])?;
    store.trash(&ids)?;
    assert!(store.delete_recycled(root, &ids, true).is_err());
    store.forget(&[other.gid])?;
    store.live.insert(task.gid.clone());
    assert!(store.delete_recycled(root, &ids, true).is_err());
    store.disconnected();
    assert_eq!(fs::read(&task.path)?, task.gid.as_bytes());
    fs::remove_file(&task.path)?;
    fs::create_dir(&task.path)?;
    let unrelated = task.path.join("unrelated.txt");
    fs::write(&unrelated, b"keep")?;
    assert!(store.delete_recycled(root, &ids, true).is_err());
    assert_eq!(fs::read(&unrelated)?, b"keep");
    assert_eq!(Store::open(root)?.tasks().len(), 1);
    Ok(())
}

#[test]
fn inconsistent_completion_size_never_authorizes_file_removal() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let mut task = completed(root, "http-inconsistent")?;
    task.done -= 1;
    let ids = [task.gid.clone()];
    store.ingest(vec![task.clone()])?;
    store.trash(&ids)?;
    assert!(store.delete_recycled(root, &ids, true).is_err());
    assert_eq!(fs::read(&task.path)?, task.gid.as_bytes());
    assert_eq!(Store::open(root)?.tasks().len(), 1);
    Ok(())
}

#[test]
fn rejected_second_history_write_preserves_the_entire_batch() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let a = completed(root, "http-a")?;
    let b = completed(root, "http-b")?;
    let ids = [a.gid.clone(), b.gid.clone()];
    store.ingest(vec![a.clone(), b.clone()])?;
    store.trash(&ids)?;
    store.db.execute_batch(
        "CREATE TEMP TRIGGER reject_second BEFORE DELETE ON download_history
         WHEN OLD.gid='http-b' BEGIN SELECT RAISE(ABORT,'rejected'); END;",
    )?;
    assert!(store.delete_recycled(root, &ids, true).is_err());
    assert!(a.path.is_file() && b.path.is_file());
    assert_eq!(store.tasks().len(), 2);
    assert_eq!(Store::open(root)?.tasks(), store.tasks());
    Ok(())
}

#[test]
#[cfg(windows)]
fn failed_commit_after_file_removal_keeps_records_for_a_safe_retry() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let task = completed(root, "http-commit")?;
    let ids = [task.gid.clone()];
    store.ingest(vec![task.clone()])?;
    store.trash(&ids)?;
    store.db.execute_batch(
        "CREATE TABLE held(gid TEXT REFERENCES download_history(gid) DEFERRABLE INITIALLY DEFERRED);
         INSERT INTO held SELECT gid FROM download_history;",
    )?;
    let error = store.delete_recycled(root, &ids, true).unwrap_err();
    assert!(error.to_string().contains("本地文件已删除"));
    assert!(!task.path.exists());
    assert_eq!(store.tasks().len(), 1);
    assert_eq!(Store::open(root)?.tasks(), store.tasks());
    store.db.execute("DELETE FROM held", [])?;
    assert_eq!(store.delete_recycled(root, &ids, true)?, 0);
    assert!(Store::open(root)?.tasks().is_empty());
    Ok(())
}
