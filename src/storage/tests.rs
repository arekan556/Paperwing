use super::*;
use tempfile::tempdir;

mod recycle;

#[test]
fn invalid_or_unavailable_feed_does_not_disable_transfers() -> Result<()> {
    let dir = tempdir()?;
    let db = Store::open(dir.path())?;
    drop(db);
    for source in ["", "http://invalid.local/feed"] {
        let data = serde_json::json!({"concurrent":3,"extra":{"updates":{"automatic":true,"source":source}}});
        let conn = Connection::open(dir.path().join("history.db"))?;
        conn.execute(
            "INSERT OR REPLACE INTO gpui_settings(id, data) VALUES(1,?1)",
            [data.to_string()],
        )?;
        drop(conn);
        let store = Store::open(dir.path())?;
        assert_eq!(store.settings().concurrent, 3);
        let updates = &store.settings().extra.updates;
        if !source.is_empty() || crate::preferences::feed(updates.source()).is_err() {
            assert!(!updates.automatic);
        }
    }
    Ok(())
}

#[cfg(not(windows))]
#[test]
fn imported_windows_feed_is_inert_and_does_not_block_settings_changes() -> Result<()> {
    let dir = tempdir()?;
    drop(Store::open(dir.path())?);
    let source = "https://example.org/manifest.json";
    let data = serde_json::json!({"extra":{"updates":{"automatic":true,"source":source}}});
    let conn = Connection::open(dir.path().join("history.db"))?;
    conn.execute(
        "INSERT OR REPLACE INTO gpui_settings(id, data) VALUES(1,?1)",
        [data.to_string()],
    )?;
    drop(conn);
    let store = Store::open(dir.path())?;
    let updates = &store.settings().extra.updates;
    assert_eq!(updates.source, source);
    assert!(!updates.automatic);
    store.settings().extra.validate()?;
    Ok(())
}

fn sample(gid: &str, status: Status) -> Task {
    Task {
        gid: gid.into(),
        name: "资料 100%.txt".into(),
        source: "https://example.invalid/a%20b".into(),
        status,
        created: 42,
        ..Default::default()
    }
}

fn row<'a>(store: &'a Store, gid: &str) -> &'a Task {
    store.tasks().iter().find(|t| t.gid == gid).expect("task")
}

fn write_count(store: &Store) -> rusqlite::Result<i64> {
    store
        .db
        .query_row("SELECT total_changes()", [], |row| row.get(0))
}

#[test]
fn appearance_is_optional_and_survives_changes_to_download_settings() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    assert_eq!(store.transparency(), 50);
    assert!(store.sounds_enabled());
    let mut settings = Settings {
        directory: dir.path().join("downloads"),
        concurrent: 2,
        ..Default::default()
    };
    store.save_settings(&settings)?;
    assert_eq!(
        store.db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='gpui_appearance'",
            [],
            |row| row.get::<_, usize>(0),
        )?,
        0
    );
    for value in [0, 100, 50, 37] {
        store.save_appearance(value, true)?;
        assert_eq!(store.settings(), &settings);
        settings.concurrent += 1;
        store.save_settings(&settings)?;
        drop(store);
        store = Store::open(dir.path())?;
        assert_eq!(store.transparency(), value);
        assert!(store.sounds_enabled());
        assert_eq!(store.settings(), &settings);
    }
    Ok(())
}

#[test]
fn mute_survives_restart_and_is_independent_of_transparency() -> Result<()> {
    let dir = tempdir()?;
    for (value, sound) in [
        (0, false),
        (100, false),
        (100, true),
        (0, true),
        (50, false),
    ] {
        Store::open(dir.path())?.save_appearance(value, sound)?;
        let reopened = Store::open(dir.path())?;
        assert_eq!(reopened.transparency(), value);
        assert_eq!(reopened.sounds_enabled(), sound);
    }
    Ok(())
}

