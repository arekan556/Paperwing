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
    redirect: Mutex<String>,
    stall: AtomicBool,
    bad_audio: AtomicBool,
    failures: AtomicUsize,
    second_segment: tokio::sync::Notify,
    retry_started: tokio::sync::Notify,
    cut_stream: tokio::sync::Notify,
}

const MASTER: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=40,CODECS=\"avc1.42E01E,mp4a.40.2\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100\nmedia/play.m3u8\n";
const VOD: &str = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:1,\n../first.ts\n#EXTINF:2,\nsecond.ts\n#EXT-X-ENDLIST\n";
const MP4: &str = "#EXTM3U\n#EXT-X-MAP:URI=\"body.mp4\",BYTERANGE=\"18@0\"\n#EXTINF:1,\n#EXT-X-BYTERANGE:18@18\nbody.mp4\n#EXTINF:1,\n#EXT-X-BYTERANGE:18\nbody.mp4\n#EXT-X-ENDLIST\n";

const SPLIT: &str = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Main",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE="en",URI="audio.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360,CODECS="avc1.42E01E,mp4a.40.2",AUDIO="a"
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,CODECS="avc1.42E01E,mp4a.40.2",AUDIO="a"
high.m3u8
"#;

const DASH: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT0.042666S">
  <Period>
    <AdaptationSet contentType="video" mimeType="video/mp4" codecs="avc1.42E01E">
      <SegmentTemplate timescale="48000" duration="1024" initialization="$RepresentationID$.mp4" media="$RepresentationID$-$Number$.m4s"/>
      <Representation id="low" bandwidth="500000" width="640" height="360"/>
      <Representation id="high" bandwidth="3000000" width="1920" height="1080"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" lang="en" mimeType="audio/mp4" codecs="mp4a.40.2">
      <SegmentTemplate timescale="48000" duration="1024" initialization="audio.mp4" media="audio-$Number$.m4s"/>
      <Representation id="audio" bandwidth="64000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;

