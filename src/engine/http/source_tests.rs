//! Change a live task through the same queue used by the desktop. The origin
//! gives two different resources an identical ETag and length on purpose.
use super::*;
use axum::{
    Router,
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

async fn serve(Route(name): Route<String>, headers: HeaderMap) -> Response {
    match name.as_str() {
        "expired" | "renewed" => return Redirect::temporary("/asset").into_response(),
        "playlist" => return Redirect::temporary("/stream.m3u8").into_response(),
        "stream.m3u8" => {
            return "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na.ts\n#EXTINF:1,\nb.ts\n#EXT-X-ENDLIST\n".into_response()
        }
        "a.ts" => return packet(1).to_vec().into_response(),
        "b.ts" => return packet(2).repeat(4096).into_response(),
        "denied" => return StatusCode::FORBIDDEN.into_response(),
        _ => {}
    }
    let byte = if name == "asset" { 0x42 } else { 0x24 };
    let data = Bytes::from(vec![byte; SIZE]);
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
                format!("bytes {first}-{last}/{SIZE}"),
            )],
            data.slice(first..=last),
        )
            .into_response()
    } else {
        data.into_response()
    };
    response
        .headers_mut()
        .insert(header::ETAG, "\"same\"".parse().expect("ETag"));
    if name == "other" {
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
        worker.runtime.spawn(async move {
            let app = Router::new().route("/{name}", get(serve));
            axum::serve(listener, app).await.expect("HTTP server");
        });
        Ok(Self {
            worker,
            replies,
            root,
            origin,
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
fn unrelated_resource_resets_progress_and_cannot_rename_or_splice_the_result() -> Result<()> {
    let mut test = Fixture::new()?;
    let id = test.pause_partial()?;
    let entry = &mut test.worker.queue.entries[0];
    entry.fail(anyhow::anyhow!("expired"));
    let original_path = entry.task.path.clone();
    let new = format!("{}/other", test.origin);
    assert!(!test.worker.change_source(&id, new.clone())?);
    let restored = Session::load(&test.worker.path)?;
    let entry = &restored.entries[0];
    assert_eq!(entry.task.status, Status::Paused);
    assert!(entry.task.error.is_empty() && entry.task.segments.is_empty());
    assert_eq!((entry.task.done, entry.task.total), (0, 0));
    assert_eq!(entry.task.source, new);
    assert_eq!(entry.task.path, original_path);
    assert!(!transfer::checkpoint(&entry.part()).exists());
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
    for suffix in ["renewed", "other"] {
        assert!(
            test.worker
                .change_source(&id, format!("{}/{suffix}", test.origin))
                .is_err()
        );
        assert_eq!(fs::read(&map)?, before);
        assert_eq!(test.worker.queue.entries[0].task, task);
        assert_eq!(Session::load(&valid)?.entries[0].task, task);
    }
    Ok(())
}
