use super::{tests::journal_for_test, *};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    time::Instant,
};

fn item(profile: &Path, source: &str) -> Submission {
    Submission {
        source: source.into(),
        filename: None,
        files: None,
        directory: profile.join("downloads"),
        paused: false,
    }
}

fn entries(a: Status, b: Status) -> Event {
    Event::Snapshot(vec![
        Task {
            gid: "http-A".into(),
            status: a,
            ..Task::default()
        },
        Task {
            gid: "bt-B".into(),
            status: b,
            ..Task::default()
        },
    ])
}

#[test]
fn obsolete_plan_file_cannot_interfere_with_paused_downloads() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let legacy = root.join("queues.json");
    fs::write(&legacy, b"unrecognized old profile")?;
    let mut paused = item(root, "http://127.0.0.1:1/paused.bin");
    paused.paused = true;
    for first_start in [true, false] {
        let (tx, input) = mpsc::channel();
        let (out, updates) = mpsc::channel();
        if first_start {
            tx.send(Request::Engine(Command::Add(vec![paused.clone()])))
                .expect("add paused task");
        }
        tx.send(Request::Engine(Command::Shutdown))
            .expect("shutdown");
        run(root.to_owned(), Store::open(root)?, input, out)?;
        let mut restored = false;
        for update in updates.try_iter() {
            match update {
                Update::Refresh(catalog) => {
                    restored = matches!(catalog.tasks(), [task]
                        if catalog.live(&task.gid) && task.status == Status::Paused
                            && task.source == paused.source);
                }
                Update::Error(error) | Update::Offline(error) => anyhow::bail!("{error}"),
                _ => {}
            }
        }
        assert!(restored);
        assert_eq!(fs::read(&legacy)?, b"unrecognized old profile");
    }
    Ok(())
}

#[test]
fn ordinary_add_preserves_pause_flags_and_counts_only_acknowledged_ids() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let mut items = vec![
        item(root, "https://example.org/a"),
        item(root, "https://example.org/b"),
    ];
    items[1].paused = true;
    journal.edit(Request::Engine(Command::Add(items.clone())), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Add(batch) if batch == items));
    journal.record(Event::Added(vec!["http-A".into()]), Some(&tx))?;
    assert!(matches!(updates.try_recv()?, Update::Added(1)));
    assert!(updates.try_recv().is_err());
    Ok(())
}

#[test]
fn retry_retires_old_history_only_after_the_replacement_is_live() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let (mut journal, _updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    journal.record(entries(Status::Error, Status::Paused), Some(&tx))?;
    let retry = item(root, "https://example.org/retry.bin");
    journal.edit(
        Request::Retry("http-A".into(), Command::Add(vec![retry.clone()])),
        &tx,
    )?;
    assert!(matches!(engine.try_recv()?, Command::Add(batch) if batch == [retry]));
    journal.record(Event::Added(vec!["http-C".into()]), Some(&tx))?;
    assert!(journal.store.task("http-A").is_some());
    journal.record(
        Event::Snapshot(vec![
            Task {
                gid: "http-C".into(),
                status: Status::Waiting,
                ..Task::default()
            },
            Task {
                gid: "bt-B".into(),
                status: Status::Paused,
                ..Task::default()
            },
        ]),
        Some(&tx),
    )?;
    assert!(journal.store.task("http-A").is_none());
    assert!(journal.store.live("http-C"));
    assert!(engine.try_recv().is_err());
    Ok(())
}

#[test]
fn pause_resume_and_archive_target_only_the_selected_live_downloads() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    journal.record(entries(Status::Active, Status::Paused), Some(&tx))?;
    journal.edit(Request::Engine(Command::Pause(vec!["http-A".into()])), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Pause(ids) if ids == ["http-A"]));
    journal.record(entries(Status::Paused, Status::Paused), Some(&tx))?;
    assert!(engine.try_recv().is_err());
    journal.edit(Request::Archive(vec!["http-A".into()]), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Remove(ids) if ids == ["http-A"]));
    journal.record(Event::Removed(vec!["http-A".into()]), Some(&tx))?;
    assert!(
        updates
            .try_iter()
            .any(|event| matches!(event, Update::Removed(1)))
    );
    journal.record(entries(Status::Paused, Status::Paused), Some(&tx))?;
    assert!(!journal.store.live("http-A"));
    assert_eq!(
        journal.store.task("http-A").expect("removed").status,
        Status::Removed
    );
    assert!(engine.try_recv().is_err());
    journal.edit(Request::Engine(Command::Resume(vec!["bt-B".into()])), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Resume(ids) if ids == ["bt-B"]));
    Ok(())
}

