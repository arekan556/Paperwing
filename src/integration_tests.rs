//! Offline acceptance tests for the download worker through the UI's command channel.
//! Each test owns a fresh profile, a download directory and a loopback HTTP origin.
use crate::{
    engine::{self, Command, Event},
    model::{Settings, Status, Submission, Task, parse_submissions},
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const MIB: usize = 1024 * 1024;
const SMALL: &[u8] = b"downloaded by the engine\0\xff";
const ORIGINAL: &str = "\"content-v1\"";
const CHANGED: &str = "\"content-v2\"";

#[derive(Debug)]
struct Request {
    start: usize,
    validator: Option<String>,
}

#[derive(Clone)]
struct Payload {
    data: Bytes,
    changed: Arc<AtomicBool>,
    deny_once: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<Request>>>,
}

async fn serve(
    State(payload): State<Payload>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if payload.deny_once.swap(false, Ordering::SeqCst) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if name == "missing.bin" {
        return StatusCode::NOT_FOUND.into_response();
    }
    if name == "empty.bin" {
        return if headers.contains_key(header::RANGE) {
            StatusCode::RANGE_NOT_SATISFIABLE.into_response()
        } else {
            Bytes::new().into_response()
        };
    }
    let changed = payload.changed.load(Ordering::Relaxed);
    let tag = if changed { CHANGED } else { ORIGINAL };
    let data = if changed {
        Bytes::from(vec![0xa5; payload.data.len()])
    } else if name == "large.bin" {
        payload.data
    } else {
        Bytes::from_static(SMALL)
    };
    let size = data.len();
    if size == 0 {
        return Bytes::new().into_response();
    }
    let validator = headers
        .get(header::IF_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut response = if let Some(range) = headers.get(header::RANGE)
        && name != "no-range.bin"
        && validator.as_deref().is_none_or(|value| value == tag)
    {
        let Some((start, end)) = range
            .to_str()
            .ok()
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|range| range.split_once('-'))
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let start = start.parse().unwrap_or(size);
        let end = end.parse::<usize>().unwrap_or(size - 1).min(size - 1);
        if start > end {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }
        payload
            .requests
            .lock()
            .expect("request log")
            .push(Request { start, validator });
        (
            StatusCode::PARTIAL_CONTENT,
            [(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))],
            data.slice(start..=end),
        )
            .into_response()
    } else {
        payload.requests.lock().expect("request log").push(Request {
            start: 0,
            validator,
        });
        data.into_response()
    };
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, "bytes".parse().expect("header"));
    if name != "no-validator.bin" {
        response
            .headers_mut()
            .insert(header::ETAG, tag.parse().expect("entity tag"));
    }
    if name == "wrong-range.bin" && headers.contains_key(header::IF_RANGE) {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            "bytes 1-2/3".parse().expect("wrong range"),
        );
    }
    response
}

struct Fixture {
    profile: tempfile::TempDir,
    origin: String,
    payload: Payload,
    _runtime: tokio::runtime::Runtime,
}