#[test]
fn second_tab_write_failure_rolls_back_the_first_tab_too() -> Result<()> {
    let dir = tempdir()?;
    let old = Settings {
        directory: dir.path().join("before"),
        ..Default::default()
    };
    let next = Settings {
        directory: dir.path().join("after"),
        ..old.clone()
    };
    let mut store = Store::open(dir.path())?;
    store.save_preferences(Some(&old), Some((25, true)))?;
    store.db.execute_batch(
        "CREATE TEMP TRIGGER reject_appearance BEFORE UPDATE ON gpui_appearance
         BEGIN SELECT RAISE(ABORT,'appearance rejected'); END;",
    )?;
    assert!(
        store
            .save_preferences(Some(&next), Some((90, false)))
            .is_err()
    );
    assert_eq!(store.settings(), &old);
    assert_eq!(store.transparency(), 25);
    assert!(store.sounds_enabled());
    drop(store);
    let reopened = Store::open(dir.path())?;
    assert_eq!(reopened.settings(), &old);
    assert_eq!(reopened.transparency(), 25);
    assert!(reopened.sounds_enabled());
    Ok(())
}

#[test]
fn invalid_or_failed_appearance_writes_leave_the_saved_value_intact() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.save_appearance(72, false)?;
    assert!(store.save_appearance(101, true).is_err());
    assert!(store.save_appearance(255, true).is_err());
    store.db.execute_batch("PRAGMA query_only=ON")?;
    assert!(store.save_appearance(0, true).is_err());
    assert_eq!(store.transparency(), 72);
    assert!(!store.sounds_enabled());
    drop(store);
    let reopened = Store::open(dir.path())?;
    assert_eq!(reopened.transparency(), 72);
    assert!(!reopened.sounds_enabled());
    Ok(())
}

#[test]
fn progress_is_visible_without_rewriting_history_and_terminal_bytes_survive_restart() -> Result<()>
{
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut running = sample("a", Status::Active);
    running.total = 723;
    store.ingest(vec![running.clone()])?;
    let before = write_count(&store)?;
    running.done = 529;
    running.speed = 1000;
    running.upload = 700;
    running.connections = 4;
    store.ingest(vec![running.clone()])?;
    assert_eq!(store.tasks(), &[running.clone()]);
    assert_eq!(write_count(&store)?, before);

    store.disconnected();
    assert!(!store.live("a"));
    let offline = row(&store, "a");
    assert_eq!(
        (
            offline.done,
            offline.speed,
            offline.upload,
            offline.connections
        ),
        (529, 0, 0, 0)
    );
    assert_eq!(offline.status, Status::Active);
    running.status = Status::Complete;
    running.done = running.total;
    clear_rates(&mut running);
    store.ingest(vec![running.clone()])?;
    assert!(store.live("a"));
    let after = write_count(&store)?;
    assert!(after > before);
    store.ingest(vec![running.clone()])?;
    assert_eq!(write_count(&store)?, after);
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.tasks(), &[running]);
    assert!(!store.live("a"));
    Ok(())
}

#[test]
fn bt_reselect_persists_only_the_file_filter_across_restarts() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut task = sample("bt-existing", Status::Paused);
    let base = "magnet:?xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584&dn=keep%20name&tr=https%3A%2F%2Ftracker.invalid%2Fa%3Fx%3D1";
    task.source = format!("{base}&so=2#part");
    task.total = 128;
    store.ingest(vec![task.clone()])?;

    // The size may stay constant when swapping two files of equal length.
    for suffix in ["&so=4", "&so=2-4", "", "&so=0,4"] {
        task.source = format!("{base}{suffix}#part");
        store.ingest(vec![task.clone()])?;
        assert_eq!(row(&store, &task.gid).source, task.source);
        drop(store);
        store = Store::open(dir.path())?;
        assert_eq!(store.tasks().len(), 1);
        assert_eq!(row(&store, &task.gid).source, task.source);
    }
    Ok(())
}

