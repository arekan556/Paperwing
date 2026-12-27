use super::*;
use axum::{
    Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize},
    },
};
use tokio::{net::TcpListener, sync::watch};

fn packet(n: u8) -> Vec<u8> {
    let mut data = vec![n; 188];
    data[..4].copy_from_slice(&[0x47, 0x01, 0x10, 0x10]);
    data
}

fn atom(name: &[u8; 4], n: u8) -> Vec<u8> {
    let mut data = vec![0, 0, 0, 9];
    data.extend_from_slice(name);
    data.push(n);
    data
}
fn mp4() -> Vec<u8> {
    [
        atom(b"ftyp", 1),
        atom(b"moov", 2),
        atom(b"moof", 3),
        atom(b"mdat", 4),
        atom(b"moof", 5),
        atom(b"mdat", 6),
    ]
    .concat()
}
#[derive(Default)]
struct Log {
    hits: Mutex<Vec<String>>,
    stall: AtomicBool,
    failures: AtomicUsize,
    second_segment: tokio::sync::Notify,
    cut_stream: tokio::sync::Notify,
}

const MASTER: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=40,CODECS=\"avc1.42E01E,mp4a.40.2\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100\nmedia/play.m3u8\n";
const VOD: &str = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:1,\n../first.ts\n#EXTINF:2,\nsecond.ts\n#EXT-X-ENDLIST\n";
const MP4: &str = "#EXTM3U\n#EXT-X-MAP:URI=\"body.mp4\",BYTERANGE=\"18@0\"\n#EXTINF:1,\n#EXT-X-BYTERANGE:18@18\nbody.mp4\n#EXTINF:1,\n#EXT-X-BYTERANGE:18\nbody.mp4\n#EXT-X-ENDLIST\n";

