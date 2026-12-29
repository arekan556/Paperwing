use super::{tests::journal_for_test, *};
use crate::file_rules;
use std::{fs, path::Path};

const SOURCE: &str = "https://example.org/file.zip";

fn item(root: &Path) -> Submission {
    Submission {
        source: SOURCE.into(),
        directory: root.join("selected"),
        filename: None,
        files: None,
        paused: true,
    }
}

fn request(root: &Path, receipt: &str) -> Request {
    Request::ReceiveBatch(vec![row(root, SOURCE, &[receipt])])
}

fn draft(root: &Path) -> Result<String> {
    draft_for(root, SOURCE)
}

fn draft_for(root: &Path, source: &str) -> Result<String> {
    let id = bridge::test_capture(root, source)?;
    let incoming = bridge::take(root)?.expect("draft");
    assert_eq!(incoming.receipt.as_ref(), Some(&id));
    assert_eq!(incoming.links, source);
    Ok(id)
}

fn admitted(source: &str) -> Task {
    Task {
        gid: "http-captured".into(),
        source: source.into(),
        name: "file.zip".into(),
        status: Status::Paused,
        ..Default::default()
    }
}

const OTHER: &str = "https://example.org/other/file.zip";
const CLIP: &str = "https://example.org/manual.txt";

#[test]
fn incoming_magnet_selection_claims_original_and_commits_only_selected_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let original = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=folder";
    let expected = format!("{original}&so=0,2-3");
    // Protocol drafts do not claim browser transfers. A direct HTTP item
    // added alongside one must still receive its own exact receipt.
    let receipt = draft_for(root, SOURCE)?;
    let mut submit = row(root, original, &[]);
    submit.item.files = Some(vec![0, 2, 3]);
    journal.edit(
        Request::ReceiveBatch(vec![submit, row(root, SOURCE, &[&receipt])]),
        &tx,
    )?;
    let Command::Add(items) = engine.try_recv()? else {
        panic!("no add");
    };
    assert_eq!(items[0].source, expected);
    assert_eq!(items[0].files.as_deref(), Some([0, 2, 3].as_slice()));
    journal.record(
        Event::Added(vec!["bt-choice".into(), "http-direct".into()]),
        None,
    )?;
    assert_eq!(bridge::test_status(root, &receipt)?, "pending");
    journal.record(
        Event::Snapshot(vec![
            snapshot_task("bt-choice", &expected),
            snapshot_task("http-direct", SOURCE),
        ]),
        None,
    )?;
    assert_eq!(bridge::test_status(root, &receipt)?, "accepted");
    check_batch_result(&updates, 2, false);
    Ok(())
}

#[test]
fn incoming_magnet_selection_rejects_empty_or_duplicate_rows_before_dispatch() -> Result<()> {
    for files in [vec![], vec![1, 1], vec![1, 0], vec![65536]] {
        let dir = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(dir.path())?;
        let (tx, engine) = mpsc::channel();
        let mut submit = row(
            dir.path(),
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            &[],
        );
        submit.item.files = Some(files);
        journal.edit(Request::ReceiveBatch(vec![submit]), &tx)?;
        assert!(engine.try_recv().is_err());
        check_batch_result(&updates, 0, true);
    }
    Ok(())
}

fn row(root: &Path, source: &str, receipts: &[&str]) -> IncomingTask {
    IncomingTask {
        item: Submission {
            source: source.into(),
            ..item(root)
        },
        receipts: receipts.iter().map(|id| id.to_string()).collect(),
        independent: receipts.is_empty(),
    }
}

fn snapshot_task(gid: &str, source: &str) -> Task {
    Task {
        gid: gid.into(),
        ..admitted(source)
    }
}

fn check_batch_result(updates: &Receiver<Update>, count: usize, failed: bool) {
    let mut added = Vec::new();
    let mut error = false;
    for update in updates.try_iter() {
        match update {
            Update::Error(_) => error = true,
            Update::Added(n) => added.push(n),
            _ => {}
        }
    }
    assert_eq!(added, [count]);
    assert_eq!(error, failed);
}