fn incoming(server: &TcpListener) -> Result<Option<(TcpStream, String)>> {
    let mut stream = match server.accept() {
        Ok((stream, _)) => stream,
        Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut lines = BufReader::new(&mut stream).lines();
    let first = lines.next().context("missing HTTP request")??;
    let name = first
        .split_whitespace()
        .nth(1)
        .context("missing HTTP path")?
        .to_owned();
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    Ok(Some((stream, name)))
}

fn reply(mut stream: TcpStream, name: &str) -> Result<()> {
    let body = format!("body {name}");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

fn respond(server: &TcpListener) -> Result<Option<String>> {
    let Some((stream, name)) = incoming(server)? else {
        return Ok(None);
    };
    reply(stream, &name)?;
    Ok(Some(name))
}

#[test]
fn rejected_rule_changes_keep_current_site_budgets_even_without_new_progress() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let (mut journal, updates) = journal_for_test(root)?;
    let (tx, engine) = mpsc::channel();
    let mut settings = Settings {
        directory: root.join("downloads"),
        concurrent: 3,
        ..Settings::default()
    };
    settings.extra.sites = vec![crate::site_rules::Rule {
        host: "a.example".into(),
        concurrent: 1,
        connections: 1,
        limit: 0,
    }];
    journal.store.save_settings(&settings)?;
    let tasks = [
        ("http-A1", "a.example", Status::Active),
        ("http-A2", "a.example", Status::Waiting),
        ("http-B", "b.example", Status::Paused),
    ]
    .map(|(gid, host, status)| Task {
        gid: gid.into(),
        source: format!("https://{host}/{gid}"),
        status,
        ..Task::default()
    });
    journal.record(Event::Snapshot(tasks.into()), Some(&tx))?;
    let saved = settings.extra.sites.clone();
    settings.extra.sites.clear();
    journal.edit(Request::Preferences(settings, 50, true), &tx)?;
    assert!(matches!(engine.try_recv()?, Command::Configure(next) if next.extra.sites.is_empty()));
    journal.record(
        Event::ConfigureFailed("directory unavailable".into()),
        Some(&tx),
    )?;
    assert!(
        updates
            .try_iter()
            .any(|event| matches!(event, Update::PreferencesFailed(_)))
    );
    assert_eq!(journal.store.settings().extra.sites, saved);
    assert_eq!(Store::open(root)?.settings().extra.sites, saved);
    assert!(engine.try_recv().is_err());
    Ok(())
}

#[test]
fn real_http_full_site_waits_in_order_while_an_independent_site_finishes() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let port = server.local_addr()?.port();
    // Two logical sites on the same loopback socket, with no external DNS.
    let items = [
        ("127.0.0.1", "a1.bin"),
        ("127.0.0.1", "a2.bin"),
        ("localhost", "b.bin"),
    ]
    .map(|(host, name)| item(root, &format!("http://{host}:{port}/{name}")));
    let mut store = Store::open(root)?;
    let mut settings = Settings {
        concurrent: 3,
        directory: root.join("downloads"),
        ..Settings::default()
    };
    settings.extra.network.proxy = "direct".into();
    settings.extra.sites = vec![crate::site_rules::Rule {
        host: "127.0.0.1".into(),
        concurrent: 1,
        connections: 1,
        limit: 0,
    }];
    store.save_settings(&settings)?;
    let [a1, a2, b] = items;
    let mut independent = Some(b);
    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    tx.send(Request::Engine(Command::Add(vec![a1, a2])))
        .expect("add");
    let dir = root.to_owned();
    let session = thread::spawn(move || run(dir, store, input, out));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut first = None;
    let mut requests = Vec::new();
    let mut independent_complete = false;
    loop {
        anyhow::ensure!(
            Instant::now() < deadline,
            "site queue timeout: {requests:?}"
        );
        if let Some((stream, path)) = incoming(&server)? {
            match path.as_str() {
                "/a1.bin" => {
                    assert!(requests.is_empty());
                    first = Some(stream);
                    // Stage B after A1 starts so thread scheduling cannot
                    // change the order in which the two sites connect.
                    let b = independent.take().context("duplicate first request")?;
                    tx.send(Request::Engine(Command::Add(vec![b])))
                        .expect("add independent site");
                }
                "/b.bin" => {
                    assert!(first.is_some());
                    reply(stream, &path)?;
                }
                "/a2.bin" => {
                    assert!(independent_complete && first.is_none());
                    reply(stream, &path)?;
                }
                _ => anyhow::bail!("unexpected request {path}"),
            }
            requests.push(path);
        }
        match updates.recv_timeout(Duration::from_millis(10)) {
            Ok(Update::Refresh(catalog)) if !independent_complete => {
                let state = |name: &str| {
                    catalog
                        .tasks()
                        .iter()
                        .find(|t| t.name == name)
                        .map(|t| t.status)
                };
                if state("b.bin") == Some(Status::Complete) {
                    assert_eq!(state("a1.bin"), Some(Status::Active));
                    assert_eq!(state("a2.bin"), Some(Status::Waiting));
                    independent_complete = true;
                    reply(
                        first.take().context("missing first site request")?,
                        "/a1.bin",
                    )?;
                }
            }
            Ok(Update::Refresh(catalog))
                if catalog.tasks().len() == 3
                    && catalog
                        .tasks()
                        .iter()
                        .all(|task| task.status == Status::Complete) =>
            {
                break;
            }
            Ok(Update::Error(error) | Update::Offline(error)) => anyhow::bail!("{error}"),
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("session disconnected"),
            _ => {}
        }
    }
    drop(tx);
    session.join().expect("manager")?;
    assert_eq!(requests, ["/a1.bin", "/b.bin", "/a2.bin"]);
    for name in ["a1.bin", "a2.bin", "b.bin"] {
        assert_eq!(
            fs::read_to_string(root.join("downloads").join(name))?,
            format!("body /{name}")
        );
    }
    Ok(())
}