async fn serve(
    State(log): State<Arc<Log>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let name = uri.path();
    log.hits.lock().expect("log").push(name.to_owned());
    match name {
        "/master.m3u8" => MASTER.into_response(),
        "/media/play.m3u8" => VOD.into_response(),
        "/movie.m3u8" => MP4.into_response(),
        "/body.mp4" => {
            let (left, right) = headers["range"]
                .to_str()
                .expect("header")
                .strip_prefix("bytes=")
                .expect("unit")
                .split_once('-')
                .expect("range");
            let a = left.parse::<usize>().expect("first");
            let b = right.parse::<usize>().expect("last");
            (
                StatusCode::PARTIAL_CONTENT,
                [("content-range", format!("bytes {a}-{b}/54"))],
                mp4()[a..=b].to_vec(),
            )
                .into_response()
        }
        "/first.ts" => {
            sleep(Duration::from_millis(45)).await;
            packet(1).into_response()
        }
        "/media/second.ts" => {
            if log.stall.load(Relaxed) {
                sleep(Duration::from_secs(5)).await;
            }
            packet(2).into_response()
        }
        "/broken.m3u8" => VOD
            .replace("../first.ts", "first.ts")
            .replace("second.ts", "bad.ts")
            .into_response(),
        "/bad.ts" => "<html>missing file</html>".into_response(),
        "/retry.m3u8" => "#EXTM3U\n#EXTINF:4,\nretry.ts\n#EXT-X-ENDLIST".into_response(),
        "/cut.m3u8" => "#EXTM3U\n#EXTINF:4,\ncut.ts\n#EXT-X-ENDLIST".into_response(),
        "/cut.ts" if log.failures.fetch_add(1, Relaxed) == 0 => {
            let first = stream::once(async { Ok::<_, std::io::Error>(vec![0; 100]) });
            let cut = stream::once(async move {
                log.cut_stream.notified().await;
                Err::<Vec<u8>, _>(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
            });
            axum::body::Body::from_stream(first.chain(cut)).into_response()
        }
        "/cut.ts" => packet(7).into_response(),
        "/serial.m3u8" => {
            "#EXTM3U\n#EXTINF:1,\nmissing.ts\n#EXTINF:1,\nnext.ts\n#EXT-X-ENDLIST".into_response()
        }
        "/parallel.m3u8" => {
            "#EXTM3U\n#EXTINF:1,\nwait.ts\n#EXTINF:1,\nnext.ts\n#EXT-X-ENDLIST".into_response()
        }
        "/wait.ts" => {
            log.second_segment.notified().await;
            packet(3).into_response()
        }
        "/next.ts" => {
            log.second_segment.notify_one();
            packet(4).into_response()
        }
        "/retry.ts" => {
            if log.failures.fetch_add(1, Relaxed) == 0 {
                StatusCode::BAD_GATEWAY.into_response()
            } else {
                packet(5).into_response()
            }
        }
        "/denied.m3u8" => VOD.replace("second.ts", "missing.ts").into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

type Transfer = (
    watch::Sender<bool>,
    Arc<Progress>,
    tokio::task::JoinHandle<Result<bool>>,
);

struct Server {
    base: String,
    log: Arc<Log>,
    worker: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.worker.abort();
    }
}
impl Server {
    async fn new() -> Result<Self> {
        let log = Arc::new(Log::default());
        let router = Router::new().fallback(get(serve)).with_state(log.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let worker =
            tokio::spawn(async move { axum::serve(listener, router).await.expect("test server") });
        Ok(Self { base, log, worker })
    }

    fn count(&self, name: &str) -> usize {
        self.log
            .hits
            .lock()
            .expect("hits")
            .iter()
            .filter(|item| *item == name)
            .count()
    }

    fn start(&self, name: &str, part: &Path) -> Result<Transfer> {
        self.start_with(name, part, Network::default())
    }

    fn start_with(&self, name: &str, part: &Path, network: Network) -> Result<Transfer> {
        let client = transfer::client_builder().no_proxy().build()?;
        let job = Job {
            source: format!("{}/{}", self.base, name),
            part: part.into(),
            connections: 2,
            network,
        };
        let (tx, rx) = watch::channel(false);
        let progress = Arc::new(Progress::default());
        let control = Control {
            progress: progress.clone(),
            cancel: rx,
            limiter: Arc::new(Limiter::new(0)),
        };
        Ok((tx, progress, tokio::spawn(download(client, job, control))))
    }
}

#[tokio::test]
async fn disk_space_check_for_byte_range_playlist_precedes_any_output_reset() -> Result<()> {
    let root = tempfile::tempdir()?;
    let server = Server::new().await?;
    let job = Job {
        source: format!("{}/movie.m3u8", server.base),
        part: root.path().join("partial"),
        connections: 2,
        network: Network::default(),
    };
    fs::write(&job.part, b"abc")?;
    let (_tx, cancel) = watch::channel(false);
    let control = Control {
        progress: Arc::default(),
        cancel,
        limiter: Arc::new(Limiter::new(0)),
    };
    let client = transfer::client_builder().no_proxy().build()?;
    let err = crate::engine::disk::TEST_FREE
        .scope(Some(50), run(&client, &job, &control))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("51 B"), "{err}");
    assert_eq!(control.progress.total.load(Relaxed), 54);
    assert_eq!(server.count("/body.mp4"), 0);
    assert_eq!(fs::read(job.part)?, b"abc");
    Ok(())
}

#[test]
fn unsupported_or_unsafe_manifests_are_never_dispatched() -> Result<()> {
    assert!(matches("https://test.example/film.M3U8?quality=1"));
    assert_eq!(
        output_name("https://test.example/a%3Bb.m3u8", false)?,
        "attachment; filename*=UTF-8''a%3Bb.ts"
    );
    assert!(!matches("https://test.example/film.mp4?q=x.m3u8"));
    let url = Url::parse("https://media.example/a/file.m3u8")?;
    for header in [
        "#EXT-X-KEY:METHOD=AES-128,URI=\"ignore\"",
        "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES",
        "#EXT-X-GAP",
        "#EXT-X-DISCONTINUITY",
        "#EXT-X-DEFINE:NAME=\"a\",VALUE=\"x\"",
        "#EXT-X-I-FRAMES-ONLY",
    ] {
        assert!(
            manifest::parse(
                &url,
                VOD.replace("#EXT-X-PLAYLIST-TYPE:VOD", header).as_bytes()
            )
            .is_err(),
            "{header}"
        );
    }
    for target in [
        "file:///d:/secret",
        "http://media.example/part.ts",
        "https://user:pass@media.example/part.ts",
        "https://127.0.0.1:110/part.ts",
        "https://[::1]/part.ts",
        r"\\server\file",
        "javascript:bad",
    ] {
        assert!(
            manifest::parse(&url, VOD.replace("../first.ts", target).as_bytes()).is_err(),
            "{target}"
        );
    }
    for text in [
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,AUDIO=\"aac\"\nplay.m3u8",
        "#EXTM3U\n#EXTINF:1,\na.ts\n",
        "#EXTM3U\n#EXTINF:1,\n#EXT-X-ENDLIST",
        "#EXTM3U\n#EXT-X-ENDLIST",
        "#EXTM3U\n#EXTINF:1,\n#EXT-X-BYTERANGE:12\nb.ts\n#EXT-X-ENDLIST",
    ] {
        assert!(manifest::parse(&url, text.as_bytes()).is_err(), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn master_selects_highest_combined_stream_and_preserves_order() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("vod.part");
    fs::write(&part, [])?;
    let (_tx, info, task) = server.start("master.m3u8?token=secret", &part)?;
    assert!(task.await??);
    assert_eq!(fs::read(&part)?, [packet(1), packet(2)].concat());
    assert_eq!(info.total.load(Relaxed), 376);
    assert_eq!(info.connections.load(Relaxed), 0);
    assert_eq!(server.count("/low.m3u8"), 0);
    assert!(
        info.disposition
            .lock()
            .expect("name")
            .as_ref()
            .is_some_and(|s| s.ends_with("master.ts"))
    );
    assert!(!fs::read_to_string(transfer::checkpoint(&part))?.contains("secret"));
    Ok(())
}

#[tokio::test]
async fn init_and_adjacent_mp4_ranges_have_exact_lengths() -> Result<()> {
    let server = Server::new().await?;
    let file = tempfile::NamedTempFile::new()?;
    let (_tx, info, task) = server.start("movie.m3u8", file.path())?;
    assert!(task.await??);
    assert_eq!(fs::read(file.path())?, mp4());
    assert_eq!(server.count("/body.mp4"), 3);
    assert!(
        info.disposition
            .lock()
            .expect("name")
            .as_ref()
            .is_some_and(|s| s.ends_with("movie.mp4"))
    );
    fs::remove_file(transfer::checkpoint(file.path()))?;
    Ok(())
}

#[tokio::test]
async fn canceled_vod_resumes_at_boundary_and_rejects_modified_prefix() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("pause.part");
    fs::write(&part, [])?;
    server.log.stall.store(true, Relaxed);
    let (tx, info, task) = server.start("master.m3u8", &part)?;
    timeout(Duration::from_secs(3), async {
        while info.done.load(Relaxed) != 188 || progress(&part) != 188 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(1), task).await???);
    assert_eq!(info.done.load(Relaxed), 188);
    assert_eq!(progress(&part), 188);
    server.log.stall.store(false, Relaxed);
    let (_tx, info, task) = server.start("master.m3u8", &part)?;
    assert!(task.await??);
    assert_eq!(info.done.load(Relaxed), 376);
    assert_eq!(server.count("/first.ts"), 1);
    assert_eq!(fs::read(&part)?, [packet(1), packet(2)].concat());
    fs::write(&part, vec![0; 376])?;
    let (_tx, _, task) = server.start("master.m3u8", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/first.ts"), 2);
    assert_eq!(fs::read(part)?, [packet(1), packet(2)].concat());
    Ok(())
}

#[tokio::test]
async fn retries_transient_errors_but_never_finishes_malformed_or_missing_segments() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    for name in ["broken.m3u8", "denied.m3u8", "retry.m3u8"] {
        let part = dir.path().join(name);
        fs::write(&part, [])?;
        let (_tx, info, task) = server.start(name, &part)?;
        let result = task.await?;
        if name == "retry.m3u8" {
            assert!(result?);
            assert_eq!(fs::read(&part)?, packet(5));
            assert_eq!(server.count("/retry.ts"), 2);
        } else {
            assert!(result.is_err());
            assert_eq!(info.done.load(Relaxed), 188);
            assert_eq!(progress(&part), 188);
        }
    }
    Ok(())
}

#[tokio::test]
async fn damaged_segment_index_cannot_skip_or_duplicate_data() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("index.part");
    fs::write(&part, [])?;
    let (_tx, _, task) = server.start("master.m3u8", &part)?;
    assert!(task.await??);
    let path = transfer::checkpoint(&part);
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    saved["next"] = 1.into();
    fs::write(&path, serde_json::to_vec(&saved)?)?;
    let (_tx, _, task) = server.start("master.m3u8", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/first.ts"), 2);
    assert_eq!(fs::read(part)?, [packet(1), packet(2)].concat());
    Ok(())
}

#[tokio::test]
async fn segment_retry_budget_is_independent_from_manifest_requests() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (retries, hls_retries, success) in [(3, 0, false), (0, 1, true)] {
        let server = Server::new().await?;
        let part = dir.path().join(format!("attempt-{hls_retries}.part"));
        fs::write(&part, [])?;
        let options = Network {
            retries,
            hls_retries,
            retry_delay_ms: 100,
            ..Network::default()
        };
        let (_tx, info, task) = server.start_with("retry.m3u8", &part, options)?;
        let outcome = timeout(Duration::from_secs(5), task).await??;
        assert_eq!(outcome.is_ok(), success);
        assert_eq!(server.count("/retry.ts"), if success { 2 } else { 1 });
        assert_eq!(info.connections.load(Relaxed), 0);
        if success {
            assert!(outcome?);
            assert_eq!(fs::read(part)?, packet(5));
        } else {
            assert_eq!(info.done.load(Relaxed), 0);
            assert!(fs::read(part)?.is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn configured_segment_window_bounds_requests_and_keeps_playlist_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("window.part");
    fs::write(&part, [])?;
    let single = Network {
        hls_parallel: 1,
        ..Network::default()
    };
    let (_tx, _info, task) = server.start_with("serial.m3u8", &part, single)?;
    assert!(timeout(Duration::from_secs(5), task).await??.is_err());
    assert_eq!(server.count("/missing.ts"), 1);
    assert_eq!(server.count("/next.ts"), 0);
    let double = Network {
        hls_parallel: 2,
        ..Network::default()
    };
    let (_tx, _info, task) = server.start_with("parallel.m3u8", &part, double)?;
    assert!(timeout(Duration::from_secs(5), task).await???);
    assert_eq!(server.count("/next.ts"), 1);
    assert_eq!(fs::read(part)?, [packet(3), packet(4)].concat());
    Ok(())
}

#[tokio::test]
async fn pause_interrupts_hls_segment_retry_delay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("paused.part");
    fs::write(&part, [])?;
    let options = Network {
        retry_delay_ms: 30000,
        ..Network::default()
    };
    let (tx, info, task) = server.start_with("retry.m3u8", &part, options)?;
    timeout(Duration::from_secs(2), async {
        while server.count("/retry.ts") == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(2), task).await???);
    assert_eq!(info.connections.load(Relaxed), 0);
    assert_eq!(info.done.load(Relaxed), 0);
    assert_eq!(server.count("/retry.ts"), 1);
    Ok(())
}

#[tokio::test]
async fn retry_of_an_interrupted_segment_rolls_back_inflight_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("partial.part");
    fs::write(&part, [])?;
    let options = Network {
        hls_retries: 1,
        retry_delay_ms: 100,
        ..Network::default()
    };
    let (_tx, info, task) = server.start_with("cut.m3u8", &part, options)?;
    timeout(Duration::from_secs(3), async {
        while info.done.load(Relaxed) != 100 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(progress(&part), 0);
    server.log.cut_stream.notify_one();
    assert!(timeout(Duration::from_secs(5), task).await???);
    assert_eq!(server.count("/cut.ts"), 2);
    assert_eq!(info.done.load(Relaxed), 188);
    assert_eq!(info.total.load(Relaxed), 188);
    assert_eq!(fs::read(part)?, packet(7));
    Ok(())
}