#[test]
fn incoming_batch_groups_receipts_and_waits_for_a_committed_mixed_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let mut settings = journal.store.settings().clone();
    settings.directory = root.join("default");
    settings.extra.files.categorize = true;
    settings.extra.files.remember = true;
    journal.store.save_settings(&settings)?;
    let base = item(root).directory;
    fs::create_dir_all(&base)?;
    let first = draft(root)?;
    let again = draft(root)?;
    let other = draft_for(root, OTHER)?;
    let mut manual = row(root, CLIP, &[]);
    manual.item.paused = false;
    journal.edit(
        Request::ReceiveBatch(vec![
            row(root, SOURCE, &[&first, &again]),
            manual,
            row(root, OTHER, &[&other]),
        ]),
        &tx,
    )?;
    let Command::Add(items) = engine.try_recv()? else {
        panic!("expected a single add");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].directory, base.join("压缩包"));
    assert_eq!(items[1].source, CLIP);
    assert!(items[0].paused && !items[1].paused && items[2].paused);
    assert!(engine.try_recv().is_err());
    journal.record(
        Event::Added(vec!["http-b".into(), "http-a".into(), "http-clip".into()]),
        None,
    )?;
    assert!(updates.try_recv().is_err());
    for id in [&first, &again, &other] {
        assert!(!bridge::pending(root, id));
        assert_eq!(bridge::test_status(root, id)?, "pending");
    }
    assert_eq!(file_rules::initial(root, &settings), settings.directory);
    journal.record(
        Event::Snapshot(vec![
            snapshot_task("http-clip", CLIP),
            snapshot_task("http-a", SOURCE),
            snapshot_task("http-b", OTHER),
        ]),
        None,
    )?;
    check_batch_result(&updates, 3, false);
    assert_eq!(file_rules::initial(root, &settings), base);
    for id in [&first, &again, &other] {
        assert_eq!(bridge::test_status(root, id)?, "accepted");
    }
    Ok(())
}

#[test]
fn cancelled_browser_claim_cannot_veto_a_confirmed_manual_send() -> Result<()> {
    for cancel_before in [true, false] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (mut journal, updates) = journal_for_test(root)?;
        let (tx, engine) = mpsc::channel();
        // Check both the early pending test and a binding mismatch at claim time.
        let receipt = if cancel_before {
            draft(root)?
        } else {
            draft_for(root, OTHER)?
        };
        if cancel_before {
            bridge::finish(root, &receipt, false)?;
        }
        let mut mixed = row(root, SOURCE, &[&receipt]);
        mixed.independent = true;
        journal.edit(Request::ReceiveBatch(vec![mixed]), &tx)?;
        assert!(matches!(engine.try_recv()?, Command::Add(batch) if batch == [item(root)]));
        assert!(engine.try_recv().is_err());
        journal.record(Event::Added(vec!["http-captured".into()]), None)?;
        journal.record(Event::Snapshot(vec![admitted(SOURCE)]), None)?;
        check_batch_result(&updates, 1, false);
        assert_eq!(bridge::test_status(root, &receipt)?, "cancelled");
    }
    Ok(())
}

#[test]
fn incoming_batch_skips_revoked_and_edited_claims_without_losing_their_peers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let mut settings = journal.store.settings().clone();
    settings.extra.files.reject_duplicate = true;
    journal.store.save_settings(&settings)?;
    let first = draft(root)?;
    let again = draft(root)?;
    let revoked = draft_for(root, OTHER)?;
    let edited = draft(root)?;
    bridge::finish(root, &first, false)?;
    bridge::finish(root, &revoked, false)?;
    journal.edit(
        Request::ReceiveBatch(vec![
            row(root, OTHER, &[&revoked]),
            row(root, SOURCE, &[&first, &again]),
            row(root, CLIP, &[&edited]),
        ]),
        &tx,
    )?;
    assert!(matches!(engine.try_recv()?, Command::Add(batch) if batch == [item(root)]));
    assert!(engine.try_recv().is_err());
    journal.record(Event::Added(vec!["http-captured".into()]), None)?;
    journal.record(Event::Snapshot(vec![admitted(SOURCE)]), None)?;
    check_batch_result(&updates, 1, true);
    assert_eq!(bridge::test_status(root, &again)?, "accepted");
    for id in [&first, &revoked, &edited] {
        assert_eq!(bridge::test_status(root, id)?, "cancelled");
    }
    journal.edit(
        Request::ReceiveBatch(vec![row(root, OTHER, &[&revoked])]),
        &tx,
    )?;
    assert!(engine.try_recv().is_err());
    check_batch_result(&updates, 0, true);
    Ok(())
}