#[test]
fn real_http_restores_paused_tasks_and_resumes_in_fifo_order() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let host = server.local_addr()?;
    let items = ["first.bin", "second.bin"].map(|name| Submission {
        paused: true,
        ..item(root, &format!("http://{host}/{name}"))
    });
    let mut store = Store::open(root)?;
    let mut settings = Settings {
        concurrent: 1,
        directory: root.join("downloads"),
        ..Settings::default()
    };
    settings.extra.network.proxy = "direct".into();
    store.save_settings(&settings)?;
    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    tx.send(Request::Engine(Command::Add(items.into())))
        .expect("add");
    tx.send(Request::Engine(Command::Shutdown))
        .expect("shutdown");
    run(root.to_owned(), store, input, out)?;
    assert!(
        updates
            .try_iter()
            .any(|event| matches!(event, Update::Added(2)))
    );
    assert!(respond(&server)?.is_none());

    let (tx, input) = mpsc::channel();
    let (out, updates) = mpsc::channel();
    let dir = root.to_owned();
    let session = thread::spawn(move || run(dir.clone(), Store::open(&dir)?, input, out));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut paused = Vec::new();
    loop {
        match updates.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
            Update::Refresh(catalog) => {
                paused = catalog
                    .tasks()
                    .iter()
                    .filter(|t| catalog.live(&t.gid) && t.status == Status::Paused)
                    .map(|t| (t.name.clone(), t.gid.clone()))
                    .collect();
            }
            Update::Error(error) | Update::Offline(error) => anyhow::bail!("{error}"),
            Update::Ready => break,
            _ => (),
        }
    }
    assert_eq!(paused.len(), 2);
    assert!(respond(&server)?.is_none());
    // Resuming a selection in reverse must keep the original worker order.
    paused.sort_unstable();
    let ids = paused.into_iter().rev().map(|(_, gid)| gid).collect();
    tx.send(Request::Engine(Command::Resume(ids)))
        .expect("resume");
    let mut requests = vec![];
    loop {
        anyhow::ensure!(Instant::now() < deadline, "download timeout: {requests:?}");
        if let Some(path) = respond(&server)? {
            requests.push(path);
        }
        match updates.recv_timeout(Duration::from_millis(10)) {
            Ok(Update::Refresh(c)) => {
                assert!(
                    c.tasks()
                        .iter()
                        .filter(|t| t.status == Status::Active)
                        .count()
                        <= 1
                );
                if c.tasks().len() == 2 && c.tasks().iter().all(|t| t.status == Status::Complete) {
                    break;
                }
            }
            Ok(Update::Error(error) | Update::Offline(error)) => anyhow::bail!("{error}"),
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("session disconnected"),
            _ => {}
        }
    }
    drop(tx);
    session.join().expect("manager")?;
    assert_eq!(requests, ["/first.bin", "/second.bin"]);
    for name in ["first.bin", "second.bin"] {
        assert_eq!(
            fs::read_to_string(root.join("downloads").join(name))?,
            format!("body /{name}")
        );
    }
    Ok(())
}
