use super::{tests::journal_for_test, *};
use crate::storage::output;
use std::{fs, path::Path};

fn published(root: &Path, gid: &str, bytes: &[u8]) -> Result<Task> {
    let name = format!("{gid}.bin");
    let path = root.join(&name);
    fs::write(&path, bytes)?;
    Ok(Task {
        gid: gid.into(),
        name,
        output_stamp: Some(output::capture(&path)?.context("missing test output")?),
        path,
        status: Status::Complete,
        total: bytes.len() as u64,
        done: bytes.len() as u64,
        ..Default::default()
    })
}

fn edit(journal: &mut Journal, events: &Receiver<Update>, request: Request) -> Result<Update> {
    let (commands, engine) = mpsc::channel();
    journal.edit(request, &commands)?;
    let Update::Refresh(catalog) = events.try_recv()? else {
        panic!("expected a refreshed catalog before the notice");
    };
    assert_eq!(catalog.tasks(), journal.store.tasks());
    assert!(engine.try_recv().is_err());
    let notice = events.try_recv()?;
    if matches!(notice, Update::Error(_)) {
        assert!(matches!(events.try_recv()?, Update::Removed(0)));
    }
    assert!(events.try_recv().is_err());
    Ok(notice)
}

#[test]
#[cfg(windows)]
fn purge_after_restart_deletes_only_selected_outputs_and_is_idempotent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let a = published(root, "http-zero", b"")?;
    let b = published(root, "ed2k-plain", b"verified")?;
    let keep = published(root, "http-keep", b"retained")?;
    let ids = vec![a.gid.clone(), b.gid.clone(), a.gid.clone()];
    let jobs = vec![a.clone(), b.clone(), keep.clone()];
    let mut store = Store::open(root)?;
    store.ingest(jobs.clone())?;
    store.trash(&ids)?;
    store.restore(&ids)?;
    assert_eq!(store.task(&a.gid).unwrap().status, Status::Complete);
    store.trash(&ids)?;
    assert!(a.path.is_file() && b.path.is_file());
    drop(store);
    let (mut journal, events) = journal_for_test(root)?;
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids.clone()))?,
        Update::Edited(text) if text.contains("和本地文件")
    ));
    assert!(!a.path.exists() && !b.path.exists());
    assert_eq!(fs::read(&keep.path)?, b"retained");
    fs::write(&a.path, b"new file")?;
    edit(&mut journal, &events, Request::Purge(ids))?;
    assert_eq!(fs::read(&a.path)?, b"new file");
    drop(journal);
    let mut store = Store::open(root)?;
    store.ingest(jobs)?;
    assert_eq!(store.tasks(), &[keep]);
    Ok(())
}

#[test]
fn replacement_blocks_whole_batch_then_records_only_keeps_every_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, events) = journal_for_test(root)?;
    let a = published(root, "http-first", b"first")?;
    let b = published(root, "http-second", b"second")?;
    let ids = vec![a.gid.clone(), b.gid.clone()];
    journal.store.ingest(vec![a.clone(), b.clone()])?;
    journal.store.trash(&ids)?;
    fs::rename(&b.path, root.join("moved.bin"))?;
    fs::write(&b.path, b"other!")?;
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids.clone()))?,
        Update::Error(text) if text.contains(&b.name) && text.contains("仅删除记录")
    ));
    assert_eq!(Store::open(root)?.tasks().len(), 2);
    assert!(matches!(
        edit(&mut journal, &events, Request::Forget(ids))?,
        Update::Edited(text) if text.contains("文件已保留")
    ));
    assert_eq!(fs::read(&a.path)?, b"first");
    assert_eq!(fs::read(&b.path)?, b"other!");
    assert_eq!(fs::read(root.join("moved.bin"))?, b"second");
    assert!(Store::open(root)?.tasks().is_empty());
    Ok(())
}