impl Fixture {
    fn new(data: Bytes) -> Self {
        let profile = tempfile::tempdir().expect("isolated profile");
        let payload = Payload {
            data,
            changed: Arc::default(),
            deny_once: Arc::default(),
            requests: Arc::default(),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("HTTP runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("test origin");
        let origin = format!("http://{}", listener.local_addr().expect("origin address"));
        let router = Router::new()
            .route("/{name}", get(serve))
            .with_state(payload.clone());
        runtime.spawn(async move {
            axum::serve(listener, router).await.expect("HTTP server");
        });
        Self {
            profile,
            origin,
            payload,
            _runtime: runtime,
        }
    }

    fn directory(&self) -> PathBuf {
        self.profile.path().join("下载 files")
    }

    fn submission(&self, path: &str, filename: &str, paused: bool) -> Submission {
        parse_submissions(
            &format!("{}/{path}", self.origin),
            &self.directory(),
            filename,
            paused,
        )
        .expect("valid task")
        .pop()
        .expect("one submission")
    }

    fn launch(&self) -> Worker {
        let data_dir = self.profile.path().join("profile");
        let settings = Settings {
            directory: self.directory(),
            connections: 1,
            ..Settings::default()
        };
        let (commands, rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let handle = thread::spawn(move || engine::run(data_dir, settings, rx, tx));
        Worker {
            commands,
            events,
            handle: Some(handle),
        }
    }

    fn start(&self) -> Worker {
        let worker = self.launch();
        worker.wait_ready();
        worker
    }
}

struct Worker {
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    fn send(&self, command: Command) {
        assert!(self.commands.send(command).is_ok(), "engine worker exited");
    }

    fn wait<T>(&self, label: &str, accept: impl Fn(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut last = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(remaining).unwrap_or_else(|error| {
                panic!("Waiting for {label}: {error}. Last snapshot: {last:?}")
            });
            if let Some(value) = accept(&event) {
                return value;
            }
            match event {
                Event::Snapshot(tasks) => last = tasks,
                Event::Error(reason) | Event::ConfigureFailed(reason) | Event::Offline(reason) => {
                    panic!("Engine failure waiting for {label}: {reason}")
                }
                _ => {}
            }
        }
    }

    fn wait_ready(&self) {
        self.wait("engine startup", |event| match event {
            Event::Ready(version) if !version.is_empty() => Some(()),
            _ => None,
        });
    }

    fn configure(&self, settings: Settings) {
        self.send(Command::Configure(settings.clone()));
        self.wait("live settings", |event| match event {
            Event::Configured(actual) if actual == &settings => Some(()),
            _ => None,
        });
    }

    fn add(&self, batch: Vec<Submission>) -> Vec<String> {
        let expected = batch.len();
        self.send(Command::Add(batch));
        self.wait("add acknowledgement", |event| match event {
            Event::Added(ids) => {
                assert_eq!(ids.len(), expected);
                Some(ids.clone())
            }
            _ => None,
        })
    }

    fn expect_rejected(&self, request: Submission) {
        self.send(Command::Add(vec![request]));
        self.wait("rejection reason", |event| match event {
            Event::Error(reason) if !reason.is_empty() => Some(()),
            Event::Added(ids) => panic!("Unexpected acceptance: {ids:?}"),
            _ => None,
        });
        self.wait("empty add acknowledgement", |event| match event {
            Event::Added(ids) => {
                assert!(ids.is_empty());
                Some(())
            }
            _ => None,
        });
    }

    fn snapshot(&self, label: &str, predicate: impl Fn(&[Task]) -> bool) -> Vec<Task> {
        self.wait(label, |event| match event {
            Event::Snapshot(tasks) if predicate(tasks) => Some(tasks.clone()),
            _ => None,
        })
    }

    fn remove(&self, mut ids: Vec<String>) {
        self.send(Command::Remove(ids.clone()));
        let mut removed = self.wait("remove acknowledgement", |event| match event {
            Event::Removed(ids) => Some(ids.clone()),
            _ => None,
        });
        ids.sort();
        removed.sort();
        assert_eq!(removed, ids);
        self.snapshot("empty queue after removal", <[Task]>::is_empty);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
            && !thread::panicking()
        {
            panic!("engine worker panicked");
        }
    }
}

#[test]
fn paused_partial_survives_worker_exit_and_resumes_with_a_real_byte_range() {
    verify_resume(Change::None);
}

#[test]
fn changed_validator_preserves_the_partial_until_confirmed_restart_of_same_size_file() {
    verify_resume(Change::Remote);
}

#[test]
fn changed_partial_is_refetched_even_when_the_length_is_unchanged() {
    verify_resume(Change::Local);
}

#[test]
fn retry_after_http_error_reuses_the_same_job_and_valid_checkpoint() {
    verify_resume(Change::Retry);
}

enum Change {
    None,
    Remote,
    Local,
    Retry,
}

fn saved_files(directory: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fs::read_dir(directory)
        .expect("download directory")
        .map(|entry| {
            let path = entry.expect("saved file").path();
            let bytes = fs::read(&path).expect("saved bytes");
            (path, bytes)
        })
        .collect()
}

fn expect_version_conflict(worker: &Worker, task: &Task) {
    let blocked = worker.snapshot("recoverable version conflict", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Error
    });
    assert_eq!(blocked[0].gid, task.gid);
    assert_eq!(blocked[0].done, task.done);
    assert!(!task.path.exists());
    worker.send(Command::ChangeSource {
        gid: task.gid.clone(),
        source: task.source.clone(),
        restart: false,
    });
    worker.wait(
        "confirmation required for incompatible bytes",
        |event| match event {
            Event::SourceConflict {
                gid,
                source,
                reason,
                done,
                total,
            } => {
                assert_eq!(gid, &task.gid);
                assert_eq!(source, &task.source);
                assert!(reason.contains("版本"));
                assert_eq!(*done, task.done);
                assert_eq!(*total, Some(task.total));
                Some(())
            }
            Event::SourceChanged { .. } | Event::SourceChangeFailed { .. } => panic!("{event:?}"),
            _ => None,
        },
    );
}

fn verify_resume(change: Change) {
    let fixture = Fixture::new(pattern(12 * MIB));
    let worker = fixture.start();
    worker.configure(Settings {
        directory: fixture.directory(),
        connections: 1,
        download_limit: MIB as u64,
        ..Settings::default()
    });
    let name = "续传 sample.bin";
    let started = Instant::now();
    let ids = worker.add(vec![fixture.submission("large.bin", name, false)]);
    let active = worker.snapshot("measurable progress under speed limit", |tasks| {
        tasks.iter().any(|task| {
            task.status == Status::Active && task.done >= 2 * MIB as u64 && task.speed > 0
        })
    });
    assert_eq!(active[0].total, fixture.payload.data.len() as u64);
    // Allow a burst of up to one MiB before throttling takes effect.
    assert!(started.elapsed() >= Duration::from_secs(1));
    worker.send(Command::Pause(ids.clone()));
    let paused = worker.snapshot("pause", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Paused
    });
    assert!(paused[0].done >= active[0].done && paused[0].done < paused[0].total);
    assert_eq!(paused[0].speed, 0);
    drop(worker);

    fixture
        .payload
        .requests
        .lock()
        .expect("request log")
        .clear();
    match change {
        Change::None => {}
        Change::Retry => fixture.payload.deny_once.store(true, Ordering::SeqCst),
        Change::Remote => fixture.payload.changed.store(true, Ordering::Relaxed),
        Change::Local => {
            let part = fs::read_dir(fixture.directory())
                .expect("output folder")
                .map(|entry| entry.expect("directory entry").path())
                .find(|path| path.extension().is_some_and(|ext| ext == "part"))
                .expect("unfinished file");
            fs::OpenOptions::new()
                .write(true)
                .open(part)
                .expect("open partial")
                .write_all(b"invalid bytes")
                .expect("simulate local edit");
        }
    }
    let worker = fixture.start();
    let restored = worker.snapshot("restored paused download", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Paused
    });
    assert_eq!(restored[0].gid, ids[0]);
    assert_eq!(restored[0].source, paused[0].source);
    assert_eq!(restored[0].done, paused[0].done);
    let original = matches!(change, Change::Remote).then(|| saved_files(&fixture.directory()));
    worker.send(Command::Resume(ids.clone()));
    if let Some(original) = original {
        // A new ETag on a file of exactly the same size must not cause a
        // silent restart, even via the outer engine's normal resume command.
        expect_version_conflict(&worker, &restored[0]);
        assert!(original.len() >= 2, "missing partial or checkpoint");
        assert!(saved_files(&fixture.directory()) == original);
        worker.send(Command::ChangeSource {
            gid: ids[0].clone(),
            source: restored[0].source.clone(),
            restart: true,
        });
        worker.wait("explicit restart acknowledged", |event| match event {
            Event::SourceChanged { gid, retained } => {
                assert_eq!(gid, &ids[0]);
                assert!(!retained);
                Some(())
            }
            Event::SourceConflict { .. } | Event::SourceChangeFailed { .. } => panic!("{event:?}"),
            _ => None,
        });
        worker.send(Command::Resume(ids.clone()));
    }
    if matches!(change, Change::Retry) {
        let failed = worker.snapshot("HTTP failure before resume", |tasks| {
            tasks.len() == 1 && tasks[0].status == Status::Error
        });
        assert!(failed[0].error.contains("403"));
        assert_eq!(failed[0].gid, ids[0]);
        assert_eq!(failed[0].done, paused[0].done);
        worker.send(Command::Resume(vec![ids[0].clone(), ids[0].clone()]));
    }
    let finished = worker.snapshot("completed resumed download", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Complete
    });
    let task = &finished[0];
    assert_eq!(task.gid, ids[0]);
    assert!(task.error.is_empty());
    assert_eq!(task.done, task.total);
    assert_eq!(task.path, fixture.directory().join(name));
    let requests = fixture.payload.requests.lock().expect("request log");
    let bytes = fs::read(&task.path).expect("resumed file");
    assert_eq!(bytes.len(), fixture.payload.data.len());
    if matches!(change, Change::Remote) {
        assert!(
            requests
                .iter()
                .any(|request| request.start == 0 && request.validator.as_deref() == Some(CHANGED))
        );
        assert!(bytes.iter().all(|&byte| byte == 0xa5));
    } else {
        let expected_start = match change {
            Change::None | Change::Retry => restored[0].done as usize,
            _ => 0,
        };
        assert!(
            requests
                .iter()
                .any(|request| request.start == expected_start
                    && request.validator.as_deref() == Some(ORIGINAL)),
            "requests: {requests:?}"
        );
        assert!(bytes == fixture.payload.data);
    }
}