#[test]
fn bt_reselect_does_not_replace_unrelated_sources_or_signed_parameters() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut old = sample("bt-existing", Status::Paused);
    old.source = "magnet:?xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584&dn=keep%20name&tr=https%3A%2F%2Ftracker.invalid%2Fa&so=2#part".into();
    store.ingest(vec![old.clone()])?;
    let next = old.source.replace("so=2", "so=4");
    for source in [
        next.replace("636c5242", "636c5243"),
        next.replace("keep%20name", "keep+name"),
        next.replace("%2F", "%2f"),
        next.replace("#part", "#other"),
        next.replace("so=4", "so=4&so=6"),
        next.replace("so=4", "so=8-1"),
        String::new(),
    ] {
        store.ingest(vec![Task {
            source,
            ..old.clone()
        }])?;
        assert_eq!(row(&store, &old.gid).source, old.source);
    }
    old.gid = "bt-restored".to_owned();
    old.source = dir.path().join("本地.torrent").display().to_string();
    store.ingest(vec![old.clone()])?;
    store.ingest(vec![Task {
        source: next,
        ..old.clone()
    }])?;
    assert_eq!(row(&store, &old.gid).source, old.source);
    Ok(())
}

#[test]
fn missing_transfers_are_retryable_and_seeding_files_remain_complete() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut torrent = sample("torrent", Status::Paused);
    torrent.source = dir
        .path()
        .join("本地.torrent")
        .to_string_lossy()
        .into_owned();
    torrent.path = dir.path().join("下载");
    store.ingest(vec![torrent.clone(), sample("bt", Status::Seeding)])?;
    drop(store);
    let mut store = Store::open(dir.path())?;
    assert_eq!(row(&store, "torrent").status, Status::Error);
    assert_eq!(row(&store, "bt").status, Status::Complete);
    let mut restored = sample("torrent", Status::Active);
    restored.created = 9999;
    restored.source = "magnet:?xt=urn:btih:example".into();
    store.ingest(vec![restored, sample("bt", Status::Seeding)])?;
    let actual = row(&store, "torrent");
    assert_eq!(actual.source, torrent.source);
    assert_eq!(actual.path, torrent.path);
    assert_eq!(actual.created, torrent.created);
    assert_eq!(actual.status, Status::Active);
    store.ingest(Vec::new())?;
    assert_eq!(row(&store, "bt").status, Status::Complete);
    assert_eq!(row(&store, "torrent").status, Status::Error);
    assert!(!row(&store, "torrent").error.is_empty());
    assert!(!store.live("torrent"));
    Ok(())
}

#[test]
fn trash_keeps_zero_byte_completion_distinct_from_unstarted_tasks_and_never_touches_files()
-> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut downloaded = sample("complete", Status::Complete);
    downloaded.path = dir.path().join(&downloaded.name);
    std::fs::write(&downloaded.path, [])?;
    let ids = vec!["complete".into(), "waiting".into(), "complete".into()];
    let jobs = vec![downloaded.clone(), sample("waiting", Status::Waiting)];
    store.ingest(jobs.clone())?;
    store.trash(&ids)?;
    store.ingest(jobs.clone())?;
    assert!(
        store
            .tasks()
            .iter()
            .all(|t| t.status == Status::Removed && !store.live(&t.gid))
    );
    drop(store);
    let mut store = Store::open(dir.path())?;
    store.restore(&ids)?;
    store.ingest(jobs.clone())?;
    assert_eq!(row(&store, "complete").status, Status::Complete);
    assert_eq!(row(&store, "waiting").status, Status::Error);
    store.trash(&ids)?;
    store.forget(&ids)?;
    drop(store);
    let mut store = Store::open(dir.path())?;
    store.ingest(jobs)?;
    assert!(store.tasks().is_empty());
    assert!(downloaded.path.is_file());
    Ok(())
}

