//! Deterministic protocol-boundary tests. The integration suite exercises
//! the actual network workers separately.
use super::*;
use crate::model::Status;
use std::sync::mpsc;

fn queue(root: PathBuf, launch: Launch, input: Receiver<Command>, output: Sender<Event>) {
    let prefix = root.file_name().expect("queue name").to_string_lossy();
    let mut tasks = vec![Task {
        gid: format!("{prefix}-saved"),
        connections: launch.settings.connections,
        status: Status::Paused,
        ..Task::default()
    }];
    output
        .send(Event::Ready(prefix.to_string()))
        .expect("ready");
    output
        .send(Event::Snapshot(tasks.clone()))
        .expect("initial");
    for command in input {
        match command {
            Command::Add(batch) => {
                let mut ack = vec![];
                for item in batch {
                    if item.source.ends_with("/fail") {
                        output
                            .send(Event::Error("rejected".into()))
                            .expect("failure");
                        continue;
                    }
                    let gid = format!("{prefix}-{}", tasks.len());
                    ack.push(gid.clone());
                    tasks.push(Task {
                        gid,
                        status: Status::Waiting,
                        ..Task::default()
                    });
                }
                output.send(Event::Added(ack)).expect("add ACK");
            }
            Command::Remove(ids) => {
                tasks.retain(|t| !ids.contains(&t.gid));
                output.send(Event::Removed(ids)).expect("remove ACK");
            }
            Command::Pause(ids) => {
                for task in &mut tasks {
                    if ids.contains(&task.gid) {
                        task.status = Status::Paused;
                    }
                }
            }
            Command::Configure(settings) => {
                if prefix == "bt" && settings.connections == 3 {
                    output
                        .send(Event::ConfigureFailed("refused".into()))
                        .expect("rejection");
                    continue;
                }
                if prefix == "http" && settings.connections == 5 {
                    output
                        .send(Event::Error("earlier resume failed".into()))
                        .expect("task error");
                }
                output.send(Event::Configured(settings)).expect("settings");
            }
            Command::Shutdown => break,
            _ => panic!("unexpected command"),
        }
        output
            .send(Event::Snapshot(tasks.clone()))
            .expect("snapshot");
    }
}

#[test]
fn configuration_is_committed_only_after_both_queues_accept_it() {
    let root = tempfile::tempdir().expect("profile");
    let dir = root.path().to_path_buf();
    let settings = Settings {
        directory: dir.clone(),
        ..Settings::default()
    };
    let initial = settings.clone();
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let thread = thread::spawn(move || supervise(dir, initial, input, output, queue, queue));
    assert!(matches!(next(&events), Event::Ready(_)));
    assert_eq!(snapshot(&events).len(), 2);
    let accepted = Settings {
        connections: 4,
        ..settings.clone()
    };
    commands
        .send(Command::Configure(accepted.clone()))
        .expect("valid");
    assert!(matches!(next(&events), Event::Configured(actual) if actual == accepted));
    assert_eq!(snapshot(&events).len(), 2);

    // Neither queue should receive an invalid setting, and a refusal from
    // the second one must restore the previous committed settings on both.
    commands
        .send(Command::Configure(Settings {
            connections: 0,
            ..settings.clone()
        }))
        .expect("invalid");
    assert!(matches!(next(&events), Event::ConfigureFailed(_)));
    commands
        .send(Command::Configure(Settings {
            connections: 3,
            ..settings
        }))
        .expect("refused");
    assert!(matches!(next(&events), Event::ConfigureFailed(reason) if reason == "refused"));
    assert!(matches!(next(&events), Event::Ready(_)));
    let restored = snapshot(&events);
    assert_eq!(restored.len(), 2);
    assert!(restored.iter().all(|task| task.connections == 4));
    let accepted = Settings {
        connections: 5,
        ..accepted
    };
    commands
        .send(Command::Configure(accepted.clone()))
        .expect("valid settings after restart");
    assert!(matches!(next(&events), Event::Error(message) if message == "earlier resume failed"));
    assert!(matches!(next(&events), Event::Configured(actual) if actual == accepted));
    assert_eq!(snapshot(&events).len(), 2);
    drop(commands);
    thread.join().expect("workers stopped after disconnection");
}

fn next(output: &Receiver<Event>) -> Event {
    output
        .recv_timeout(Duration::from_secs(3))
        .expect("router response")
}

fn snapshot(output: &Receiver<Event>) -> Vec<Task> {
    match next(output) {
        Event::Snapshot(tasks) => tasks,
        event => panic!("expected snapshot, received {event:?}"),
    }
}