// Distinct bytes across chunk boundaries catch incorrect offset writes.
fn pattern(size: usize) -> Bytes {
    (0..size)
        .map(|i| (i ^ (i >> 11) ^ (i >> 17)) as u8)
        .collect::<Vec<_>>()
        .into()
}

#[test]
fn parallel_ranges_reassemble_an_uneven_final_segment_byte_for_byte() {
    let fixture = Fixture::new(pattern(5 * MIB + 73));
    let worker = fixture.start();
    worker.configure(Settings {
        directory: fixture.directory(),
        connections: 4,
        ..Settings::default()
    });
    worker.add(vec![fixture.submission("large.bin", "", false)]);
    let tasks = worker.snapshot("parallel download", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Complete
    });
    assert!(fs::read(&tasks[0].path).expect("combined output") == fixture.payload.data);
    let requests = fixture.payload.requests.lock().expect("request log");
    let segments: HashSet<_> = requests
        .iter()
        .filter(|request| request.validator.as_deref() == Some(ORIGINAL))
        .map(|request| request.start)
        .collect();
    assert_eq!(segments.len(), 4, "requests: {requests:?}");
}

#[test]
fn pausing_advances_the_queue_and_restart_keeps_active_and_paused_ids() {
    let fixture = Fixture::new(Bytes::from(vec![0x5a; 4 * MIB]));
    let worker = fixture.start();
    worker.configure(Settings {
        directory: fixture.directory(),
        concurrent: 1,
        connections: 1,
        download_limit: 256 * 1024,
        ..Settings::default()
    });
    let ids = worker.add(vec![
        fixture.submission("large.bin?id=1", "one.bin", false),
        fixture.submission("large.bin?id=2", "two.bin", false),
    ]);
    let has_state = |tasks: &[Task], id: usize, status| {
        tasks.iter().any(|task| {
            task.gid == ids[id]
                && task.status == status
                && (status != Status::Active || task.done > 0)
        })
    };
    worker.snapshot("one active slot", |tasks| {
        has_state(tasks, 0, Status::Active) && has_state(tasks, 1, Status::Waiting)
    });
    worker.send(Command::Pause(vec![ids[0].clone()]));
    let switched =
        |tasks: &[Task]| has_state(tasks, 0, Status::Paused) && has_state(tasks, 1, Status::Active);
    worker.snapshot("next task acquires slot", switched);
    worker.send(Command::Restart);
    worker.wait_ready();
    worker.snapshot("restored running and paused tasks", switched);
    worker.remove(ids);
    let leftovers: Vec<_> = fs::read_dir(fixture.directory())
        .expect("download directory")
        .map(|entry| entry.expect("directory entry").file_name())
        .collect();
    assert!(
        leftovers.is_empty(),
        "leftover download data: {leftovers:?}"
    );
}