async fn serve(
    State(log): State<Arc<Log>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let name = uri.path();
    log.hits.lock().expect("log").push(name.to_owned());
    match name {
        "/split.m3u8" => SPLIT.into_response(),
        "/split-ts.m3u8" => SPLIT
            .replace("high.m3u8", "media/play.m3u8")
            .into_response(),
        "/split-bad-audio.m3u8" => SPLIT
            .replace("audio.m3u8", "media/play.m3u8")
            .into_response(),
        "/film.mpd" => DASH.into_response(),
        "/hop.mpd" | "/hop.m3u8" => {
            axum::response::Redirect::temporary(&log.redirect.lock().expect("redirect"))
                .into_response()
        }
        "/single.mpd" | "/gap.mpd" => {
            let last = if name == "/gap.mpd" {
                "replayed.m4s"
            } else {
                "audio-2.m4s"
            };
            format!(
                r#"<MPD><Period><AdaptationSet mimeType="audio/mp4" codecs="mp4a.40.2">
                <Representation id="a" bandwidth="64000"><SegmentList>
                <Initialization sourceURL="audio.mp4"/>
                <SegmentURL media="audio-1.m4s"/><SegmentURL media="{last}"/>
                </SegmentList></Representation></AdaptationSet></Period></MPD>"#
            )
            .into_response()
        }
        "/replayed.m4s" => mux::fixtures::fragment(false, 0).into_response(),
        "/low.m3u8" | "/high.m3u8" | "/audio.m3u8" => {
            let track = name.trim_end_matches(".m3u8");
            format!("#EXTM3U\n#EXT-X-MAP:URI=\"{track}.mp4\"\n#EXTINF:0.021333,\n{track}-1.m4s\n#EXTINF:0.021333,\n{track}-2.m4s\n#EXT-X-ENDLIST\n").into_response()
        }
        "/low.mp4" | "/high.mp4" => mux::fixtures::init(true).into_response(),
        "/audio.mp4" => mux::fixtures::init(false).into_response(),
        "/low-1.m4s" | "/high-1.m4s" => mux::fixtures::fragment(true, 0).into_response(),
        "/low-2.m4s" | "/high-2.m4s" => mux::fixtures::fragment(true, 1).into_response(),
        "/audio-1.m4s" => mux::fixtures::fragment(false, 0).into_response(),
        "/audio-2.m4s" => {
            if log.stall.load(Relaxed) {
                sleep(Duration::from_secs(5)).await;
            }
            if log.bad_audio.load(Relaxed) {
                return "<html>audio unavailable</html>".into_response();
            }
            mux::fixtures::fragment(false, 1).into_response()
        }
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
            log.retry_started.notify_one();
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
        Ok((tx, progress, tokio::spawn(download(job, control))))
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
    let client = Transport::new(&job.source, &job.network, false)?;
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
    timeout(Duration::from_secs(2), server.log.retry_started.notified()).await?;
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

#[test]
fn dash_vod_dispatch_uses_only_the_http_path() {
    assert!(matches("https://test.example/dir/movie.MPD?quality=1#go"));
    assert!(!matches(
        "https://test.example/dir/movie.mp4?x=manifest.mpd"
    ));
    assert!(!matches("ftp://test.example/dir/movie.mpd"));
}

#[tokio::test]
async fn dash_vod_invalid_selection_never_uses_a_different_hls_stream() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("keep.part");
    fs::write(&part, b"keep this prefix")?;
    let (_tx, _, task) = server.start("master.m3u8#pf-v1=bad", &part)?;
    assert!(task.await?.is_err());
    assert_eq!(server.count("/master.m3u8"), 0);
    assert_eq!(server.count("/media/play.m3u8"), 0);
    assert_eq!(fs::read(part)?, b"keep this prefix");
    Ok(())
}

fn box_values(movie: &[u8], tag: &[u8; 4], offset: usize) -> Vec<u32> {
    movie
        .windows(4)
        .enumerate()
        .filter_map(|(i, item)| {
            let p = i + 4 + offset;
            (item == tag).then(|| u32::from_be_bytes(movie[p..p + 4].try_into().unwrap()))
        })
        .collect()
}

#[tokio::test]
async fn dash_vod_and_hls_selected_renditions_include_the_default_audio_track() -> Result<()> {
    for (path, manifest) in [("film.mpd", DASH), ("split.m3u8", SPLIT)] {
        let dir = tempfile::tempdir()?;
        let server = Server::new().await?;
        let part = dir.path().join("paired.part");
        fs::write(&part, [])?;
        let url = Url::parse(&format!("{}/{path}", server.base))?;
        let selected = manifest::select(&url, manifest.as_bytes(), 1);
        let (_tx, info, task) = server.start(
            selected.strip_prefix(&format!("{}/", server.base)).unwrap(),
            &part,
        )?;
        assert!(task.await??);
        let movie = fs::read(&part)?;
        assert_eq!(box_values(&movie, b"tkhd", 12), [1, 2]);
        assert_eq!(box_values(&movie, b"mfhd", 4), [1, 2, 3, 4]);
        assert_eq!(box_values(&movie, b"tfhd", 4), [1, 2, 1, 2]);
        assert_eq!(server.count("/high.mp4"), 0);
        assert_eq!(server.count("/low.mp4"), 1);
        assert_eq!(server.count("/low-1.m4s"), 1);
        assert_eq!(server.count("/audio-2.m4s"), 1);
        assert_eq!(info.done.load(Relaxed), movie.len() as u64);
        assert_eq!(info.total.load(Relaxed), movie.len() as u64);
        assert_eq!(info.connections.load(Relaxed), 0);
        assert!(
            info.disposition
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|s| s.ends_with(".mp4"))
        );
        assert_eq!(progress(&part), movie.len() as u64);
        let stale = manifest::select(&url, b"previous manifest", 1);
        let (_tx, _, task) = server.start(
            stale.strip_prefix(&format!("{}/", server.base)).unwrap(),
            &part,
        )?;
        assert!(task.await?.is_err());
        assert_eq!(fs::read(&part)?, movie);
        assert_eq!(server.count("/low.mp4"), 1);
    }
    Ok(())
}

#[tokio::test]
async fn dash_vod_failed_audio_recovers_without_replaying_video() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("audio.part");
    fs::write(&part, [])?;
    server.log.bad_audio.store(true, Relaxed);
    let (_tx, info, task) = server.start("film.mpd", &part)?;
    assert!(task.await?.is_err());
    let partial = fs::read(&part)?;
    assert_eq!(box_values(&partial, b"tfhd", 4), [1, 2, 1]);
    assert_eq!(info.done.load(Relaxed), partial.len() as u64);
    assert_eq!(progress(&part), partial.len() as u64);
    server.log.bad_audio.store(false, Relaxed);
    let (_tx, info, task) = server.start("film.mpd", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/high-2.m4s"), 1);
    assert_eq!(server.count("/audio-1.m4s"), 1);
    assert_eq!(server.count("/audio-2.m4s"), 2);
    let movie = fs::read(&part)?;
    assert_eq!(box_values(&movie, b"tfhd", 4), [1, 2, 1, 2]);
    assert_eq!(info.done.load(Relaxed), movie.len() as u64);
    Ok(())
}