#[test]
fn incoming_batch_a_failed_receipt_does_not_block_another_for_the_same_task() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, _engine) = mpsc::channel();
    let expired = draft(root)?;
    let valid = draft(root)?;
    let other = draft_for(root, OTHER)?;
    journal.edit(
        Request::ReceiveBatch(vec![
            row(root, SOURCE, &[&expired, &valid]),
            row(root, OTHER, &[&other]),
        ]),
        &tx,
    )?;
    journal.record(Event::Added(vec!["http-a".into(), "http-b".into()]), None)?;
    bridge::finish(root, &expired, false)?;
    journal.record(
        Event::Snapshot(vec![
            snapshot_task("http-b", OTHER),
            snapshot_task("http-a", SOURCE),
        ]),
        None,
    )?;
    // The dialog dismisses after full success. Report the receipt warning
    // afterwards so it is still visible once the dialog is gone.
    assert!(matches!(updates.try_recv()?, Update::Added(2)));
    assert!(matches!(updates.try_recv()?, Update::Error(_)));
    assert!(matches!(updates.try_recv()?, Update::Refresh(_)));
    assert!(updates.try_recv().is_err());
    assert_eq!(bridge::test_status(root, &expired)?, "cancelled");
    for id in [&valid, &other] {
        assert_eq!(bridge::test_status(root, id)?, "accepted");
    }
    Ok(())
}

#[test]
fn incoming_batch_partially_succeeds_only_for_acknowledged_live_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, _engine) = mpsc::channel();
    let first = draft(root)?;
    let again = draft(root)?;
    let other = draft_for(root, OTHER)?;
    let failed = draft_for(root, CLIP)?;
    journal.edit(
        Request::ReceiveBatch(vec![
            row(root, SOURCE, &[&first, &again]),
            row(root, OTHER, &[&other]),
            row(root, CLIP, &[&failed]),
        ]),
        &tx,
    )?;
    journal.record(Event::Added(vec!["http-c".into(), "http-b".into()]), None)?;
    journal.record(
        Event::Snapshot(vec![
            snapshot_task("http-unrelated", SOURCE),
            snapshot_task("http-b", OTHER),
            Task {
                status: Status::Error,
                ..snapshot_task("http-c", CLIP)
            },
        ]),
        None,
    )?;
    check_batch_result(&updates, 1, true);
    assert_eq!(bridge::test_status(root, &other)?, "accepted");
    for id in [&first, &again, &failed] {
        assert_eq!(bridge::test_status(root, id)?, "cancelled");
    }
    Ok(())
}

#[test]
fn incoming_batch_disconnect_releases_every_claim_and_preserves_ack_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    for acknowledged in [true, false] {
        let first = draft(root)?;
        let other = draft_for(root, OTHER)?;
        journal.edit(
            Request::ReceiveBatch(vec![
                row(root, SOURCE, &[&first]),
                row(root, OTHER, &[&other]),
            ]),
            &tx,
        )?;
        if acknowledged {
            journal.record(Event::Added(vec!["http-a".into(), "http-b".into()]), None)?;
        }
        journal.record(Event::Offline("offline".into()), None)?;
        assert_eq!(bridge::test_status(root, &first)?, "cancelled");
        assert_eq!(bridge::test_status(root, &other)?, "cancelled");
        journal.edit(Request::Engine(Command::Add(vec![item(root)])), &tx)?;
        if !acknowledged {
            journal.record(Event::Added(vec![]), None)?;
        }
        check_batch_result(&updates, 0, true);
        journal.record(Event::Added(vec!["http-next".into()]), None)?;
        check_batch_result(&updates, 1, false);
    }
    drop(engine);
    let first = draft(root)?;
    let again = draft(root)?;
    let request = Request::ReceiveBatch(vec![row(root, SOURCE, &[&first, &again])]);
    assert!(journal.edit(request, &tx).is_err());
    assert_eq!(bridge::test_status(root, &first)?, "cancelled");
    assert_eq!(bridge::test_status(root, &again)?, "cancelled");
    check_batch_result(&updates, 0, true);
    Ok(())
}