#[test]
fn mixed_batch_isolates_404_avoids_overwrite_and_keeps_files_after_removal() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    let existing = fixture.directory().join("existing.bin");
    fs::create_dir_all(fixture.directory()).expect("output folder");
    fs::write(&existing, b"original").expect("pre-existing file");
    let ids = worker.add(vec![
        fixture.submission("existing.bin", "", false),
        fixture.submission("another.bin", "显式名称.bin", false),
        fixture.submission("missing.bin", "", false),
    ]);
    let tasks = worker.snapshot("two downloads and one HTTP failure", |tasks| {
        tasks.len() == 3
            && tasks
                .iter()
                .all(|task| matches!(task.status, Status::Complete | Status::Error))
    });
    let failure = tasks
        .iter()
        .find(|task| task.status == Status::Error)
        .expect("404");
    assert!(failure.source.ends_with("/missing.bin"));
    assert!(failure.error.contains("404"), "{}", failure.error);
    let completed: Vec<_> = tasks
        .iter()
        .filter(|task| task.status == Status::Complete)
        .collect();
    assert_eq!(completed.len(), 2);
    assert!(
        completed
            .iter()
            .any(|task| task.path == fixture.directory().join("显式名称.bin"))
    );
    worker.remove(ids);
    assert_eq!(fs::read(existing).expect("original file"), b"original");
    for task in completed {
        assert_eq!(fs::read(&task.path).expect("preserved file"), SMALL);
    }
}