#[tokio::test]
async fn single_track_dash_checks_sample_continuity_and_preserves_original_bytes() -> Result<()> {
    let server = Server::new().await?;
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("single.part");
    fs::write(&part, [])?;
    let (_tx, _, task) = server.start("gap.mpd", &part)?;
    assert!(task.await?.is_err());
    let expected = [
        mux::fixtures::init(false),
        mux::fixtures::fragment(false, 0),
        mux::fixtures::fragment(false, 1),
    ];
    assert_eq!(fs::read(&part)?, expected[..2].concat());
    let (_tx, info, task) = server.start("single.mpd", &part)?;
    assert!(task.await??);
    let bytes = expected.concat();
    assert_eq!(fs::read(&part)?, bytes);
    assert_eq!(info.done.load(Relaxed), bytes.len() as u64);
    assert_eq!(progress(&part), bytes.len() as u64);
    Ok(())
}

#[tokio::test]
async fn media_redirect_policy_rejects_private_cross_origin_before_contact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let other = Server::new().await?;
    let part = dir.path().join("redirect.part");
    fs::write(&part, b"old")?;
    for (name, target) in [("hop.mpd", "film.mpd"), ("hop.m3u8", "split.m3u8")] {
        *server.log.redirect.lock().unwrap() = format!("{}/{target}", other.base);
        let (_tx, _, task) = server.start(name, &part)?;
        assert!(task.await?.is_err());
        assert!(other.log.hits.lock().unwrap().is_empty());
        assert_eq!(fs::read(&part)?, b"old");
    }
    *server.log.redirect.lock().unwrap() = "/film.mpd".into();
    let (_tx, _, task) = server.start("hop.mpd", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/film.mpd"), 1);
    Ok(())
}

#[tokio::test]
async fn paired_hls_pause_restores_both_track_clocks_and_checks_map_integrity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("pause.part");
    let map = transfer::checkpoint(&part);
    fs::write(&part, [])?;
    server.log.stall.store(true, Relaxed);
    let (tx, info, task) = server.start("split.m3u8", &part)?;
    timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(data) = fs::read(&map)
                && let Ok(saved) = serde_json::from_slice::<serde_json::Value>(&data)
                && saved["next"] == 4
            {
                assert_eq!(saved["ends"], serde_json::json!([3840, 1024]));
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(1), task).await???);
    assert_eq!(info.done.load(Relaxed), progress(&part));
    assert_eq!(info.connections.load(Relaxed), 0);
    server.log.stall.store(false, Relaxed);
    let (_tx, _, task) = server.start("split.m3u8", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/high-2.m4s"), 1);
    let movie = fs::read(&part)?;
    assert_eq!(box_values(&movie, b"tfhd", 4), [1, 2, 1, 2]);
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&map)?)?;
    saved["ends"][1] = 1.into();
    fs::write(&map, serde_json::to_vec(&saved)?)?;
    let (_tx, _, task) = server.start("split.m3u8", &part)?;
    assert!(task.await??);
    assert_eq!(server.count("/high-2.m4s"), 2);
    assert_eq!(fs::read(&part)?, movie);
    Ok(())
}