#[test]
fn incoming_batch_rejects_every_receipt_on_failed_commit_or_preflight() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let mut settings = journal.store.settings().clone();
    settings.extra.files.reject_duplicate = true;
    journal.store.save_settings(&settings)?;
    let db = rusqlite::Connection::open(root.join("history.db"))?;
    db.execute_batch(
        "CREATE TRIGGER refuse_batch BEFORE INSERT ON download_history
         BEGIN SELECT RAISE(ABORT,'read only'); END;",
    )?;
    for source in [OTHER, CLIP] {
        let first = draft(root)?;
        let other = draft_for(root, source)?;
        journal.edit(
            Request::ReceiveBatch(vec![
                row(root, SOURCE, &[&first]),
                row(root, source, &[&other]),
            ]),
            &tx,
        )?;
        if source == OTHER {
            // Both URLs would save to file.zip. The batch rule rejects both.
            assert!(engine.try_recv().is_err());
        } else {
            assert!(matches!(engine.try_recv()?, Command::Add(items) if items.len() == 2));
            journal.record(Event::Added(vec!["http-a".into(), "http-b".into()]), None)?;
            let snapshot = vec![
                snapshot_task("http-a", SOURCE),
                snapshot_task("http-b", CLIP),
            ];
            assert!(journal.record(Event::Snapshot(snapshot), None).is_err());
        }
        assert_eq!(bridge::test_status(root, &first)?, "cancelled");
        assert_eq!(bridge::test_status(root, &other)?, "cancelled");
        check_batch_result(&updates, 0, true);
    }
    Ok(())
}

#[test]
fn browser_ack_waits_for_its_own_committed_snapshot_across_interleaved_events() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let id = draft(root)?;
    journal.edit(Request::Engine(Command::Add(vec![item(root)])), &tx)?;
    journal.edit(request(root, &id), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Add(_)));
    assert!(matches!(engine.try_recv()?, Command::Add(_)));
    assert!(!bridge::pending(root, &id));
    journal.record(Event::Added(vec!["http-previous".into()]), None)?;
    assert!(matches!(updates.try_recv()?, Update::Added(1)));
    journal.record(Event::Snapshot(vec![]), None)?;
    assert!(matches!(updates.try_recv()?, Update::Refresh(_)));
    journal.record(Event::Error("unrelated".into()), None)?;
    assert!(matches!(updates.try_recv()?, Update::Error(_)));
    journal.record(Event::Added(vec!["http-captured".into()]), None)?;
    assert!(updates.try_recv().is_err());
    assert_eq!(bridge::test_status(root, &id)?, "pending");
    journal.record(Event::Snapshot(vec![admitted(SOURCE)]), None)?;
    assert_eq!(bridge::test_status(root, &id)?, "accepted");
    assert!(matches!(updates.try_recv()?, Update::Added(1)));
    assert_eq!(journal.store.tasks()[0].source, SOURCE);
    Ok(())
}

#[test]
fn cancelled_and_duplicate_claims_never_submit_a_second_command() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let cancelled = draft(root)?;
    bridge::finish(root, &cancelled, false)?;
    journal.edit(request(root, &cancelled), &tx)?;
    assert!(matches!(updates.try_recv()?, Update::Error(_)));
    assert!(matches!(updates.try_recv()?, Update::Added(0)));
    assert!(engine.try_recv().is_err());
    let id = draft(root)?;
    journal.edit(request(root, &id), &tx)?;
    journal.edit(request(root, &id), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Add(_)));
    assert!(engine.try_recv().is_err());
    assert_eq!(bridge::test_status(root, &id)?, "pending");
    journal.record(Event::Added(vec![]), None)?;
    assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    Ok(())
}

#[test]
fn an_edited_source_cannot_cancel_the_original_browser_transfer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let id = draft(root)?;
    let mut changed = item(root);
    changed.source = "https://example.org/edited.zip".into();
    journal.edit(
        Request::ReceiveBatch(vec![IncomingTask {
            receipts: vec![id.clone()],
            item: changed,
            independent: false,
        }]),
        &tx,
    )?;
    assert!(engine.try_recv().is_err());
    assert!(matches!(updates.try_recv()?, Update::Error(_)));
    assert!(matches!(updates.try_recv()?, Update::Added(0)));
    assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    Ok(())
}

