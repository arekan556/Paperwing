//! Change a live task through the same queue used by the desktop. The origin
//! gives two different resources an identical ETag and length on purpose.
use super::*;
use axum::{
    Extension, Router,
    body::Bytes,
    extract::Path as Route,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use std::{sync::mpsc, thread};

const SIZE: usize = 1_048_576;
const NAME: &str = "原文件.bin";

fn packet(value: u8) -> [u8; 188] {
    let mut bytes = [value; 188];
    bytes[..4].copy_from_slice(&[0x47, 0x00, 0x10, 0x10]);
    bytes
}

async fn serve(
    Route(name): Route<String>,
    Extension(resource): Extension<Arc<Mutex<&'static str>>>,
    headers: HeaderMap,
) -> Response {
    let name = if name == "asset" {
        *resource.lock().unwrap()
    } else {
        name.as_str()
    };
    match name {
        "expired" | "renewed" => return Redirect::temporary("/asset").into_response(),
        "playlist" => return Redirect::temporary("/stream.m3u8").into_response(),
        "stream.m3u8" => {
            return "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na.ts\n#EXTINF:1,\nb.ts\n#EXT-X-ENDLIST\n".into_response()
        }
        "a.ts" => return packet(1).to_vec().into_response(),
        "b.ts" => return packet(2).repeat(4096).into_response(),
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        "html" => return axum::response::Html("<html>expired</html>").into_response(),
        "raw-login" => {
            let frames = futures_util::stream::iter(
                [b"\xef\xbb".as_slice(), b"\xbf\n <!", b"DoCtYPe HTML><html>expired</html>"]
                    .map(Ok::<_, std::convert::Infallible>),
            );
            return Response::new(axum::body::Body::from_stream(frames));
        }
        "whole" => return vec![0x24; SIZE].into_response(),
        "ignored-if-range" if headers.contains_key(header::IF_RANGE) => {
            return vec![0x24; SIZE].into_response();
        }
        "hold-tail" if headers.contains_key(header::IF_RANGE) => {
            use futures_util::StreamExt;
            let prefix = Bytes::from(vec![0x42; SIZE * 9 / 10]);
            let stream = futures_util::stream::once(async {
                Ok::<_, std::convert::Infallible>(prefix)
            }).chain(futures_util::stream::pending());
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes 0-{}/{SIZE}", SIZE - 1))
                .header(header::CONTENT_LENGTH, SIZE)
                .header(header::ETAG, "\"same\"")
                .body(axum::body::Body::from_stream(stream))
                .unwrap();
        }
        _ => {}
    }
    let byte = if matches!(name, "asset" | "ignored-if-range" | "hold-tail") {
        0x42
    } else {
        0x24
    };
    let data = match name {
        "raw-range" => Bytes::from_static(b" <HTML lang=en><body>expired</body></HTML>"),
        "length" => Bytes::from(vec![byte; SIZE + 1]),
        _ => Bytes::from(vec![byte; SIZE]),
    };
    let size = data.len();
    let mut response = if let Some((start, end)) = headers
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("bytes="))
        .and_then(|range| range.split_once('-'))
    {
        let first: usize = start.parse().expect("range start");
        let last: usize = end.parse().expect("range end");
        (
            StatusCode::PARTIAL_CONTENT,
            [(
                header::CONTENT_RANGE,
                format!("bytes {first}-{last}/{size}"),
            )],
            data.slice(first..=last),
        )
            .into_response()
    } else {
        data.into_response()
    };
    let tag = match name {
        "etag" => "\"changed\"",
        "weak" => "W/\"same\"",
        _ => "\"same\"",
    };
    response
        .headers_mut()
        .insert(header::ETAG, tag.parse().expect("ETag"));
    if matches!(name, "other" | "length" | "etag") {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            "attachment; filename=changed.bin"
                .parse()
                .expect("filename"),
        );
    }
    response
}