#[test]
fn duplicate_paused_add_is_rejected_and_removed_tasks_stay_gone_after_restart() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    let ids = worker.add(vec![
        fixture.submission("first.bin", "", true),
        fixture.submission("second.bin", "", true),
    ]);
    for name in ["first.bin", "second.bin#anchor"] {
        if name.contains('#') {
            worker.send(Command::Restart);
            worker.wait_ready();
        }
        worker.expect_rejected(fixture.submission(name, "", true));
    }
    worker.snapshot("original paused tasks", |tasks| {
        tasks.len() == 2 && tasks.iter().all(|task| task.status == Status::Paused)
    });
    worker.remove(ids);
    worker.send(Command::Restart);
    worker.wait_ready();
    worker.snapshot("empty queue after restart", <[Task]>::is_empty);
    assert!(
        fixture
            .payload
            .requests
            .lock()
            .expect("request log")
            .is_empty()
    );
}

#[test]
fn concurrent_same_name_tasks_reserve_distinct_paths_without_clobbering() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    let batch: Vec<_> = (0..8)
        .map(|index| fixture.submission(&format!("report.bin?version={index}"), "", false))
        .collect();
    let ids = worker.add(batch);
    let tasks = worker.snapshot("all same-name tasks published", |tasks| {
        tasks.len() == ids.len() && tasks.iter().all(|task| task.status == Status::Complete)
    });
    let paths: HashSet<_> = tasks.iter().map(|task| &task.path).collect();
    assert_eq!(paths.len(), ids.len());
    for path in paths {
        assert_eq!(path.parent(), Some(fixture.directory().as_path()));
        assert_eq!(fs::read(path).expect("distinct output"), SMALL);
    }
}