#[test]
fn retry_uses_new_gid_and_old_stopped_results_cannot_reappear() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let failed = sample("old", Status::Error);
    let retry = sample("new", Status::Active);
    store.ingest(vec![failed.clone()])?;
    store.forget(&["old".into()])?;
    store.ingest(vec![failed, retry.clone()])?;
    assert_eq!(store.tasks(), &[retry]);
    assert!(store.live("new"));
    assert!(!store.live("old"));
    Ok(())
}

#[test]
fn ties_are_stable_across_polls_and_reopens_and_duplicate_queue_entries_collapse() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let a = sample("a", Status::Complete);
    let b = sample("b", Status::Complete);
    let mut c = sample("c", Status::Complete);
    c.created += 1;
    store.ingest(vec![
        b.clone(),
        sample("a", Status::Active),
        c.clone(),
        a.clone(),
    ])?;
    let expected = vec![c, a, b];
    assert_eq!(store.tasks(), expected);
    store.ingest(expected.iter().rev().cloned().collect())?;
    assert_eq!(store.tasks(), expected);
    drop(store);
    assert_eq!(Store::open(dir.path())?.tasks(), expected);
    Ok(())
}

#[test]
fn an_aborted_batch_changes_neither_sqlite_nor_the_visible_list() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let jobs = vec![sample("a", Status::Complete), sample("b", Status::Complete)];
    store.ingest(jobs.clone())?;
    store.db.execute_batch(
        "CREATE TEMP TRIGGER fail_second AFTER UPDATE ON download_history
         WHEN (SELECT count(*) FROM download_history WHERE status='removed')=2
         BEGIN SELECT RAISE(ABORT,'failed write'); END;",
    )?;
    assert!(store.trash(&["a".into(), "b".into()]).is_err());
    assert_eq!(store.tasks(), jobs);
    assert!(store.live("a") && store.live("b"));
    assert!(store.ingest(vec![sample("", Status::Complete)]).is_err());
    assert_eq!(store.tasks(), jobs);
    drop(store);
    let mut store = Store::open(dir.path())?;
    assert_eq!(store.tasks(), jobs);
    store.ingest(jobs)?;
    assert!(store.live("a") && store.live("b"));
    Ok(())
}

#[test]
fn a_failed_snapshot_is_retried_without_publishing_a_partial_queue() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let running = sample("old", Status::Active);
    store.ingest(vec![running.clone()])?;
    store.db.execute_batch(
        "CREATE TEMP TRIGGER fail_insert AFTER INSERT ON download_history
         WHEN (SELECT count(*) FROM download_history)=3
         BEGIN SELECT RAISE(ABORT,'disk unavailable'); END;",
    )?;
    let snapshot = vec![
        sample("new", Status::Waiting),
        sample("new2", Status::Waiting),
    ];
    assert!(store.ingest(snapshot.clone()).is_err());
    assert!(store.live("old"));
    assert!(!store.live("new"));
    assert_eq!(store.tasks(), &[running]);
    let count: u32 = store
        .db
        .query_row("SELECT count(*) FROM download_history", [], |row| {
            row.get(0)
        })?;
    assert_eq!(count, 1);
    store.db.execute_batch("DROP TRIGGER fail_insert;")?;
    store.ingest(snapshot)?;
    assert!(!store.live("old"));
    assert!(store.live("new") && store.live("new2"));
    assert_eq!(row(&store, "old").status, Status::Error);
    assert_eq!(store.tasks().len(), 3);
    Ok(())
}