struct Fixture {
    worker: Scheduler,
    replies: Receiver<Event>,
    root: tempfile::TempDir,
    origin: String,
    resource: Arc<Mutex<&'static str>>,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let settings = Settings {
            directory: root.path().join("downloads"),
            download_limit: 256 * 1024,
            connections: 1,
            ..Settings::default()
        };
        let mut worker = Scheduler::open(root.path(), settings, events)?;
        worker.client = transfer::client_builder().no_proxy().build()?;
        let listener = worker
            .runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
        let origin = format!("http://{}", listener.local_addr()?);
        let resource = Arc::new(Mutex::new("asset"));
        let state = Extension(resource.clone());
        worker.runtime.spawn(async move {
            let app = Router::new().route("/{name}", get(serve)).layer(state);
            axum::serve(listener, app).await.expect("HTTP server");
        });
        Ok(Self {
            worker,
            replies,
            root,
            origin,
            resource,
        })
    }

    fn add(&mut self, suffix: &str, paused: bool) -> Result<String> {
        self.worker.add(vec![Submission {
            source: format!("{}/{suffix}", self.origin),
            filename: (!matches!(suffix, "expired" | "stream.m3u8")).then(|| NAME.into()),
            directory: self.root.path().join("downloads"),
            paused,
            files: None,
        }]);
        let Event::Added(ids) = self.replies.try_recv()? else {
            anyhow::bail!("task not accepted")
        };
        Ok(ids[0].clone())
    }

    fn wait_for(&mut self, predicate: impl Fn(&Entry) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        self.worker.fill_slots();
        loop {
            self.worker.poll();
            let entry = &self.worker.queue.entries[0];
            if predicate(entry) {
                return;
            }
            assert!(
                entry.task.status != Status::Error && Instant::now() < deadline,
                "{:?}",
                entry.task
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn pause_partial(&mut self) -> Result<String> {
        let id = self.add("expired", false)?;
        self.wait_for(|entry| entry.task.done > 0);
        self.worker.stop(std::slice::from_ref(&id), Status::Paused);
        let task = &self.worker.queue.entries[0].task;
        assert_eq!(task.status, Status::Paused);
        assert!(task.done > 0 && task.done < SIZE as u64);
        assert!(self.worker.save());
        Ok(id)
    }

    fn edit(&mut self, gid: &str, source: &str, restart: bool) -> Result<Event> {
        let (tx, input) = mpsc::channel();
        tx.send(Command::ChangeSource {
            gid: gid.into(),
            source: source.into(),
            restart,
        })?;
        tx.send(Command::Shutdown)?;
        assert!(!self.worker.drive(&input));
        assert!(matches!(self.replies.try_recv()?, Event::Ready(_)));
        assert!(matches!(self.replies.try_recv()?, Event::Snapshot(_)));
        let event = self.replies.try_recv()?;
        assert!(matches!(self.replies.try_recv()?, Event::Snapshot(_)));
        Ok(event)
    }
}

#[test]
fn hls_dispatch_restores_committed_media_bytes_and_publishes_the_stream() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.add("stream.m3u8", false)?;
    test.wait_for(|entry| media::progress(&entry.part()) == 188);
    test.worker.stop(std::slice::from_ref(&id), Status::Paused);
    assert_eq!(test.worker.queue.entries[0].task.done, 188);
    assert!(test.worker.save());
    test.worker.queue = Session::load(&test.worker.path)?;
    let restored = &test.worker.queue.entries[0];
    assert_eq!(restored.task.status, Status::Paused);
    assert_eq!(restored.task.done, 188);
    assert_eq!(restored.task.name, "stream.ts");
    test.worker.limiter.set_limit(0);
    test.worker.resume(vec![id]);
    test.wait_for(|entry| entry.task.status == Status::Complete);
    let entry = &test.worker.queue.entries[0];
    let bytes = fs::read(&entry.task.path)?;
    assert_eq!(bytes[..188], packet(1));
    assert!(bytes[188..] == packet(2).repeat(4096));
    assert!(!transfer::checkpoint(&entry.part()).exists());
    Ok(())
}

#[test]
fn renewed_ticket_keeps_only_verified_bytes_and_replaces_the_persisted_url() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let previous = test.worker.queue.entries[0].task.clone();
    let new = format!("{}/renewed", test.origin);
    let (tx, input) = mpsc::channel();
    tx.send(Command::ChangeSource {
        gid: id.clone(),
        source: new.clone(),
        restart: false,
    })?;
    tx.send(Command::Shutdown)?;
    assert!(!test.worker.drive(&input));
    assert!(matches!(test.replies.try_recv()?, Event::Ready(_)));
    assert!(matches!(test.replies.try_recv()?, Event::Snapshot(_)));
    assert!(
        matches!(test.replies.try_recv()?, Event::SourceChanged { gid, retained: true } if gid == id)
    );
    let Event::Snapshot(snapshot) = test.replies.try_recv()? else {
        anyhow::bail!("missing changed snapshot")
    };
    let queue = Session::load(&test.worker.path)?;
    let entry = &queue.entries[0];
    assert_eq!(snapshot, vec![entry.task.clone()]);
    assert_eq!(entry.task.gid, id);
    assert_eq!(entry.task.source, new);
    assert_eq!(entry.task.path, previous.path);
    assert_eq!(entry.task.done, previous.done);
    assert_eq!(entry.task.status, Status::Paused);
    assert!(!fs::read_to_string(&test.worker.path)?.contains(&previous.source));
    Ok(())
}

