//! Real scheduler + a loopback proxy. Keep every body pending until explicitly
//! released so changing a limit cannot race a fast disk or a cached response.
use super::*;
use crate::engine::http::session::Session;

fn loaded(limit: u32) -> Result<Fixture> {
    let mut f = Fixture::new(vec![rule("example.invalid", 2, 4, 0)], 2, 8)?;
    f.worker.queue.admit(Submission {
        source: "http://example.invalid/gated".into(),
        directory: f.dir.path().join("downloads"),
        filename: Some("test.bin".into()),
        paused: true,
        files: None,
    })?;
    let path = &f.worker.path;
    f.worker.queue.save(path)?;
    let mut disk: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    disk["entries"][0]["task"]["http_limit"] = limit.into();
    fs::write(path, serde_json::to_vec(&disk)?)?;
    f.worker.queue = Session::load(path)?;
    Ok(f)
}

fn saved(f: &Fixture) -> Result<Option<u64>> {
    let queue: serde_json::Value = serde_json::from_slice(&fs::read(&f.worker.path)?)?;
    Ok(queue["entries"][0]["task"]["http_limit"].as_u64())
}

#[test]
fn paused_http_limit_survives_a_queue_load_and_save() -> Result<()> {
    let f = loaded(2)?;
    f.worker.queue.save(&f.worker.path)?;
    assert_eq!(saved(&f)?, Some(2));
    assert_eq!(f.task(0).status, Status::Paused);
    assert!(f.log.paths.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn restored_http_limit_caps_the_initial_body_requests() -> Result<()> {
    let mut f = loaded(1)?;
    let gid = f.task(0).gid.clone();
    f.worker.resume(vec![gid.clone()]);
    f.wait(|f| !f.log.ranges.lock().unwrap().is_empty() && f.task(0).connections > 0)?;
    assert_eq!(f.task(0).connections, 1);
    assert_eq!(
        f.worker.active[&gid]
            .progress
            .http_diagnostics()
            .unwrap()
            .limit,
        1
    );
    f.log.release.add_permits(4);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert!(fs::read(&f.task(0).path)? == vec![7; SIZE]);
    Ok(())
}

#[test]
fn running_http_limit_raises_then_drains_without_reprobing_or_restarting() -> Result<()> {
    let mut f = loaded(1)?;
    let id = f.task(0).gid.clone();
    f.worker.resume(vec![id.clone()]);
    f.wait(|f| f.log.ranges.lock().unwrap().len() == 1 && f.task(0).connections == 1)?;
    let original = f.worker.active[&id].progress.clone();
    f.worker.set_http_limit(&id, Some(2))?;
    assert_eq!(saved(&f)?, Some(2));
    f.wait(|f| f.log.ranges.lock().unwrap().len() == 2 && f.task(0).connections == 2)?;
    assert!(Arc::ptr_eq(&original, &f.worker.active[&id].progress));
    f.worker.set_http_limit(&id, Some(1))?;
    f.wait(|_| original.http_diagnostics().is_some_and(|d| d.limit == 1))?;
    f.log.release.add_permits(1);
    f.wait(|f| f.task(0).connections == 1 && f.task(0).done > 0)?;
    assert_eq!(f.log.ranges.lock().unwrap().len(), 2);
    let retained = f.task(0).done;
    f.worker.set_http_limit(&id, None)?;
    assert_eq!(saved(&f)?, None);
    f.wait(|f| f.log.ranges.lock().unwrap().len() == 3 && f.task(0).connections == 2)?;
    assert_eq!(original.http_diagnostics().unwrap().limit, 4, "site cap");
    assert!(f.task(0).done >= retained);
    f.log.release.add_permits(4);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert!(fs::read(&f.task(0).path)? == vec![7; SIZE]);
    assert_eq!(
        f.log.paths.lock().unwrap().len(),
        5,
        "one probe and four disjoint ranges"
    );
    let mut ranges = f.log.ranges.lock().unwrap().clone();
    ranges.sort_unstable();
    assert_eq!(
        ranges,
        (0..4)
            .map(|i| (i * SIZE / 4, (i + 1) * SIZE / 4))
            .collect::<Vec<_>>()
    );
    assert!(f.worker.set_http_limit(&id, Some(4)).is_err());
    Ok(())
}

#[test]
fn invalid_or_failed_http_limit_edit_does_not_change_the_live_job() -> Result<()> {
    let mut f = loaded(1)?;
    let id = f.task(0).gid.clone();
    f.worker.resume(vec![id.clone()]);
    f.wait(|f| f.log.ranges.lock().unwrap().len() == 1 && f.task(0).connections == 1)?;
    let path = f.worker.path.clone();
    let previous = fs::read(&path)?;
    for limit in [0, 3, 17] {
        assert!(f.worker.set_http_limit(&id, Some(limit)).is_err());
    }
    f.worker.path = f.dir.path().join("absent").join("queue.json");
    assert!(f.worker.set_http_limit(&id, Some(16)).is_err());
    f.worker.path = path.clone();
    assert_eq!(f.task(0).http_limit, Some(1));
    assert_eq!(fs::read(path)?, previous);
    f.log.release.add_permits(4);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert!(fs::read(&f.task(0).path)? == vec![7; SIZE]);
    Ok(())
}

#[test]
fn http_limit_matches_new_site_and_global_caps_without_forgetting_the_choice() -> Result<()> {
    let mut f = loaded(16)?;
    let id = f.task(0).gid.clone();
    f.worker.resume(vec![id.clone()]);
    f.wait(|f| f.task(0).connections == 2 && f.log.ranges.lock().unwrap().len() == 2)?;
    let progress = f.worker.active[&id].progress.clone();
    assert_eq!(progress.http_diagnostics().unwrap().limit, 4);
    f.edit(vec![rule("example.invalid", 2, 1, 0)])?;
    f.wait(|_| progress.http_diagnostics().unwrap().limit == 1)?;
    f.log.release.add_permits(1);
    f.wait(|f| f.task(0).done > 0 && f.task(0).connections == 1)?;
    assert_eq!(f.log.ranges.lock().unwrap().len(), 2);
    let mut settings = f.worker.settings.clone();
    settings.connections = 2;
    settings.extra.sites[0].connections = 4;
    f.worker.apply_settings(&settings)?;
    f.wait(|f| f.task(0).connections == 2 && f.log.ranges.lock().unwrap().len() == 3)?;
    assert_eq!(progress.http_diagnostics().unwrap().limit, 2);
    assert_eq!(saved(&f)?, Some(16));
    f.log.release.add_permits(4);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert!(fs::read(&f.task(0).path)? == vec![7; SIZE]);
    Ok(())
}

#[test]
fn http_limit_can_expand_an_existing_single_range_after_global_cap_rises() -> Result<()> {
    let mut f = loaded(16)?;
    let mut settings = f.worker.settings.clone();
    settings.connections = 1;
    f.worker.apply_settings(&settings)?;
    let id = f.task(0).gid.clone();
    f.worker.resume(vec![id.clone()]);
    f.wait(|f| f.task(0).connections == 1 && f.log.ranges.lock().unwrap().len() == 1)?;
    assert_eq!(f.log.ranges.lock().unwrap()[0], (0, SIZE));
    settings.connections = 2;
    f.worker.apply_settings(&settings)?;
    f.wait(|f| f.task(0).connections == 2 && f.log.ranges.lock().unwrap().len() == 2)?;
    assert_eq!(
        f.worker.active[&id]
            .progress
            .http_diagnostics()
            .unwrap()
            .handoffs,
        1
    );
    f.log.release.add_permits(2);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert_eq!(f.log.paths.lock().unwrap().len(), 3);
    assert!(fs::read(&f.task(0).path)? == vec![7; SIZE]);
    Ok(())
}

#[test]
fn http_limit_command_persists_every_option_without_touching_a_paused_file() -> Result<()> {
    use crate::engine::Command;
    let mut f = loaded(1)?;
    let gid = f.task(0).gid.clone();
    let part = f.worker.queue.entries[0].part();
    for choice in [Some(2), Some(4), Some(8), Some(16), Some(1), None] {
        let (send, input) = mpsc::channel();
        send.send(Command::SetHttpLimit {
            gid: gid.clone(),
            limit: choice,
        })?;
        send.send(Command::Shutdown)?;
        assert!(!f.worker.drive(&input));
        f.worker.queue = Session::load(&f.worker.path)?;
        assert_eq!(f.task(0).http_limit, choice);
        assert_eq!(saved(&f)?, choice.map(u64::from));
        assert_eq!(f.task(0).status, Status::Paused);
        assert_eq!(fs::metadata(&part)?.len(), 0);
        assert!(f.log.paths.lock().unwrap().is_empty());
    }
    Ok(())
}

#[test]
fn http_limit_is_local_to_one_job_at_a_shared_origin() -> Result<()> {
    let mut f = loaded(1)?;
    let first = f.task(0).gid.clone();
    f.worker.resume(vec![first.clone()]);
    f.wait(|f| f.task(0).connections == 1 && f.log.ranges.lock().unwrap().len() == 1)?;
    let sibling = f.add(&["example.invalid/gated?other=1"])?[0].clone();
    f.wait(|f| f.log.ranges.lock().unwrap().len() == 2 && f.task(1).connections == 1)?;
    assert_eq!(
        f.worker.active[&first]
            .progress
            .http_diagnostics()
            .unwrap()
            .limit,
        1
    );
    assert_eq!(
        f.worker.active[&sibling]
            .progress
            .http_diagnostics()
            .unwrap()
            .limit,
        4
    );
    f.worker.set_http_limit(&first, Some(2))?;
    assert_eq!(f.task(1).http_limit, None);
    f.log.release.add_permits(8);
    f.wait(|f| f.task(0).status == Status::Complete && f.task(1).status == Status::Complete)?;
    for index in 0..2 {
        assert!(fs::read(&f.task(index).path)? == vec![7; SIZE]);
    }
    Ok(())
}

#[test]
fn http_limit_rejects_foreign_protocols_and_drops_invalid_saved_choices() -> Result<()> {
    let mut f = loaded(3)?;
    assert_eq!(f.task(0).http_limit, None);
    let id = f.task(0).gid.clone();
    for source in [
        "https://example.invalid/file.m3u8",
        "https://example.invalid/file.MPD?key=1",
        "ed2k://|file|x",
        "magnet:?xt=urn:btih:abc",
    ] {
        f.worker.queue.entries[0].task.source = source.to_owned();
        assert!(f.worker.set_http_limit(&id, Some(2)).is_err(), "{source}");
        assert_eq!(f.task(0).http_limit, None);
    }
    Ok(())
}

#[test]
fn http_limit_changes_while_waiting_for_headers_without_reissuing_the_request() -> Result<()> {
    let mut f = Fixture::new(vec![], 1, 8)?;
    let id = f.add(&["example.invalid/hold/probe"])?[0].clone();
    f.wait(|f| f.log.seen("/hold/probe") && f.task(0).connections == 1)?;
    let progress = f.worker.active[&id].progress.clone();
    f.worker.set_http_limit(&id, Some(1))?;
    f.wait(|_| {
        progress
            .http_diagnostics()
            .is_some_and(|d| d.limit == 1 && d.target == 1)
    })?;
    f.worker.set_http_limit(&id, None)?;
    f.wait(|_| progress.http_diagnostics().is_some_and(|d| d.limit == 8))?;
    f.log.release.add_permits(1);
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert_eq!(fs::read(&f.task(0).path)?, b"served");
    assert_eq!(f.log.paths.lock().unwrap().len(), 1);
    Ok(())
}