#[test]
fn stale_confirmations_cannot_erase_a_restored_or_live_task() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut journal, events) = journal_for_test(dir.path())?;
    let task = published(dir.path(), "http-restored", b"keep")?;
    let ids = vec![task.gid.clone()];
    journal.store.ingest(vec![task.clone()])?;
    for request in [Request::Purge(ids.clone()), Request::Forget(ids.clone())] {
        assert!(matches!(
            edit(&mut journal, &events, request)?,
            Update::Error(_)
        ));
        assert!(journal.store.live(&task.gid));
    }
    journal.store.trash(&ids)?;
    journal.store.restore(&ids)?;
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids))?,
        Update::Error(_)
    ));
    assert_eq!(fs::read(&task.path)?, b"keep");
    assert_eq!(Store::open(dir.path())?.tasks(), &[task]);
    Ok(())
}

#[test]
fn missing_and_unpublished_outputs_only_remove_the_history_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, events) = journal_for_test(root)?;
    let missing = published(root, "http-missing", b"removed outside")?;
    let mut failed = published(root, "http-failed", b"someone else's data")?;
    failed.status = Status::Error;
    let ids = vec![missing.gid.clone(), failed.gid.clone()];
    journal
        .store
        .ingest(vec![missing.clone(), failed.clone()])?;
    journal.store.trash(&ids)?;
    fs::remove_file(&missing.path)?;
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids))?,
        Update::Edited(text) if text.contains("没有需要删除")
    ));
    assert_eq!(fs::read(&failed.path)?, b"someone else's data");
    assert!(Store::open(root)?.tasks().is_empty());
    Ok(())
}

#[test]
#[cfg(windows)]
fn busy_output_is_retryable_without_restarting_the_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut journal, events) = journal_for_test(dir.path())?;
    let task = published(dir.path(), "http-busy", b"busy")?;
    let ids = vec![task.gid.clone()];
    journal.store.ingest(vec![task.clone()])?;
    journal.store.trash(&ids)?;
    let reader = fs::File::open(&task.path)?;
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids.clone()))?,
        Update::Error(text) if text.contains("仅删除记录")
    ));
    assert!(task.path.is_file());
    assert_eq!(Store::open(dir.path())?.tasks().len(), 1);
    drop(reader);
    assert!(matches!(
        edit(&mut journal, &events, Request::Purge(ids))?,
        Update::Edited(_)
    ));
    assert!(!task.path.exists());
    assert!(Store::open(dir.path())?.tasks().is_empty());
    Ok(())
}

#[test]
fn live_archive_waits_for_ack_and_a_failed_purge_does_not_stop_the_worker() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut journal, updates) = journal_for_test(dir.path())?;
    let task = published(dir.path(), "http-live", b"keep")?;
    let ids = vec![task.gid.clone()];
    journal.store.ingest(vec![task.clone()])?;
    let (commands, engine) = mpsc::channel();
    journal.edit(Request::Archive(ids.clone()), &commands)?;
    assert!(matches!(engine.try_recv()?, Command::Remove(gids) if gids == ids));
    assert!(journal.store.live(&task.gid));
    assert!(updates.try_recv().is_err());
    journal.record(Event::Removed(ids.clone()), Some(&commands))?;
    assert!(matches!(updates.try_recv()?, Update::Refresh(_)));
    assert!(matches!(updates.try_recv()?, Update::Removed(1)));
    assert_eq!(fs::read(&task.path)?, b"keep");
    fs::write(&task.path, b"changed after archiving")?;
    let (requests, inbox) = mpsc::channel();
    let (_worker, events) = mpsc::channel();
    requests.send(Request::Purge(ids.clone()))?;
    requests.send(Request::Forget(ids))?;
    requests.send(Request::Engine(Command::Shutdown))?;
    journal.serve(inbox, &commands, &events)?;
    assert!(matches!(updates.try_recv()?, Update::Refresh(c) if c.tasks().len() == 1));
    assert!(matches!(updates.try_recv()?, Update::Error(_)));
    assert!(matches!(updates.try_recv()?, Update::Removed(0)));
    assert!(matches!(updates.try_recv()?, Update::Refresh(c) if c.tasks().is_empty()));
    assert!(matches!(updates.try_recv()?, Update::Edited(_)));
    assert!(updates.try_recv().is_err() && engine.try_recv().is_err());
    assert_eq!(fs::read(&task.path)?, b"changed after archiving");
    Ok(())
}