#[test]
fn checkpoint_guard_rejects_incompatible_edits_without_changing_any_bytes() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let entry = &test.worker.queue.entries[0];
    let original = entry.task.clone();
    let part = entry.part();
    let map = transfer::checkpoint(&part);
    let old_map = fs::read(&map)?;
    let old_part = fs::read(&part)?;
    let old_queue = fs::read(&test.worker.path)?;
    for suffix in ["other", "whole", "weak", "length", "etag", "html"] {
        let replacement = format!("{}/{suffix}?token=secret", test.origin);
        let err = test
            .worker
            .change_source(&id, replacement)
            .expect_err(suffix);
        assert!(!format!("{err:#}").contains("secret"));
        assert_eq!(test.worker.queue.entries[0].task, original);
        assert_eq!(fs::read(&map)?, old_map);
        assert_eq!(fs::read(&part)?, old_part);
        assert_eq!(fs::read(&test.worker.path)?, old_queue);
    }
    Ok(())
}

#[test]
fn checkpoint_guard_stops_resume_before_incompatible_response_can_replace_a_partial() -> Result<()>
{
    let mut test = Fixture::new()?;
    *test.resource.lock().unwrap() = "hold-tail";
    test.worker.limiter.set_limit(0);
    let id = test.add("expired", false)?;
    test.wait_for(|entry| entry.task.done == (SIZE * 9 / 10) as u64);
    test.worker.stop(std::slice::from_ref(&id), Status::Paused);
    assert!(test.worker.save());
    test.worker.queue = Session::load(&test.worker.path)?;
    let entry = &test.worker.queue.entries[0];
    let original = entry.task.clone();
    assert_eq!(original.done, (SIZE * 9 / 10) as u64);
    let part = entry.part();
    let map = transfer::checkpoint(&part);
    // The same valid JSON, deliberately non-canonical. A failed If-Range
    // must not rewrite an untouched map, even with equivalent offsets.
    let mut old_map = fs::read(&map)?;
    old_map.push(b'\n');
    fs::write(&map, &old_map)?;
    let old_part = fs::read(&part)?;
    for suffix in [
        "whole",
        "ignored-if-range",
        "weak",
        "length",
        "etag",
        "html",
        "raw-login",
    ] {
        *test.resource.lock().unwrap() = suffix;
        test.worker.resume(vec![id.clone()]);
        test.wait_for(|entry| matches!(entry.task.status, Status::Complete | Status::Error));
        let task = &test.worker.queue.entries[0].task;
        assert_eq!(task.status, Status::Error, "{suffix}");
        assert_eq!(task.source, original.source);
        assert_eq!(task.path, original.path);
        assert_eq!((task.done, task.total), (original.done, original.total));
        assert_eq!(task.segments, original.segments);
        assert!(!task.path.exists());
        assert_eq!(fs::read(&map)?, old_map);
        assert_eq!(fs::read(&part)?, old_part);
    }
    // Some servers honor the first one-byte probe but ignore If-Range.
    // Verifying the original address must offer a way out of that loop.
    *test.resource.lock().unwrap() = "ignored-if-range";
    assert!(matches!(
        test.edit(&id, &original.source, false)?,
        Event::SourceConflict { done, total: Some(total), .. }
            if done == original.done && total == SIZE as u64
    ));
    assert_eq!(fs::read(&map)?, old_map);
    assert_eq!(fs::read(&part)?, old_part);
    *test.resource.lock().unwrap() = "asset";
    test.worker.limiter.set_limit(0);
    test.worker.resume(vec![id]);
    test.wait_for(|entry| entry.task.status == Status::Complete);
    assert_eq!(fs::read(original.path)?, vec![0x42; SIZE]);
    Ok(())
}

#[test]
fn checkpoint_guard_honors_an_explicit_html_filename_for_an_opaque_link() -> Result<()> {
    let mut test = Fixture::new()?;
    test.worker.add(vec![Submission {
        source: format!("{}/html", test.origin),
        filename: Some("article.html".into()),
        directory: test.root.path().join("downloads"),
        paused: false,
        files: None,
    }]);
    test.wait_for(|entry| entry.task.status == Status::Complete);
    let task = &test.worker.queue.entries[0].task;
    assert_eq!(fs::read(&task.path)?, b"<html>expired</html>");
    Ok(())
}