#[test]
fn wrong_or_failed_task_missing_snapshot_and_worker_disconnect_release_browser() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, _updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    for event in [
        Event::Snapshot(vec![admitted("https://example.org/other.zip")]),
        Event::Snapshot(vec![Task {
            status: Status::Error,
            ..admitted(SOURCE)
        }]),
        Event::Snapshot(vec![]),
        Event::Offline("offline".into()),
    ] {
        let id = draft(root)?;
        journal.edit(request(root, &id), &tx)?;
        journal.record(Event::Added(vec!["http-captured".into()]), None)?;
        journal.record(event, None)?;
        assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    }
    drop(engine);
    let id = draft(root)?;
    assert!(journal.edit(request(root, &id), &tx).is_err());
    assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    Ok(())
}

#[test]
fn failed_sqlite_commit_returns_control_to_the_browser() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, _updates) = journal_for_test(root)?;
    let (tx, _engine) = mpsc::channel();
    let id = draft(root)?;
    journal.edit(request(root, &id), &tx)?;
    journal.record(Event::Added(vec!["http-captured".into()]), None)?;
    let db = rusqlite::Connection::open(root.join("history.db"))?;
    db.execute_batch(
        "CREATE TRIGGER refuse_capture BEFORE INSERT ON download_history
        BEGIN SELECT RAISE(ABORT,'read only'); END;",
    )?;
    assert!(
        journal
            .record(Event::Snapshot(vec![admitted(SOURCE)]), None)
            .is_err()
    );
    assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    assert!(journal.store.tasks().is_empty());
    Ok(())
}

#[test]
fn preflight_fails_locally_and_retries_bypass_new_file_rules() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let mut settings = journal.store.settings().clone();
    settings.directory = root.join("default");
    settings.extra.files.categorize = true;
    settings.extra.files.remember = true;
    settings.extra.files.reject_duplicate = true;
    journal.store.save_settings(&settings)?;
    let original = item(root);
    let folder = original.directory.join("压缩包");
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("file.zip"), b"existing")?;
    let (tx, engine) = mpsc::channel();
    let id = draft(root)?;
    for op in [
        request(root, &id),
        Request::Engine(Command::Add(vec![original.clone()])),
    ] {
        journal.edit(op, &tx)?;
        assert!(matches!(updates.try_recv()?, Update::Error(_)));
        assert!(matches!(updates.try_recv()?, Update::Added(0)));
        assert!(engine.try_recv().is_err());
    }
    assert_eq!(bridge::test_status(root, &id)?, "cancelled");
    journal.edit(
        Request::Retry("old".into(), Command::Add(vec![original.clone()])),
        &tx,
    )?;
    assert!(matches!(engine.try_recv()?, Command::Add(items) if items[0] == original));
    journal.record(Event::Added(vec![]), None)?;
    fs::remove_file(folder.join("file.zip"))?;
    for accepted in [false, true] {
        journal.edit(Request::Engine(Command::Add(vec![original.clone()])), &tx)?;
        assert!(matches!(engine.try_recv()?, Command::Add(items) if items[0].directory == folder));
        assert_eq!(file_rules::initial(root, &settings), settings.directory);
        let gids = if accepted {
            vec!["http-ok".into()]
        } else {
            vec![]
        };
        journal.record(Event::Added(gids), None)?;
    }
    assert_eq!(file_rules::initial(root, &settings), original.directory);
    Ok(())
}