#[test]
fn mixed_http_and_torrent_batch_has_one_ack_and_preserves_the_source_file() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    let metadata =
        b"d4:infod6:lengthi3e4:name5:a.txt12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let path = fixture.profile.path().join("本地.torrent");
    fs::write(&path, metadata).expect("local torrent");
    let torrent = parse_submissions(&path.to_string_lossy(), &fixture.directory(), "", true)
        .expect("valid torrent submission")
        .pop()
        .expect("local torrent request");
    let ids = worker.add(vec![fixture.submission("plain.bin", "", true), torrent]);
    let tasks = worker.snapshot("paused mixed batch", |tasks| {
        tasks.len() == 2 && tasks.iter().all(|task| task.status == Status::Paused)
    });
    assert!(tasks.iter().all(|task| ids.contains(&task.gid)));
    assert_ne!(ids[0], ids[1]);
    worker.remove(ids);
    assert_eq!(fs::read(path).expect("intact torrent source"), metadata);
    assert!(
        fixture
            .payload
            .requests
            .lock()
            .expect("request log")
            .is_empty()
    );
}

#[test]
fn invalid_submission_cannot_write_outside_the_selected_directory() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    // Bypass the UI parser, as could happen on retrying a corrupt saved record.
    let mut request = fixture.submission("unsafe.bin", "", false);
    request.filename = Some("../outside.bin".into());
    worker.expect_rejected(request);
    worker.snapshot("no unsafe job created", <[Task]>::is_empty);
    assert!(!fixture.profile.path().join("outside.bin").exists());
    assert!(
        fixture
            .payload
            .requests
            .lock()
            .expect("request log")
            .is_empty()
    );
}

#[test]
fn non_range_and_unvalidated_responses_fall_back_to_complete_downloads() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    worker.add(vec![
        fixture.submission("no-range.bin", "", false),
        fixture.submission("no-validator.bin", "", false),
    ]);
    let tasks = worker.snapshot("fallback responses", |tasks| {
        tasks.len() == 2 && tasks.iter().all(|task| task.status == Status::Complete)
    });
    for task in tasks {
        assert_eq!(fs::read(&task.path).expect("complete file"), SMALL);
    }
}

#[test]
fn invalid_range_never_gets_published_and_an_empty_file_is_still_valid() {
    let fixture = Fixture::new(Bytes::new());
    let worker = fixture.start();
    let ids = worker.add(vec![
        fixture.submission("wrong-range.bin", "", false),
        fixture.submission("empty.bin", "", false),
    ]);
    let tasks = worker.snapshot("validated response boundaries", |tasks| {
        tasks.len() == 2
            && tasks
                .iter()
                .all(|task| matches!(task.status, Status::Complete | Status::Error))
    });
    let wrong = tasks
        .iter()
        .find(|task| task.gid == ids[0])
        .expect("bad range");
    assert_eq!(wrong.status, Status::Error);
    assert!(!wrong.path.exists());
    let empty = tasks.iter().find(|task| task.gid == ids[1]).expect("empty");
    assert_eq!(empty.status, Status::Complete);
    assert_eq!(fs::metadata(&empty.path).expect("empty file").len(), 0);
}

#[test]
fn blocked_profile_reports_offline_and_recovers_on_explicit_restart() {
    let fixture = Fixture::new(Bytes::new());
    let conflict = fixture.profile.path().join("profile");
    fs::write(&conflict, b"do not replace").expect("profile path conflict");
    let worker = fixture.launch();
    worker.wait("failed startup", |event| match event {
        Event::Offline(reason) if !reason.is_empty() => Some(()),
        Event::Ready(_) => panic!("Engine started without a writable profile"),
        _ => None,
    });
    assert_eq!(
        fs::read(&conflict).expect("preserved file"),
        b"do not replace"
    );
    fs::rename(conflict, fixture.profile.path().join("backup")).expect("free profile path");
    worker.send(Command::Restart);
    worker.wait_ready();
    worker.add(vec![fixture.submission("recovered.bin", "", false)]);
    let tasks = worker.snapshot("successful download after restart", |tasks| {
        tasks.len() == 1 && tasks[0].status == Status::Complete
    });
    assert_eq!(fs::read(&tasks[0].path).expect("recovered download"), SMALL);
}