#[test]
fn checkpoint_guard_rejects_disguised_login_pages_even_on_confirmed_edits() -> Result<()> {
    for suffix in ["raw-login", "raw-range"] {
        let mut test = Fixture::new()?;
        let id = test.pause_partial()?;
        let entry = &test.worker.queue.entries[0];
        let original = entry.task.clone();
        let part = entry.part();
        let map = transfer::checkpoint(&part);
        let old_map = fs::read(&map)?;
        let old_part = fs::read(&part)?;
        let replacement = format!("{}/{suffix}?token=hidden", test.origin);
        for restart in [false, true] {
            let error = test
                .worker
                .apply_source(&id, replacement.clone(), restart)
                .unwrap_err();
            assert!(error.to_string().contains("网页"), "{suffix}: {error:#}");
            assert!(!format!("{error:#}").contains("hidden"));
            assert_eq!(test.worker.queue.entries[0].task, original);
            assert_eq!(fs::read(&map)?, old_map);
            assert_eq!(fs::read(&part)?, old_part);
        }
    }
    Ok(())
}

#[test]
fn checkpoint_guard_disguised_login_page_is_not_a_completed_file() -> Result<()> {
    for suffix in ["raw-login", "raw-range"] {
        let mut test = Fixture::new()?;
        test.add(suffix, false)?;
        test.wait_for(|entry| matches!(entry.task.status, Status::Complete | Status::Error));
        let entry = &test.worker.queue.entries[0];
        assert_eq!(entry.task.status, Status::Error, "{suffix}");
        assert!(entry.task.error.contains("网页"));
        assert!(!entry.task.path.exists());
        assert_eq!(fs::metadata(entry.part())?.len(), 0);
    }
    Ok(())
}

#[test]
fn checkpoint_guard_original_link_rechecks_expiry_and_requires_explicit_consent() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let entry = &test.worker.queue.entries[0];
    let original = entry.task.clone();
    let part = entry.part();
    let map = transfer::checkpoint(&part);
    let old_map = fs::read(&map)?;
    let old_part = fs::read(&part)?;
    *test.resource.lock().unwrap() = "length";
    let event = test.edit(&id, &original.source, false)?;
    assert!(matches!(
        event,
        Event::SourceConflict { gid, source, reason, done, total: Some(total) }
        if gid == id && source == original.source && reason.contains("大小")
            && done == original.done && total == SIZE as u64 + 1
    ));
    *test.resource.lock().unwrap() = "html";
    let rejected = test.edit(&id, &original.source, true)?;
    assert!(matches!(
        rejected,
        Event::SourceChangeFailed { gid, error } if gid == id && error.contains("网页")
    ));
    assert_eq!(Session::load(&test.worker.path)?.entries[0].task, original);
    assert_eq!(fs::read(&map)?, old_map);
    assert_eq!(fs::read(&part)?, old_part);
    *test.resource.lock().unwrap() = "whole";
    let confirmed = test.edit(&id, &original.source, true)?;
    assert!(matches!(
        confirmed,
        Event::SourceChanged { gid, retained: false } if gid == id
    ));
    assert_eq!(fs::metadata(&part)?.len(), 0);
    assert!(!map.exists());
    test.worker.limiter.set_limit(0);
    test.worker.resume(vec![id]);
    test.wait_for(|entry| entry.task.status == Status::Complete);
    assert_eq!(fs::read(original.path)?, vec![0x24; SIZE]);
    Ok(())
}

#[test]
fn checkpoint_guard_preserves_bytes_without_a_readable_map() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let part = test.worker.queue.entries[0].part();
    let map = transfer::checkpoint(&part);
    let old_part = fs::read(&part)?;
    let new = format!("{}/other", test.origin);
    fs::write(&map, b"invalid checkpoint")?;
    for broken in [true, false] {
        if !broken {
            fs::remove_file(&map)?;
        }
        let error = test.worker.change_source(&id, new.clone()).unwrap_err();
        assert!(error.is::<transfer::SourceConflict>());
        test.worker.resume(vec![id.clone()]);
        test.wait_for(|entry| matches!(entry.task.status, Status::Complete | Status::Error));
        assert_eq!(test.worker.queue.entries[0].task.status, Status::Error);
        assert_eq!(fs::read(&part)?, old_part);
        if broken {
            assert_eq!(fs::read(&map)?, b"invalid checkpoint");
        } else {
            assert!(!map.exists());
        }
    }
    assert!(!test.worker.apply_source(&id, new, true)?);
    assert_eq!(fs::metadata(part)?.len(), 0);
    Ok(())
}