#[test]
#[cfg(windows)]
fn fresh_and_legacy_profiles_default_to_tray_without_silently_choosing() -> Result<()> {
    let folder = tempdir()?;
    let store = Store::open(folder.path())?;
    assert!(
        store.settings().close_to_tray,
        "tray should be selected before first close"
    );
    let encoded = serde_json::to_value(store.settings())?;
    assert_ne!(encoded["close_choice_made"], true);
    store.db.execute(
        "INSERT INTO gpui_settings(id, data) VALUES(1, ?1)",
        [r#"{"connections":8,"concurrent":3}"#],
    )?;
    drop(store);
    let loaded = Store::open(folder.path())?;
    assert!(loaded.settings().close_to_tray);
    assert_eq!(loaded.settings().connections, 8);
    assert_ne!(
        serde_json::to_value(loaded.settings())?["close_choice_made"],
        true
    );
    Ok(())
}

#[test]
fn first_close_both_choices_survive_database_round_trip() -> Result<()> {
    let root = tempdir()?;
    for choice in [false, true] {
        let mut store = Store::open(root.path())?;
        let input = serde_json::json!({
            "directory": root.path(),
            "close_to_tray": choice,
            "close_choice_made": true,
            "concurrent": 4,
        });
        store.save_settings(&serde_json::from_value(input)?)?;
        drop(store);
        let loaded = Store::open(root.path())?;
        assert_eq!(loaded.settings().close_to_tray, choice);
        let value = serde_json::to_value(loaded.settings())?;
        assert_eq!(value["close_to_tray"], choice);
        assert_eq!(value["close_choice_made"], true);
        assert_eq!(loaded.settings().concurrent, 4);
    }
    Ok(())
}

#[test]
fn rejected_or_corrupt_settings_never_replace_valid_settings_with_defaults() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let saved = Settings {
        directory: dir.path().join("下载"),
        concurrent: 32,
        connections: 1,
        upload_limit: 1_000_000 * 1024,
        download_limit: 512 * 1024,
        close_to_tray: true,
        close_choice_made: true,
        extra: Default::default(),
    };
    store.save_settings(&saved)?;
    for invalid in [
        Settings {
            concurrent: 33,
            ..saved.clone()
        },
        Settings {
            connections: 0,
            ..saved.clone()
        },
        Settings {
            upload_limit: u64::MAX,
            ..saved.clone()
        },
        Settings {
            directory: PathBuf::from("relative"),
            ..saved.clone()
        },
    ] {
        assert!(store.save_settings(&invalid).is_err());
        assert_eq!(store.settings(), &saved);
    }
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.settings(), &saved);
    store
        .db
        .execute("UPDATE gpui_settings SET data='broken'", [])?;
    drop(store);
    assert!(Store::open(dir.path()).is_err());
    let db = Connection::open(dir.path().join("history.db"))?;
    let data: String = db.query_row("SELECT data FROM gpui_settings", [], |row| row.get(0))?;
    assert_eq!(data, "broken");
    Ok(())
}

#[test]
fn malformed_history_is_left_in_place() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.ingest(vec![sample("a", Status::Complete)])?;
    store
        .db
        .execute("UPDATE download_history SET meta='invalid'", [])?;
    drop(store);
    assert!(Store::open(dir.path()).is_err());
    let db = Connection::open(dir.path().join("history.db"))?;
    let meta: String = db.query_row("SELECT meta FROM download_history", [], |row| row.get(0))?;
    assert_eq!(meta, "invalid");
    Ok(())
}

#[test]
fn foreign_older_and_newer_schemas_are_never_initialized_over_existing_content() -> Result<()> {
    for (id, version) in [
        (0, 0),
        (0, VERSION),
        (APPLICATION_ID, 0),
        (APPLICATION_ID, VERSION + 1),
    ] {
        let dir = tempdir()?;
        let path = dir.path().join("history.db");
        let db = Connection::open(&path)?;
        db.pragma_update(None, "application_id", id)?;
        db.pragma_update(None, "user_version", version)?;
        db.execute_batch(
            "CREATE TABLE download_submissions(value TEXT);
             INSERT INTO download_submissions VALUES('keep');",
        )?;
        drop(db);
        assert!(Store::open(dir.path()).is_err());
        let db = Connection::open(path)?;
        let value: String = db.query_row("SELECT value FROM download_submissions", [], |row| {
            row.get(0)
        })?;
        assert_eq!(value, "keep");
        let after: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(after, version);
    }
    Ok(())
}