#[test]
fn mixed_batches_keep_both_queues_and_emit_one_ordered_acknowledgement() {
    let root = tempfile::tempdir().expect("profile");
    let dir = root.path().to_path_buf();
    let settings = Settings {
        directory: dir.clone(),
        ..Settings::default()
    };
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let thread = thread::spawn(move || supervise(dir, settings, input, output, queue, queue));
    assert!(matches!(next(&events), Event::Ready(_)));
    assert_eq!(snapshot(&events).len(), 2);
    let requests = [
        "http://example.org/1",
        "https://example.org/fail",
        "magnet:?xt=test",
        "https://example.org/2",
        "sftp://example.org/3",
    ]
    .into_iter()
    .map(|source| Submission {
        source: source.into(),
        directory: root.path().into(),
        filename: None,
        paused: false,
        files: None,
    })
    .collect();
    commands.send(Command::Add(requests)).expect("mixed add");
    assert!(matches!(next(&events), Event::Error(_)));
    assert!(matches!(next(&events), Event::Error(_)));
    let Event::Added(ids) = next(&events) else {
        panic!("missing ACK")
    };
    assert_eq!(ids, ["http-1", "bt-1", "http-2"]);
    assert_eq!(snapshot(&events).len(), 5);
    commands
        .send(Command::Pause(vec!["bt-1".into()]))
        .expect("pause");
    let changed = snapshot(&events);
    assert_eq!(changed.len(), 5);
    assert!(
        changed
            .iter()
            .any(|t| t.gid == "bt-1" && t.status == Status::Paused)
    );
    commands.send(Command::Remove(ids.clone())).expect("remove");
    assert!(matches!(next(&events), Event::Removed(actual) if actual == ids));
    let left = snapshot(&events);
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|item| item.gid.ends_with("-saved")));
    commands.send(Command::Shutdown).expect("stop");
    thread.join().expect("both queues joined");
}

#[test]
fn ed2k_and_http_share_file_worker_without_sharing_source_edits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let directory = root.path().join("files");
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            profile,
            Settings::default(),
            input,
            output,
            http::run,
            queue,
        );
    });
    assert!(matches!(next(&events), Event::Ready(_)));
    assert_eq!(snapshot(&events).len(), 1);
    let requests = [
        "https://example.org/x.iso",
        "magnet:?xt=test",
        "ED2K://|file|x.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/",
    ]
    .map(|source| Submission {
        source: source.into(),
        directory: directory.clone(),
        filename: None,
        paused: true,
        files: None,
    });
    commands.send(Command::Add(requests.into()))?;
    let Event::Added(ids) = next(&events) else {
        bail!("missing batch acknowledgment")
    };
    assert_eq!(ids.len(), 3);
    assert!(ids[0].starts_with("http-"));
    assert!(ids[1].starts_with("bt-"));
    assert!(ids[2].starts_with("ed2k-"));
    let tasks = snapshot(&events);
    let task = tasks.iter().find(|task| task.gid == ids[2]).expect("eD2k");
    assert_eq!(task.status, Status::Paused);
    assert_eq!(task.name, "x (1).iso");
    assert_eq!(task.total, 5_829_044_224);
    commands.send(Command::ChangeSource {
        gid: ids[2].clone(),
        restart: false,
        source: "https://example.net/file".into(),
    })?;
    assert!(matches!(next(&events), Event::SourceChangeFailed { gid, .. } if gid == ids[2]));
    commands.send(Command::Remove(ids.clone()))?;
    assert!(matches!(next(&events), Event::Removed(actual) if actual == ids));
    assert_eq!(snapshot(&events).len(), 1);
    assert_eq!(fs::read_dir(&directory)?.count(), 0);
    commands.send(Command::Shutdown)?;
    thread.join().expect("both queues joined");
    Ok(())
}

#[test]
fn failed_sibling_never_publishes_an_incomplete_snapshot() {
    fn unavailable(_: PathBuf, _: Launch, _: Receiver<Command>, events: Sender<Event>) {
        events
            .send(Event::Offline("profile invalid".into()))
            .expect("startup error");
    }
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            PathBuf::new(),
            Settings::default(),
            input,
            output,
            queue,
            unavailable,
        )
    });
    assert!(matches!(next(&events), Event::Offline(reason) if reason.contains("profile invalid")));
    commands
        .send(Command::Configure(Settings::default()))
        .expect("offline settings");
    assert!(matches!(next(&events), Event::ConfigureFailed(_)));
    commands
        .send(Command::Add(vec![]))
        .expect("offline submission");
    assert!(matches!(next(&events), Event::Error(_)));
    assert!(matches!(next(&events), Event::Added(ids) if ids.is_empty()));
    commands.send(Command::Shutdown).expect("stop");
    thread.join().expect("queue joined");
}