#[test]
fn confirmed_restart_cannot_rename_or_splice_the_result() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let entry = &mut test.worker.queue.entries[0];
    entry.fail(anyhow::anyhow!("expired"));
    let original_path = entry.task.path.clone();
    let new = format!("{}/other", test.origin);
    assert!(test.worker.change_source(&id, new.clone()).is_err());
    assert!(!test.worker.apply_source(&id, new.clone(), true)?);
    let restored = Session::load(&test.worker.path)?;
    let entry = &restored.entries[0];
    assert_eq!(entry.task.status, Status::Paused);
    assert!(entry.task.error.is_empty() && entry.task.segments.is_empty());
    assert_eq!((entry.task.done, entry.task.total), (0, 0));
    assert_eq!(entry.task.source, new);
    assert_eq!(entry.task.path, original_path);
    assert!(!transfer::checkpoint(&entry.part()).exists());
    assert_eq!(fs::metadata(entry.part())?.len(), 0);
    test.worker.limiter.set_limit(0);
    test.worker.resume(vec![id.clone()]);
    test.wait_for(|entry| entry.task.status == Status::Complete);
    let task = &test.worker.queue.entries[0].task;
    assert_eq!(task.gid, id);
    assert_eq!(task.path, original_path);
    assert_eq!(fs::read(original_path)?, vec![0x24; SIZE]);
    Ok(())
}

#[test]
fn unstarted_jobs_reject_dead_links_and_running_jobs_cannot_be_edited() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.add("pending", true)?;
    let part = test.worker.queue.entries[0].part();
    fs::remove_file(&part)?;
    let original = test.worker.queue.entries[0].task.clone();
    let (tx, input) = mpsc::channel();
    tx.send(Command::ChangeSource {
        gid: id.clone(),
        source: format!("{}/denied", test.origin),
        restart: false,
    })?;
    tx.send(Command::Shutdown)?;
    assert!(!test.worker.drive(&input));
    assert!(matches!(test.replies.try_recv()?, Event::Ready(_)));
    assert!(matches!(test.replies.try_recv()?, Event::Snapshot(_)));
    assert!(matches!(
        test.replies.try_recv()?,
        Event::SourceChangeFailed { gid, error } if gid == id && error.contains("403")
    ));
    assert_eq!(test.worker.queue.entries[0].task, original);
    assert!(!part.exists());
    let new = format!("{}/other", test.origin);
    assert!(!test.worker.change_source(&id, new.clone())?);
    let entry = &test.worker.queue.entries[0];
    assert_eq!(entry.task.source, new);
    assert_eq!(entry.task.name, NAME);
    assert_eq!(entry.task.status, Status::Paused);
    assert_eq!(fs::metadata(&part)?.len(), 0);
    test.worker.resume(vec![id.clone()]);
    test.worker.fill_slots();
    assert!(test.worker.change_source(&id, original.source).is_err());
    assert_eq!(test.worker.queue.entries[0].task.source, new);
    test.worker.stop(&[id], Status::Paused);
    Ok(())
}

#[test]
fn rejected_edits_leave_task_and_checkpoint_intact() -> Result<()> {
    let mut test = Fixture::new()?;
    let other = Fixture::new()?;
    let id = test.pause_partial()?;
    test.add("taken", true)?;
    let playlist = test.add("stream.m3u8", true)?;
    let entry = &test.worker.queue.entries[0];
    let map = transfer::checkpoint(&entry.part());
    let before = fs::read(&map)?;
    let part = entry.part();
    let bytes = fs::read(&part)?;
    let task = entry.task.clone();
    for source in [
        "file:///outside".into(),
        "https://user:secret@example.org/file".into(),
        format!("{}/expired#fragment", test.origin),
        format!("{}/taken", test.origin),
        format!("{}/stream.M3U8?key=test", test.origin),
        format!("{}/playlist", test.origin),
        format!("{}/denied", test.origin),
        format!("{}/denied", other.origin),
    ] {
        assert!(test.worker.change_source(&id, source).is_err());
    }
    assert!(
        test.worker
            .change_source(&playlist, format!("{}/other", test.origin))
            .is_err()
    );
    let valid = test.worker.path.clone();
    test.worker.path = valid.join("queue.json");
    for (suffix, restart) in [("renewed", false), ("other", true)] {
        assert!(
            test.worker
                .apply_source(&id, format!("{}/{suffix}", test.origin), restart)
                .is_err()
        );
        assert_eq!(fs::read(&map)?, before);
        assert_eq!(fs::read(&part)?, bytes);
        assert_eq!(test.worker.queue.entries[0].task, task);
        assert_eq!(Session::load(&valid)?.entries[0].task, task);
    }
    Ok(())
}