#[test]
fn closing_releases_delivered_drafts_but_drains_submitted_ones() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let store = Store::open(root)?;
    let submitted = bridge::test_capture(root, SOURCE)?;
    let ignored = bridge::test_capture(root, "https://example.org/ignored.zip")?;
    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    let profile = root.to_owned();
    let worker = thread::spawn(move || run(profile, store, input, out));
    let mut seen = HashSet::new();
    while seen.len() < 2 {
        if let Update::Browser(incoming) = updates.recv_timeout(Duration::from_secs(5))? {
            seen.insert(incoming.receipt.expect("automatic draft"));
        }
    }
    assert!(seen.contains(&submitted) && seen.contains(&ignored));
    drop(updates);
    tx.send(request(root, &submitted)).expect("capture");
    drop(tx);
    worker.join().expect("manager")?;
    assert_eq!(bridge::test_status(root, &submitted)?, "accepted");
    assert_eq!(bridge::test_status(root, &ignored)?, "cancelled");
    Ok(())
}

#[test]
fn close_immediately_after_capture_drains_to_a_durable_task_and_original_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut store = Store::open(root)?;
    let mut settings = store.settings().clone();
    settings.directory = root.join("default");
    settings.extra.files.categorize = true;
    settings.extra.files.remember = true;
    store.save_settings(&settings)?;
    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    drop(updates);
    let id = draft(root)?;
    tx.send(request(root, &id)).expect("capture");
    tx.send(Request::Engine(Command::Shutdown))
        .expect("shutdown");
    run(root.to_owned(), store, input, out)?;
    let reopened = Store::open(root)?;
    assert_eq!(bridge::test_status(root, &id)?, "accepted");
    assert_eq!(reopened.tasks().len(), 1);
    let task = &reopened.tasks()[0];
    let original = item(root).directory;
    assert_eq!(task.path, original.join("压缩包").join("file.zip"));
    assert_eq!(file_rules::initial(root, &settings), original);

    // History is deliberately retired on open. Only a fresh, live engine
    // snapshot can prove that the actual paused transfer survived restart.
    let gid = task.gid.clone();
    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    tx.send(Request::Engine(Command::Shutdown))
        .expect("shutdown");
    run(root.to_owned(), reopened, input, out)?;
    assert!(updates.try_iter().any(|event| matches!(
        event, Update::Refresh(catalog) if catalog.live(&gid)
            && catalog.tasks().iter().any(|task| task.gid == gid && task.status == Status::Paused)
    )));
    Ok(())
}

#[test]
fn progress_tracks_only_the_committed_capture_through_changes_and_removal() -> Result<()> {
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (mut journal, _updates) = journal_for_test(root)?;
    let (tx, _engine) = mpsc::channel();
    let id = draft(root)?;
    let other = draft_for(root, OTHER)?;
    let unknown = uuid::Uuid::new_v4().simple().to_string();
    let query = || bridge::test_progress(root, &[&unknown, &id, &id]);
    let empty = json!({"ok":true, "items":[]});
    journal.edit(
        Request::ReceiveBatch(vec![row(root, SOURCE, &[&id]), row(root, OTHER, &[&other])]),
        &tx,
    )?;
    journal.record(
        Event::Added(vec!["http-b".into(), "http-captured".into()]),
        None,
    )?;
    assert_eq!(query()?, empty);
    for (status, done, total, state) in [
        (Status::Waiting, 0, None, "queued"),
        (Status::Active, 7, Some(20), "running"),
        (Status::Paused, 12, Some(20), "paused"),
        (Status::Error, 13, Some(20), "failed"),
        (Status::Complete, 20, Some(20), "completed"),
    ] {
        journal.record(
            Event::Snapshot(vec![
                Task {
                    done: 999,
                    ..snapshot_task("http-b", OTHER)
                },
                Task {
                    done: 555,
                    ..snapshot_task("http-unrelated", SOURCE)
                },
                Task {
                    status,
                    done,
                    total: total.unwrap_or(0),
                    ..admitted(SOURCE)
                },
            ]),
            None,
        )?;
        assert_eq!(
            query()?,
            json!({"ok":true, "items":[
                {"receipt":id, "state":state, "done":done, "total":total}
            ]})
        );
    }
    journal.record(Event::Removed(vec!["http-captured".into()]), None)?;
    assert_eq!(
        query()?,
        json!({"ok":true, "items":[
            {"receipt":id, "state":"cancelled", "done":20, "total":20}
        ]})
    );
    journal.edit(Request::Forget(vec!["http-captured".into()]), &tx)?;
    assert_eq!(query()?, empty);
    assert_eq!(bridge::test_status(root, &id)?, "accepted");
    Ok(())
}