#[test]
fn mixed_queues_share_slots_across_pauses_and_live_limit_changes() -> Result<()> {
    use Status::{Active, Paused, Waiting};
    use std::net::TcpListener;

    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let directory = root.path().join("downloads");
    let settings = Settings {
        directory: directory.clone(),
        concurrent: 1,
        ..Settings::default()
    };
    // No bytes arrive from the loopback server. A torrent with no peers
    // also stays active. Neither worker can complete before the assertions.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    let torrent = root.path().join("fixture.torrent");
    fs::write(
        &torrent,
        b"d4:infod6:lengthi3e4:name5:a.txt12:piece lengthi16384e6:pieces20:01234567890123456789ee",
    )?;
    let batch = [
        format!("{origin}/first.bin"),
        format!("{origin}/second.bin"),
        torrent.to_string_lossy().into_owned(),
    ]
    .into_iter()
    .map(|source| Submission {
        source,
        directory: directory.clone(),
        filename: None,
        paused: false,
        files: None,
    })
    .collect();

    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let initial = settings.clone();
    let worker = thread::spawn(move || run(profile, initial, input, output));
    let result = (|| -> Result<()> {
        assert!(matches!(next(&events), Event::Ready(_)));
        assert!(snapshot(&events).is_empty());
        commands.send(Command::Add(batch))?;
        let Event::Added(ids) = next(&events) else {
            bail!("batch admission failed")
        };
        assert_eq!(ids.len(), 3);
        let mut limit = 1;
        let mut expect = |expected: [Status; 3]| -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                match events.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
                    Event::Configured(settings) => limit = settings.concurrent as usize,
                    Event::Snapshot(tasks) => {
                        assert_eq!(tasks.len(), 3);
                        let states: Vec<_> = ids
                            .iter()
                            .map(|gid| {
                                let task = tasks
                                    .iter()
                                    .find(|task| &task.gid == gid)
                                    .expect("stable GID");
                                assert_ne!(task.status, Status::Error, "{}", task.error);
                                task.status
                            })
                            .collect();
                        assert!(
                            states.iter().filter(|&&s| s == Active).count() <= limit,
                            "{states:?} exceeds {limit}"
                        );
                        if states == expected {
                            return Ok(());
                        }
                    }
                    event => bail!("unexpected response: {event:?}"),
                }
            }
        };
        expect([Active, Waiting, Waiting])?;
        // The already waiting BT queue gets the freed slot before HTTP
        // can refill it from its own backlog.
        commands.send(Command::Pause(vec![ids[0].clone()]))?;
        expect([Paused, Waiting, Active])?;
        let resize = |concurrent| {
            commands.send(Command::Configure(Settings {
                concurrent,
                ..settings.clone()
            }))
        };
        resize(2)?;
        expect([Paused, Active, Active])?;
        resize(1)?;
        expect([Paused, Waiting, Active])?;
        commands.send(Command::Pause(vec![ids[2].clone()]))?;
        expect([Paused, Active, Paused])?;
        commands.send(Command::Resume(vec![ids[2].clone()]))?;
        expect([Paused, Active, Waiting])?;
        resize(2)?;
        expect([Paused, Active, Active])?;
        resize(1)?;
        expect([Paused, Active, Waiting])?;
        Ok(())
    })();
    let _ = commands.send(Command::Shutdown);
    worker.join().expect("both queues stopped");
    result
}

#[test]
fn http_limit_router_keeps_the_choice_across_an_engine_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let directory = root.path().join("files");
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            profile,
            Settings::default(),
            input,
            output,
            http::run,
            queue,
        );
    });
    assert!(matches!(next(&events), Event::Ready(_)));
    let initial = snapshot(&events);
    let bt = initial[0].gid.clone();
    commands.send(Command::Add(
        ["one.bin", "two.m3u8", "three.mpd"]
            .map(|name| Submission {
                source: format!("http://127.0.0.1:1/{name}"),
                directory: directory.clone(),
                filename: None,
                paused: true,
                files: None,
            })
            .into(),
    ))?;
    let Event::Added(ids) = next(&events) else {
        bail!("missing HTTP limit test batch");
    };
    assert_eq!(ids.len(), 3);
    assert_eq!(snapshot(&events).len(), 4);
    let set = |gid: &String, limit| Command::SetHttpLimit {
        gid: gid.clone(),
        limit,
    };
    for id in [&bt, &ids[1], &ids[2]] {
        commands.send(set(id, Some(2)))?;
        assert!(matches!(next(&events), Event::Error(_)));
    }
    let check = |tasks: Vec<Task>, limit| {
        assert_eq!(tasks.len(), 4);
        for task in tasks {
            assert_eq!(task.status, Status::Paused);
            assert_eq!(
                task.http_limit,
                if task.gid == ids[0] { limit } else { None }
            );
        }
    };
    commands.send(set(&ids[0], Some(2)))?;
    check(snapshot(&events), Some(2));
    commands.send(Command::Restart)?;
    assert!(matches!(next(&events), Event::Ready(_)));
    check(snapshot(&events), Some(2));
    commands.send(set(&ids[0], None))?;
    check(snapshot(&events), None);
    commands.send(Command::Shutdown)?;
    thread.join().expect("both queues joined");
    Ok(())
}
