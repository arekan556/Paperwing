use super::super::{Event, Scheduler, Settings, Status, Submission};
use super::*;
use anyhow::{Result, anyhow, ensure};
use axum::{
    Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    fs,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

#[path = "limit_tests.rs"]
mod http_limit_tests;

fn rule(host: &str, concurrent: u32, connections: u32, limit: u64) -> Rule {
    Rule {
        host: host.into(),
        concurrent,
        connections,
        limit,
    }
}

#[test]
fn cache_follows_rule_reordering_and_discards_replaced_task_sources() {
    let broad = rule("example.invalid", 1, 2, 1024);
    let specific = rule("cdn.example.invalid", 2, 4, 4096);
    let mut sites = Sites::new(std::slice::from_ref(&broad));
    let mut task = Task {
        source: "http://cdn.example.invalid/old".into(),
        gid: "id".into(),
        ..Default::default()
    };
    assert_eq!(sites.for_task(&task), Some(0));
    let bucket = sites.bucket(Some(0)).expect("site bucket");
    sites.replace(&[specific, broad]);
    assert_eq!(sites.for_task(&task), Some(0));
    assert!(!Arc::ptr_eq(
        &sites.bucket(Some(0)).expect("child"),
        &bucket
    ));
    assert!(Arc::ptr_eq(
        &sites.bucket(Some(1)).expect("parent"),
        &bucket
    ));
    sites.forget(&task.gid);
    task.source = "http://cdn.unrelated.invalid/new".into();
    assert_eq!(sites.for_task(&task), None);
    sites.replace(&[]);
    assert_eq!(sites.for_task(&task), None);
    assert!(sites.by_job.is_empty());
}

/// All names are reserved .invalid hosts. A loopback HTTP proxy serves the
/// entire fixture, including the different origin used for HLS segments.
struct Server {
    paths: Mutex<Vec<String>>,
    ranges: Mutex<Vec<(usize, usize)>>,
    release: Semaphore,
}

impl Server {
    fn seen(&self, path: &str) -> bool {
        self.paths.lock().expect("paths").iter().any(|p| p == path)
    }
}

const SIZE: usize = 4 * 1024 * 1024;
const PLAYLIST: &str = "#EXTM3U\n#EXTINF:1,\nhttp://media.other.invalid/first.ts\n#EXTINF:1,\nhttp://media.other.invalid/second.ts\n#EXT-X-ENDLIST\n";

fn packet(value: u8) -> Vec<u8> {
    let mut data = [value; 188];
    data[..4].copy_from_slice(&[0x47, 0x01, 0x10, 0x10]);
    data.repeat(4)
}

async fn serve(
    State(server): State<Arc<Server>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path();
    server.paths.lock().expect("paths").push(path.into());
    if path.starts_with("/hold/") || path == "/first.ts" {
        server.release.acquire().await.expect("test gate").forget();
    }
    match path {
        "/range" | "/gated" => {
            let bounds = headers["range"]
                .to_str()
                .expect("range")
                .strip_prefix("bytes=")
                .expect("unit");
            let (a, b) = bounds.split_once('-').expect("bounds");
            let start: usize = a.parse().expect("start");
            let end = b.parse::<usize>().expect("end") + 1;
            if end != 1 {
                server.ranges.lock().expect("ranges").push((start, end));
                if path == "/gated" {
                    server.release.acquire().await.expect("range gate").forget();
                }
            }
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    ("content-range", format!("bytes {start}-{}/{SIZE}", end - 1)),
                    ("etag", "\"file\"".to_owned()),
                ],
                vec![7u8; end - start],
            )
                .into_response()
        }
        "/playlist.m3u8" => PLAYLIST.into_response(),
        "/first.ts" => packet(1).into_response(),
        "/second.ts" => packet(2).into_response(),
        "/payload" => vec![42u8; 8192].into_response(),
        _ => "served".into_response(),
    }
}