#[test]
fn media_queue_keeps_selection_across_restart_and_publishes_only_complete_tracks() -> Result<()> {
    use crate::engine::http::{
        Scheduler, Session,
        inspect::{self, Preview, Support},
    };
    use crate::model::{Settings, Status, Submission};
    use std::{sync::mpsc, time::Instant};
    let root = tempfile::tempdir()?;
    let (events, _replies) = mpsc::channel();
    let mut settings = Settings::default();
    settings.extra.network.proxy = "direct".into();
    let mut scheduler = Scheduler::open(root.path(), settings.clone(), events)?;
    let server = scheduler.runtime.block_on(Server::new())?;
    // Use the same public-link entry point as the desktop. All traffic for the
    // reserved .invalid domain is handled by our loopback HTTP proxy.
    settings.extra.network.proxy = server.base.clone();
    scheduler.apply_settings(&settings)?;
    let preview = |source: &str| -> Result<Preview> {
        let (_cancel, result) =
            inspect::start(inspect::input(source)?, settings.extra.network.clone())?;
        result.blocking_recv()?
    };
    for path in ["film.mpd", "split.m3u8"] {
        let original = format!("http://media.invalid/{path}");
        let previous = server.count("/low.mp4");
        let Preview::Master(options) = preview(&original)? else {
            panic!()
        };
        let selected = options
            .into_iter()
            .find(|s| s.resolution == Some((640, 360)) && s.language.as_deref() == Some("en"))
            .context("missing 360p English option")?;
        let source = selected.source;
        assert_eq!(crate::model::variant_origin(&source), original);
        let Preview::File(details) = preview(&source)? else {
            panic!()
        };
        assert!(matches!(details.support, Support::Segments(4)));
        assert_eq!(server.count("/low.mp4"), previous);
        scheduler.queue.admit(Submission {
            source: source.clone(),
            directory: root.path().join("outputs"),
            filename: None,
            paused: false,
            files: None,
        })?;
        scheduler.queue.save(&scheduler.path)?;
        scheduler.queue = Session::load(&scheduler.path)?;
        let index = scheduler.queue.entries.len() - 1;
        assert_eq!(scheduler.queue.entries[index].task.source, source);
        server.log.bad_audio.store(true, Relaxed);
        for retry in [false, true] {
            if retry {
                server.log.bad_audio.store(false, Relaxed);
                scheduler.queue.resume(index)?;
            }
            scheduler.fill_slots();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !scheduler.active.is_empty() {
                scheduler.poll();
                assert!(Instant::now() < deadline, "media job stalled");
                std::thread::sleep(Duration::from_millis(5));
            }
            let entry = &scheduler.queue.entries[index];
            let task = &entry.task;
            if !retry {
                assert_eq!(task.status, Status::Error);
                assert!(!task.path.exists());
                assert!(progress(&entry.part()) > 0, "{}", task.error);
                continue;
            }
            assert_eq!(task.status, Status::Complete, "{}", task.error);
            assert_eq!(
                task.name,
                format!("{}.mp4", path.split('.').next().unwrap())
            );
            let movie = fs::read(&task.path)?;
            assert_eq!(box_values(&movie, b"tfhd", 4), [1, 2, 1, 2]);
            assert_eq!(
                (task.total, task.done),
                (movie.len() as u64, movie.len() as u64)
            );
            assert!(!entry.part().exists());
            assert!(!transfer::checkpoint(&entry.part()).exists());
        }
    }
    assert_eq!(server.count("/high.mp4"), 0);
    assert_eq!(server.count("/low-2.m4s"), 2);
    Ok(())
}

#[tokio::test]
async fn incompatible_external_hls_tracks_cannot_publish_silent_video() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::new().await?;
    let part = dir.path().join("old.part");
    fs::write(&part, b"previous prefix")?;
    for name in ["split-ts.m3u8", "split-bad-audio.m3u8"] {
        let (_tx, _, task) = server.start(name, &part)?;
        assert!(task.await?.is_err());
        assert_eq!(fs::read(&part)?, b"previous prefix");
        assert_eq!(server.count("/high.mp4"), 0);
        assert_eq!(server.count("/first.ts"), 0);
    }
    Ok(())
}

#[test]
fn track_order_prefers_presentation_times_then_relative_segment_counts() -> Result<()> {
    let url = Url::parse("https://media.invalid/")?;
    let clip = |times: &[u64]| {
        Arc::new(Clip {
            items: vec![
                Resource {
                    url: url.clone(),
                    span: None
                };
                times.len() + 1
            ],
            mp4: true,
            starts_us: times.to_vec(),
        })
    };
    let mut plan = plan::Plan {
        clip: clip(&[0, 4000]),
        audio: Some(clip(&[0, 1000, 2000])),
        identity: [0; 32],
        host: String::new(),
        dash_video: Some(true),
    };
    let order = |plan: &plan::Plan| {
        tracks::frames(plan)
            .iter()
            .map(|item| if item.video { 'v' } else { 'a' })
            .collect::<String>()
    };
    assert_eq!(order(&plan), "vaaav");
    Arc::make_mut(&mut plan.clip).starts_us.clear();
    assert_eq!(order(&plan), "vaava");
    Ok(())
}