struct Fixture {
    worker: Scheduler,
    replies: mpsc::Receiver<Event>,
    log: Arc<Server>,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(rules: Vec<Rule>, concurrent: u32, connections: u32) -> Result<Self> {
        site_rules::validate(&rules)?;
        let dir = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut settings = Settings {
            directory: dir.path().join("downloads"),
            concurrent,
            connections,
            ..Settings::default()
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        settings.extra.network.proxy = format!("http://{}", listener.local_addr()?);
        settings.extra.network.retries = 0;
        settings.extra.sites = rules;
        let worker = Scheduler::open(&dir.path().join("http"), settings, events)?;
        let log = Arc::new(Server {
            paths: Mutex::default(),
            ranges: Mutex::default(),
            release: Semaphore::new(0),
        });
        let app = Router::new().fallback(get(serve)).with_state(log.clone());
        worker.runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("test listener");
            axum::serve(listener, app).await.expect("test server");
        });
        Ok(Self {
            worker,
            replies,
            log,
            dir,
        })
    }

    fn add(&mut self, jobs: &[&str]) -> Result<Vec<String>> {
        let requests = jobs
            .iter()
            .map(|url| Submission {
                source: format!("http://{url}"),
                directory: self.dir.path().join("downloads"),
                filename: None,
                paused: false,
                files: None,
            })
            .collect();
        self.worker.add(requests);
        let Event::Added(ids) = self.replies.try_recv()? else {
            return Err(anyhow!("任务未提交"));
        };
        ensure!(ids.len() == jobs.len(), "任务数不符");
        self.worker.fill_slots();
        Ok(ids)
    }

    fn edit(&mut self, rules: Vec<Rule>) -> Result<()> {
        site_rules::validate(&rules)?;
        let mut next = self.worker.settings.clone();
        next.extra.sites = rules;
        self.worker.configure(next);
        assert!(matches!(self.replies.try_recv()?, Event::Configured(_)));
        self.worker.fill_slots();
        Ok(())
    }

    fn task(&self, index: usize) -> &Task {
        &self.worker.queue.entries[index].task
    }

    fn wait(&mut self, until: impl Fn(&Self) -> bool) -> Result<()> {
        let start = Instant::now();
        loop {
            self.worker.poll();
            self.worker.fill_slots();
            for entry in &self.worker.queue.entries {
                ensure!(entry.task.status != Status::Error, "{}", entry.task.error);
            }
            if until(self) {
                return Ok(());
            }
            ensure!(start.elapsed() < Duration::from_secs(6), "站点调度超时");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn full_parent_site_skips_to_other_hosts_without_losing_fifo_order() -> Result<()> {
    let mut f = Fixture::new(vec![rule("example.invalid", 1, 4, 0)], 2, 4)?;
    f.add(&[
        "a.example.invalid/hold/a",
        "b.example.invalid/hold/b",
        "example.invalid:8080/hold/c",
        "another.invalid/ok",
    ])?;
    f.wait(|f| f.task(3).status == Status::Complete && f.log.seen("/hold/a"))?;
    assert_eq!(f.task(0).status, Status::Active);
    assert_eq!(f.task(1).status, Status::Waiting);
    assert_eq!(f.task(2).status, Status::Waiting);
    assert!(!f.log.seen("/hold/b"));
    assert!(!f.log.seen("/hold/c"));
    f.log.release.add_permits(1);
    f.wait(|f| f.log.seen("/hold/b"))?;
    assert_eq!(f.task(0).status, Status::Complete);
    assert_eq!(f.task(2).status, Status::Waiting);
    assert!(!f.log.seen("/hold/c"));
    f.log.release.add_permits(2);
    f.wait(|f| f.task(2).status == Status::Complete)?;
    assert_eq!(f.task(1).status, Status::Complete);
    Ok(())
}

#[test]
fn live_edits_reclassify_existing_writers_without_stopping_them() -> Result<()> {
    let mut f = Fixture::new(vec![], 3, 4)?;
    let ids = f.add(&["a.example.invalid/hold/a", "b.example.invalid/hold/b"])?;
    f.wait(|f| f.log.seen("/hold/a") && f.log.seen("/hold/b"))?;
    let broad = rule("example.invalid", 1, 1, 1_024);
    f.edit(vec![broad.clone()])?;
    f.add(&["b.example.invalid/ok"])?;
    assert_eq!(f.task(0).status, Status::Active);
    assert_eq!(f.task(1).status, Status::Active);
    assert_eq!(f.task(2).status, Status::Waiting);
    for gid in &ids {
        assert_eq!(f.worker.active[gid].limiter.quantum(), 128);
    }
    let specific = rule("b.example.invalid", 2, 2, 4096);
    f.edit(vec![specific, broad])?;
    f.wait(|f| f.task(2).status == Status::Complete)?;
    assert_eq!(f.worker.active[&ids[0]].limiter.quantum(), 128);
    assert_eq!(f.worker.active[&ids[1]].limiter.quantum(), 512);
    f.edit(vec![])?;
    for gid in &ids {
        assert_eq!(f.worker.active[gid].limiter.quantum(), 65536);
    }
    f.log.release.add_permits(2);
    f.wait(|f| f.worker.active.is_empty())?;
    let paths = f.log.paths.lock().expect("paths");
    assert_eq!(paths.iter().filter(|s| s.starts_with("/hold/")).count(), 2);
    Ok(())
}

#[test]
fn edited_source_can_leave_a_busy_site_before_resume() -> Result<()> {
    let mut f = Fixture::new(vec![rule("example.invalid", 1, 1, 0)], 2, 4)?;
    let ids = f.add(&["example.invalid/hold/a", "example.invalid/pending"])?;
    assert_eq!(f.task(1).status, Status::Waiting);
    f.worker.stop(&ids[1..], Status::Paused);
    let retained = f
        .worker
        .change_source(&ids[1], "http://other.invalid/ok".into())?;
    assert!(!retained);
    f.worker.resume(vec![ids[1].clone()]);
    f.wait(|f| f.task(1).status == Status::Complete)?;
    assert_eq!(f.task(0).status, Status::Active);
    assert_eq!(fs::read(&f.task(1).path)?, b"served");
    f.log.release.add_permits(1);
    f.wait(|f| f.worker.active.is_empty())?;
    Ok(())
}

#[test]
fn byte_ranges_obey_the_lower_of_global_and_site_connection_caps() -> Result<()> {
    for (global, local, lanes) in [(4, 2, 2), (1, 4, 1)] {
        let mut f = Fixture::new(vec![rule("example.invalid", 1, local, 0)], 1, global)?;
        f.add(&["a.example.invalid/range"])?;
        f.wait(|f| f.task(0).status == Status::Complete)?;
        let mut ranges = f.log.ranges.lock().expect("ranges").clone();
        ranges.sort_unstable();
        assert_eq!(ranges.len(), lanes);
        for (i, range) in ranges.into_iter().enumerate() {
            assert_eq!(range, (i * SIZE / lanes, (i + 1) * SIZE / lanes));
        }
        let data = fs::read(&f.task(0).path)?;
        assert_eq!(data.len(), SIZE);
        assert!(data.iter().all(|v| *v == 7));
    }
    Ok(())
}

#[test]
fn removing_a_live_rate_cap_wakes_an_in_progress_transfer() -> Result<()> {
    let mut f = Fixture::new(vec![rule("example.invalid", 1, 4, 1024)], 1, 4)?;
    f.add(&["example.invalid/payload"])?;
    f.wait(|f| f.task(0).done > 0)?;
    assert!(f.task(0).done < 8192);
    f.edit(vec![rule("example.invalid", 1, 4, 0)])?;
    f.wait(|f| f.task(0).status == Status::Complete)?;
    assert_eq!(fs::read(&f.task(0).path)?, vec![42; 8192]);
    assert_eq!(f.log.paths.lock().expect("paths").len(), 1);
    Ok(())
}

#[test]
fn hls_cdn_segments_share_the_original_sites_budget_and_connection_cap() -> Result<()> {
    let mut f = Fixture::new(vec![rule("example.invalid", 1, 1, 1024)], 3, 4)?;
    f.add(&[
        "origin.example.invalid/playlist.m3u8",
        "other.example.invalid/ok",
    ])?;
    // The server can receive the request between a queue snapshot and this
    // check. Wait for that snapshot to reflect the active segment as well.
    f.wait(|f| f.log.seen("/first.ts") && f.task(0).connections > 0)?;
    assert_eq!(f.task(0).connections, 1);
    assert_eq!(f.task(1).status, Status::Waiting);
    assert!(!f.log.seen("/second.ts"));
    let start = Instant::now();
    f.log.release.add_permits(1);
    f.wait(|f| f.task(1).status == Status::Complete)?;
    // 1504 bytes at 1024 B/s. Leave a generous margin for idle bucket credit.
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(fs::read(&f.task(0).path)?, [packet(1), packet(2)].concat());
    Ok(())
}
