use super::super::limiter::Limiter;
use super::*;
use std::sync::Arc;
use tokio::net::TcpListener;

#[test]
fn small_transfers_keep_one_wave_and_single_connection_jobs_never_split() {
    for (total, limit, count) in [
        (MIB - 1, 16, 1),
        (5 * MIB + 73, 4, 4),
        (12 * MIB, 4, 4),
        (20 * MIB + 233, 4, 4),
        (256 * MIB, 1, 1),
    ] {
        let mut layout = Layout::new(total, limit, [0; 32]);
        let mut hashes = vec![Sha256::new(); layout.segments.len()];
        let mut plan = Plan::new(total, limit, true);
        let now = Instant::now();
        for i in 0..count {
            let (_, lease) = plan
                .claim(&mut layout, &mut hashes, now)
                .expect("initial request");
            assert_eq!(lease.from, i * (total / count));
        }
        assert_eq!(layout.segments.len() as u64, count);
        assert!(plan.claim(&mut layout, &mut hashes, now).is_none());
    }
}

#[test]
fn equal_speed_lanes_divide_each_wave_without_extra_tail_round_trips() {
    // The last byte of every in-flight response arrives together. Drive
    // claim() after each completion, just as the real pump does.
    for (total, expected_waves) in [(32 * MIB + 3, 1), (128 * MIB, 2)] {
        let mut layout = Layout::new(total, 8, [0; 32]);
        let mut hashes = vec![Sha256::new()];
        let mut plan = Plan::new(total, 8, true);
        let mut now = Instant::now();
        let mut requests = 0;
        for _ in 0..8 {
            plan.claim(&mut layout, &mut hashes, now).unwrap();
            requests += 1;
        }
        for _ in 0..expected_waves {
            now += Duration::from_secs(1);
            for slot in 0..8 {
                let lease = plan.lease(slot);
                let segment = &mut layout.segments[lease.segment];
                let size = segment.end - segment.next;
                assert!(size.abs_diff(total / (8 * expected_waves)) <= 1);
                segment.next = segment.end;
            }
            for slot in 0..8 {
                let next = layout.segments[plan.lease(slot).segment].next;
                plan.finish(slot, next, now);
                while plan.claim(&mut layout, &mut hashes, now).is_some() {
                    requests += 1;
                }
            }
        }
        assert_eq!(requests, 8 * expected_waves);
        assert_eq!(layout.done(), total);
        assert!(layout.valid(total));
    }
}

#[test]
fn very_slow_lane_keeps_its_prefix_and_yields_more_than_half_the_tail() {
    let total = 32 * MIB;
    let mut layout = Layout::new(total, 8, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let mut plan = Plan::new(total, 8, true);
    let now = Instant::now();
    for _ in 0..8 {
        plan.claim(&mut layout, &mut hashes, now).unwrap();
    }
    // All but the first lane have transferred their 4 MiB. The slow one
    // managed just 1 MiB and still owns the original wire response.
    for segment in &mut layout.segments {
        segment.next = segment.end;
    }
    layout.segments[0].next = MIB;
    let when = now + Duration::from_secs(1);
    plan.finish(1, layout.segments[1].next, when);
    let (_, handoff) = plan.claim(&mut layout, &mut hashes, when).unwrap();
    let donor = &layout.segments[0];
    assert_eq!(donor.next, MIB);
    assert_eq!(donor.end, handoff.from);
    assert_eq!(handoff.wire_end, plan.lease(0).wire_end);
    assert!(handoff.wire_end - handoff.from > donor.end - donor.next);
    assert!(layout.valid(total));
}

#[test]
fn faster_slot_claims_more_pending_bytes_than_a_slow_peer() {
    let total = 512 * MIB;
    let mut plan = Plan::new(total, 2, true);
    let mut layout = Layout::new(total, 2, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let now = Instant::now();
    for _ in 0..2 {
        plan.claim(&mut layout, &mut hashes, now)
            .expect("initial lease");
    }
    let mut sizes = Vec::new();
    for (slot, seconds) in [(0, 1), (1, 16)] {
        let when = now + Duration::from_secs(seconds);
        let segment = &mut layout.segments[plan.lease(slot).segment];
        segment.next = segment.end;
        plan.finish(slot, segment.next, when);
        let (_, lease) = plan
            .claim(&mut layout, &mut hashes, when)
            .expect("another lease");
        sizes.push(lease.wire_end - lease.from);
    }
    assert!(sizes[0] > sizes[1]);
}

#[test]
fn adaptive_layout_stays_contiguous_bounded_and_loadable_even_for_large_files() -> Result<()> {
    for total in [24 * MIB + 1, 513 * MIB + 7, 1_u64 << 40, i64::MAX as u64] {
        let mut plan = Plan::new(total, u32::MAX, true);
        let mut layout = Layout::new(total, 16, [255; 32]);
        let mut hashes = vec![Sha256::new()];
        let mut now = Instant::now();
        let mut active = std::collections::VecDeque::new();
        loop {
            while let Some((slot, _)) = plan.claim(&mut layout, &mut hashes, now) {
                active.push_back(slot);
                assert!(active.len() <= MAX_LANES as usize);
            }
            let Some(slot) = active.pop_front() else {
                break;
            };
            let segment = &mut layout.segments[plan.lease(slot).segment];
            segment.next = segment.end;
            segment.digest = [255; 32];
            now += Duration::from_secs(10);
            plan.finish(slot, segment.next, now);
        }
        assert!(layout.valid(total));
        assert_eq!(layout.done(), total);
        assert_eq!(layout.segments.len(), hashes.len());
        assert!(layout.segments.len() <= schedule::MAX_SEGMENTS);
        assert!(layout.segments.iter().all(|s| s.end - s.start >= MIB));
        assert!(serde_json::to_vec(&layout)?.len() <= 32 * 1024);
    }
    Ok(())
}

#[tokio::test]
async fn rebind_requires_same_effective_url_strong_tag_and_intact_local_bytes() -> Result<()> {
    const REDIRECT: &str =
        "HTTP/1.1 302 Found\r\nLocation: /resource?part=1\r\nContent-Length: 0\r\n\r\n";
    const PROBE: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/3\r\nETag: \"v1\"\r\nContent-Length: 1\r\n\r\na";
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, _ctl, _tx) = fixture(&listener)?;
    let old = &job.source;
    let new = format!("{old}?token=fresh");
    let entity = Entity {
        url: Url::parse(old)?.join("/resource?part=1")?,
        total: 3,
        tag: HeaderValue::from_static("\"v1\""),
    };
    let mut layout = Layout::new(3, 1, entity.fingerprint(old));
    layout.segments[0].next = 2;
    layout.segments[0].digest = Sha256::digest(b"ab").into();
    let part = &job.part;
    std::fs::write(part, b"ab")?;
    layout.persist(checkpoint(part)).await?;
    let prior = std::fs::read(checkpoint(part))?;
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    let server = tokio::spawn(reply(listener, &[PROBE, REDIRECT, PROBE, REDIRECT, PROBE]));
    // The first URL presents the same ETag but did not resolve to the original
    // resource. A second probe resolves correctly but the local file was edited.
    let conflict = rebind_checkpoint(&client, old, &new, "sample.bin", part)
        .await
        .expect_err("unrelated resource");
    assert!(conflict.is::<SourceConflict>());
    std::fs::write(part, b"xx")?;
    let conflict = rebind_checkpoint(&client, old, &new, "sample.bin", part)
        .await
        .expect_err("modified staging file");
    assert!(conflict.is::<SourceConflict>());
    assert_eq!(std::fs::read(checkpoint(part))?, prior);
    std::fs::write(part, b"ab")?;
    assert!(rebind_checkpoint(&client, old, &new, "sample.bin", part).await?);
    assert_eq!(
        Layout::load(part).expect("rebound").identity,
        entity.fingerprint(&new)
    );
    assert_eq!(saved_segments(part), vec![(0, 2, 3)]);
    server.await??;
    Ok(())
}

#[test]
fn redirects_reject_tls_downgrades_and_credentials() -> Result<()> {
    let secure = Url::parse("https://example.org/download")?;
    for next in [
        "https://user:pass@cdn.test/file",
        "https://user@cdn.test/file",
        "http://example.org/download",
        "ftp://cdn.test/file",
    ] {
        assert!(!allowed_redirect(Some(&secure), &Url::parse(next)?));
    }
    assert!(allowed_redirect(
        Some(&secure),
        &Url::parse("https://cdn.test/file?sig=abc")?
    ));
    Ok(())
}

#[test]
fn range_must_match_request_and_content_length() {
    let mut headers = HeaderMap::new();
    for invalid in [
        "bytes 3-6/6",
        "bytes 2-5/6",
        "bytes 3-5/*",
        "items 3-5/6",
        "bytes +3-5/6",
        "bytes 3-5/18446744073709551616",
    ] {
        headers.insert(CONTENT_RANGE, invalid.parse().expect("test range"));
        assert!(range(&headers, 3, 6).is_err(), "{invalid}");
    }
    headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 3-5/6"));
    assert_eq!(range(&headers, 3, 6).expect("valid range"), 6);
    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("2"));
    assert!(range(&headers, 3, 6).is_err());
    headers.remove(CONTENT_LENGTH);
    headers.append(CONTENT_RANGE, HeaderValue::from_static("bytes 3-5/6"));
    assert!(range(&headers, 3, 6).is_err());
}

#[test]
fn weak_or_ambiguous_validators_are_never_sent_as_if_range() {
    let mut headers = HeaderMap::new();
    headers.insert(
        LAST_MODIFIED,
        HeaderValue::from_static("Wed, 09 Nov 2022 10:00:00 GMT"),
    );
    headers.insert(
        DATE,
        HeaderValue::from_static("Wed, 09 Nov 2022 10:00:59 GMT"),
    );
    assert_eq!(validator(&headers), None);
    headers.insert(
        DATE,
        HeaderValue::from_static("Wed, 09 Nov 2022 10:01:00 GMT"),
    );
    assert_eq!(validator(&headers).as_ref(), headers.get(LAST_MODIFIED));
    for invalid in ["W/\"old\"", "abc", "\"one\", \"two\""] {
        headers.insert(ETAG, invalid.parse().expect("test tag"));
        assert_eq!(validator(&headers), None);
    }
    headers.insert(ETAG, HeaderValue::from_static("\"new\""));
    assert_eq!(validator(&headers).as_ref(), headers.get(ETAG));
    headers.append(ETAG, HeaderValue::from_static("\"another\""));
    assert_eq!(validator(&headers), None);
}

#[test]
fn malformed_checkpoint_cannot_claim_holes_or_bytes_past_eof() {
    let mut layout = Layout::new(2 * MIB + 5, 2, [0; 32]);
    layout.segments[0].next = 17;
    assert!(layout.valid(17));
    assert!(!layout.valid(16));
    layout.segments[1].start += 1;
    assert!(!layout.valid(MIB * 2));
    layout.segments[1].start -= 2;
    assert!(!layout.valid(MIB * 2));
}

fn fixture(
    listener: &TcpListener,
) -> Result<(tempfile::TempDir, Job, Control, watch::Sender<bool>)> {
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("candidate.part");
    std::fs::write(&part, b"")?;
    let (tx, cancel) = watch::channel(false);
    let job = Job {
        source: format!("http://{}/sample", listener.local_addr()?),
        part,
        connections: 1,
        network: Default::default(),
    };
    let ctl = Control {
        progress: Arc::default(),
        cancel,
        limiter: Arc::new(Limiter::new(0)),
    };
    Ok((dir, job, ctl, tx))
}

#[tokio::test]
async fn pause_interrupts_a_server_that_never_sends_headers() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, ctl, tx) = fixture(&listener)?;
    let result = tokio::spawn(download(client_builder().no_proxy().build()?, job, ctl));
    let (_socket, _) = timeout(Duration::from_secs(5), listener.accept()).await??;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(2), result).await???);
    Ok(())
}

#[tokio::test]
async fn disk_space_check_preserves_the_http_partial_and_checkpoint() -> Result<()> {
    use crate::engine::disk::TEST_FREE;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, ctl, _tx) = fixture(&listener)?;
    let entity = Entity {
        url: Url::parse(&job.source)?,
        total: 5,
        tag: HeaderValue::from_static("\"version\""),
    };
    let mut layout = Layout::new(5, 1, entity.fingerprint(&job.source));
    layout.segments[0].next = 2;
    layout.segments[0].digest = Sha256::digest(b"ab").into();
    std::fs::write(&job.part, b"ab")?;
    let map = checkpoint(&job.part);
    layout.persist(map.clone()).await?;
    let original = std::fs::read(&map)?;
    for mode in [Some(&entity), None] {
        let result = TEST_FREE
            .scope(Some(2), Sink::open(&job, &ctl, mode, Some(5)))
            .await;
        let Err(error) = result else {
            anyhow::bail!("opened a sink without enough space")
        };
        assert!(error.to_string().contains("3 B"), "{error}");
        assert_eq!(std::fs::read(&job.part)?, b"ab");
        assert_eq!(std::fs::read(&map)?, original);
        assert_eq!(ctl.progress.total.load(Relaxed), 5);
    }
    let sink = TEST_FREE
        .scope(Some(3), Sink::open(&job, &ctl, Some(&entity), Some(5)))
        .await?;
    assert_eq!(sink.layout.done(), 2);
    Ok(())
}

#[tokio::test]
async fn disk_space_for_http_ranges_uses_the_resource_size_not_the_probe_size() -> Result<()> {
    // A one-byte probe advertises a large ISO. The server never serves a payload.
    const PROBE: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/6557558784\r\nETag: \"v1\"\r\nContent-Length: 1\r\nConnection: close\r\n\r\na";
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
    job.network.retries = 0;
    let part = job.part.clone();
    let progress = ctl.progress.clone();
    let server = tokio::spawn(reply(listener, &[PROBE]));
    let client = client_builder().no_proxy().build()?;
    let error = crate::engine::disk::TEST_FREE
        .scope(Some(3_006_477_108), download(client, job, ctl))
        .await
        .unwrap_err();
    server.await??;
    assert!(error.to_string().contains("6.1 GB"), "{error}");
    assert_eq!(progress.total.load(Relaxed), 6_557_558_784);
    assert_eq!(std::fs::metadata(&part)?.len(), 0);
    assert!(!checkpoint(&part).exists());
    Ok(())
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> std::io::Result<String> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        request.push(socket.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&request).to_lowercase())
}

async fn requested_bounds(socket: &mut tokio::net::TcpStream) -> Result<(usize, usize)> {
    let request = read_request(socket).await?;
    let bounds = request
        .lines()
        .find_map(|line| line.strip_prefix("range: bytes="))
        .context("missing range")?;
    let (from, last) = bounds.split_once('-').context("range")?;
    if bounds != "0-0" {
        assert!(request.contains("if-range: \"stable\""));
    }
    Ok((from.parse()?, last.parse::<usize>()? + 1))
}

async fn send_headers(
    socket: &mut tokio::net::TcpStream,
    from: usize,
    end: usize,
    total: usize,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{total}\r\nETag: \"stable\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        end - 1,
        end - from
    );
    socket.write_all(header.as_bytes()).await
}

/// Hold the first lane at a non-aligned offset until another slot requests
/// part of its range. No sleeps or assumptions about relative socket speeds.
async fn slow_lane(pause: bool) -> Result<()> {
    let total = 24 * MIB as usize + 137;
    let expected = Bytes::from(
        (0..total)
            .map(|i| (i ^ i >> 8 ^ i >> 19) as u8)
            .collect::<Vec<_>>(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, tx) = fixture(&listener)?;
    job.connections = 2;
    let progress = ctl.progress.clone();
    let part = job.part.clone();
    let source = job.source.clone();
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    let mut task = tokio::spawn(download(client.clone(), job, ctl));
    let mut held = None;
    let mut handed_off = false;
    let mut writes = tokio::task::JoinSet::new();
    loop {
        let (mut socket, _) = tokio::select! {
            result = &mut task => { assert_eq!(result??, !pause); break; }
            accepted = listener.accept() => accepted?,
        };
        let (from, end) = requested_bounds(&mut socket).await?;
        send_headers(&mut socket, from, end, total).await?;
        if from == 0 && end > 1 {
            socket.write_all(&expected[..733]).await?;
            held = Some((socket, end));
            continue;
        }
        if held
            .as_ref()
            .is_some_and(|(_, donor_end)| from > 0 && from < *donor_end)
        {
            handed_off = true;
            if pause {
                tx.send(true)?;
                assert!(!task.await??);
                break;
            }
            let (mut donor, donor_end) = held.take().expect("waiting donor");
            // The obsolete suffix must never overwrite its new owner, even
            // when a transport frame crosses the new segment boundary.
            let mut remainder = expected[733..donor_end].to_vec();
            remainder[from - 733..].fill(0xff);
            writes.spawn(async move {
                let _ = donor.write_all(&remainder).await;
            });
        }
        let bytes = expected.slice(from..end);
        writes.spawn(async move {
            let _ = socket.write_all(&bytes).await;
        });
    }
    assert!(
        handed_off,
        "fast slot did not take ownership of the pending tail"
    );
    let positions = saved_segments(&part);
    assert!(positions.len() > 2);
    assert_eq!(*progress.segments.lock().expect("segments"), positions);
    assert_eq!(
        positions.iter().map(|(a, b, _)| b - a).sum::<u64>(),
        progress.done.load(Relaxed)
    );
    if pause {
        let pending: Vec<_> = positions
            .iter()
            .filter(|(_, next, end)| next < end)
            .map(|(_, next, end)| (*next as usize, *end as usize))
            .collect();
        assert_eq!(pending.len(), 2);
        drop(held);
        let (_tx, cancel) = watch::channel(false);
        let ctl = Control {
            cancel,
            progress: Arc::default(),
            limiter: Arc::new(Limiter::new(0)),
        };
        let job = Job {
            source,
            part: part.clone(),
            connections: 1,
            network: Default::default(),
        };
        let task = tokio::spawn(download(client, job, ctl));
        for (from, end) in std::iter::once((0, 1)).chain(pending) {
            let (mut socket, _) = listener.accept().await?;
            assert_eq!(requested_bounds(&mut socket).await?, (from, end));
            send_headers(&mut socket, from, end, total).await?;
            socket.write_all(&expected[from..end]).await?;
        }
        assert!(task.await??);
    }
    assert_eq!(super::progress(&part), total as u64);
    assert!(std::fs::read(&part)? == expected);
    Ok(())
}

#[tokio::test]
async fn free_slot_takes_over_slow_tail_without_overlapping_writes() -> Result<()> {
    timeout(Duration::from_secs(20), slow_lane(false)).await?
}

#[tokio::test]
async fn adaptive_checkpoint_resumes_only_pending_ranges_with_one_slot() -> Result<()> {
    timeout(Duration::from_secs(20), slow_lane(true)).await?
}

async fn reply(listener: TcpListener, replies: &[&str]) -> std::io::Result<()> {
    for response in replies {
        let (mut socket, _) = listener.accept().await?;
        read_request(&mut socket).await?;
        socket.write_all(response.as_bytes()).await?;
        socket.shutdown().await?;
    }
    Ok(())
}

const EXPIRED_PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: TeXt/HtMl; charset=utf-8\r\nContent-Length: 17\r\nConnection: close\r\n\r\n<html>gone</html>";
const STABLE_PROBE: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/8\r\nETag: \"stable\"\r\nContent-Length: 1\r\nConnection: close\r\n\r\na";

#[tokio::test]
async fn binary_link_rejects_a_successful_html_page_without_exposing_the_url() -> Result<()> {
    const REDIRECT: &str = "HTTP/1.1 302 Found\r\nLocation: /login?key=secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const PAGE_PROBE: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/8\r\nContent-Type: application/xhtml+xml\r\nETag: \"stable\"\r\nContent-Length: 1\r\nConnection: close\r\n\r\n<";
    for (path, replies) in [
        (".iso?sig=secret", &[EXPIRED_PAGE][..]),
        ("%2EZIP?sig=secret", &[REDIRECT, EXPIRED_PAGE][..]),
        ("?filename=archive.7z&sig=secret", &[EXPIRED_PAGE][..]),
        (".torrent", &[PAGE_PROBE][..]),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (_dir, mut job, mut ctl, _tx) = fixture(&listener)?;
        job.source.push_str(path);
        let client = client_builder().no_proxy().build()?;
        let server = tokio::spawn(reply(listener, replies));
        let error = timeout(Duration::from_secs(4), attempt(&client, &job, &mut ctl))
            .await?
            .expect_err("unexpected page accepted as file");
        server.await??;
        let reason = format!("{error:#}");
        assert!(
            reason.contains("网页") && !reason.contains("secret") && !reason.contains("127.0.0.1"),
            "{reason}"
        );
        assert_eq!(std::fs::metadata(&job.part)?.len(), 0);
        assert!(!checkpoint(&job.part).exists());
    }
    Ok(())
}

#[tokio::test]
async fn expired_binary_response_keeps_verified_prefix_and_map_across_fallbacks() -> Result<()> {
    const UNVALIDATED: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/8\r\nContent-Length: 1\r\nConnection: close\r\n\r\na";
    const RANGE_DENIED: &str =
        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const PAGE_CHUNK: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-7/8\r\nContent-Type: text/html\r\nContent-Length: 6\r\nETag: \"stable\"\r\nConnection: close\r\n\r\n<html>";
    for replies in [
        &[EXPIRED_PAGE][..],
        &[UNVALIDATED, EXPIRED_PAGE][..],
        &[STABLE_PROBE, EXPIRED_PAGE][..],
        &[STABLE_PROBE, PAGE_CHUNK][..],
        &[STABLE_PROBE, RANGE_DENIED, EXPIRED_PAGE][..],
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
        job.source.push_str(".iso?sig=secret");
        job.network.retries = 0;
        let entity = Entity {
            url: Url::parse(&job.source)?,
            total: 8,
            tag: HeaderValue::from_static("\"stable\""),
        };
        let mut layout = Layout::new(8, 1, entity.fingerprint(&job.source));
        layout.segments[0].next = 2;
        layout.segments[0].digest = Sha256::digest(b"ab").into();
        let part = job.part.clone();
        std::fs::write(&part, b"ab")?;
        let map = checkpoint(&part);
        layout.persist(map.clone()).await?;
        let previous = std::fs::read(&map)?;
        let counters = ctl.progress.clone();
        counters.done.store(2, Relaxed);
        counters.total.store(8, Relaxed);
        let server = tokio::spawn(reply(listener, replies));
        let client = client_builder().no_proxy().build()?;
        let err = timeout(Duration::from_secs(5), download(client, job, ctl))
            .await?
            .expect_err("web page replaced a partial ISO");
        server.await??;
        assert!(err.to_string().contains("网页"), "{err:#}");
        assert_eq!(std::fs::read(&part)?, b"ab");
        assert_eq!(std::fs::read(&map)?, previous);
        assert_eq!(counters.done.load(Relaxed), 2);
        assert_eq!(counters.total.load(Relaxed), 8);
    }
    Ok(())
}

#[tokio::test]
async fn replacement_rejects_html_for_a_binary_even_with_a_ticket_url() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, _ctl, _tx) = fixture(&listener)?;
    let old = format!("{}.iso", job.source);
    let new = format!("{}?token=secret", job.source);
    let client = client_builder().no_proxy().build()?;
    let server = tokio::spawn(reply(listener, &[EXPIRED_PAGE, EXPIRED_PAGE]));
    for (source, filename) in [
        (old.as_str(), "download"),
        (job.source.as_str(), "custom.iso"),
    ] {
        let err = rebind_checkpoint(&client, source, &new, filename, &job.part)
            .await
            .expect_err("must abort the URL change instead of clearing its checkpoint");
        assert!(err.to_string().contains("网页") && !format!("{err:#}").contains("secret"));
    }
    server.await??;
    Ok(())
}

#[tokio::test]
async fn explicit_filename_guards_opaque_download_without_blocking_preview() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, mut ctl, _tx) = fixture(&listener)?;
    Arc::get_mut(&mut ctl.progress).unwrap().expected_binary = binary_name("我的备份.ZiP");
    let server = tokio::spawn(reply(listener, &[EXPIRED_PAGE, EXPIRED_PAGE]));
    let client = client_builder().no_proxy().build()?;
    let preview = range_probe(&client, Url::parse(&job.source)?).await?;
    assert_eq!(preview.status(), StatusCode::OK);
    drop(preview);
    let err = attempt(&client, &job, &mut ctl)
        .await
        .expect_err("target filename must survive an opaque URL");
    assert!(err.to_string().contains("网页"));
    server.await??;
    assert_eq!(std::fs::metadata(&job.part)?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn intended_html_and_binary_with_generic_or_missing_type_still_download() -> Result<()> {
    const RAW: &str = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc";
    const GENERIC: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc";
    for (path, response, expected) in [
        (".html", EXPIRED_PAGE, "<html>gone</html>"),
        (".html?from=file.zip", EXPIRED_PAGE, "<html>gone</html>"),
        (".iso", RAW, "abc"),
        (".zip", GENERIC, "abc"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
        job.source.push_str(path);
        let part = job.part.clone();
        let server = tokio::spawn(async move { reply(listener, &[response]).await });
        let client = client_builder().no_proxy().build()?;
        assert!(timeout(Duration::from_secs(4), download(client, job, ctl)).await??);
        server.await??;
        assert_eq!(std::fs::read(&part)?, expected.as_bytes());
    }
    Ok(())
}

#[tokio::test]
async fn signed_redirect_is_resolved_once_without_leaking_the_source_query() -> Result<()> {
    let origin = TcpListener::bind("127.0.0.1:0").await?;
    let cdn = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&origin)?;
    job.source.push_str("?private=origin");
    let part = job.part.clone();
    let server = tokio::spawn(async move {
        let mut signatures = 0;
        let mut requests = vec![];
        while requests.len() < 2 {
            tokio::select! {
                accepted = origin.accept() => {
                    let (mut socket, _) = accepted?;
                    read_request(&mut socket).await?;
                    signatures += 1;
                    let target = format!("http://{}/file?sig={signatures}", cdn.local_addr()?);
                    let redirect = format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\n\r\n");
                    socket.write_all(redirect.as_bytes()).await?;
                }
                accepted = cdn.accept() => {
                    let (mut socket, _) = accepted?;
                    requests.push(read_request(&mut socket).await?);
                    let body = if requests.len() == 1 { "a" } else { "abc" };
                    let reply = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/3\r\nETag: \"cdn\"\r\nContent-Length: {}\r\n\r\n{body}", body.len()-1, body.len());
                    socket.write_all(reply.as_bytes()).await?;
                }
            }
        }
        Ok::<_, std::io::Error>((signatures, requests))
    });
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    let result = timeout(Duration::from_secs(5), download(client, job, ctl)).await?;
    let (signatures, requests) = timeout(Duration::from_secs(2), server).await???;
    assert_eq!(signatures, 1);
    for request in &requests {
        assert!(request.starts_with("get /file?sig=1 "));
        assert!(!request.contains("origin") && !request.contains("referer:"));
        assert!(!request.contains("authorization:") && !request.contains("cookie:"));
    }
    assert!(requests[0].contains("range: bytes=0-0"));
    assert!(requests[1].contains("range: bytes=0-2"));
    assert!(requests[1].contains("if-range: \"cdn\""));
    assert!(result?);
    assert_eq!(std::fs::read(part)?, b"abc");
    Ok(())
}

#[tokio::test]
async fn truncated_encoded_and_overlong_responses_do_not_complete() -> Result<()> {
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    for responses in [
        &["HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nshort"][..],
        &["HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 3\r\n\r\nabc"][..],
        &[
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/3\r\nETag: \"id\"\r\nContent-Length: 1\r\n\r\na",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/3\r\nETag: \"id\"\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n1\r\nd\r\n0\r\n\r\n",
        ][..],
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (_dir, job, mut ctl, _tx) = fixture(&listener)?;
        let server = tokio::spawn(reply(listener, responses));
        assert!(
            timeout(Duration::from_secs(5), attempt(&client, &job, &mut ctl))
                .await?
                .is_err()
        );
        server.await??;
        assert!(progress(&job.part) < 3);
    }
    Ok(())
}

#[tokio::test]
async fn transient_failure_and_ignored_if_range_cannot_splice_a_file() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, ctl, _tx) = fixture(&listener)?;
    let part = job.part.clone();
    let server = tokio::spawn(reply(
        listener,
        &[
            "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/8\r\nETag: \"old\"\r\nContent-Length: 1\r\n\r\nA",
            "HTTP/1.1 200 OK\r\nETag: \"new\"\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nnew\r\n0\r\n\r\n",
        ],
    ));
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    assert!(timeout(Duration::from_secs(5), download(client, job, ctl)).await??);
    server.await??;
    assert_eq!(std::fs::read(&part)?, b"new");
    assert!(!checkpoint(&part).exists());
    Ok(())
}

#[tokio::test]
async fn changed_range_validator_restarts_with_one_complete_response() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, ctl, _tx) = fixture(&listener)?;
    let part = job.part.clone();
    let server = tokio::spawn(reply(
        listener,
        &[
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/3\r\nETag: \"v1\"\r\nContent-Length: 1\r\n\r\no",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/3\r\nETag: \"v2\"\r\nContent-Length: 3\r\n\r\nold",
            "HTTP/1.1 200 OK\r\nETag: \"v3\"\r\nContent-Length: 3\r\n\r\nnew",
        ],
    ));
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    assert!(timeout(Duration::from_secs(5), download(client, job, ctl)).await??);
    server.await??;
    assert_eq!(std::fs::read(&part)?, b"new");
    assert!(!checkpoint(&part).exists());
    Ok(())
}

#[tokio::test]
async fn explicit_proxy_receives_the_absolute_request() -> Result<()> {
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&proxy)?;
    job.source = "http://files.invalid/archive".into();
    job.network.proxy = format!("http://{}", proxy.local_addr()?);
    job.network.retries = 0;
    let (remote, local) = network::clients(&job.network)?;
    let client = network::for_source(&job.source, &remote, &local).clone();
    let part = job.part.clone();
    let handler = tokio::spawn(async move {
        let (mut socket, _) = proxy.accept().await?;
        let request = read_request(&mut socket).await?;
        assert!(request.starts_with("get http://files.invalid/archive http/1.1"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc")
            .await
    });
    assert!(timeout(Duration::from_secs(5), download(client, job, ctl)).await??);
    handler.await??;
    assert_eq!(std::fs::read(part)?, b"abc");
    Ok(())
}

#[tokio::test]
async fn configured_retries_are_exact_and_permanent_errors_are_terminal() -> Result<()> {
    const BUSY: &str = "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n";
    const DENIED: &str = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
    const LATER: &str = "HTTP/1.1 429 Busy\r\nRetry-After: 600\r\nContent-Length: 0\r\n\r\n";
    const UNSAFE: &str = "HTTP/1.1 302 Found\r\nLocation: https://test:secret@127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n";
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    for (response, retries, expected) in [
        (BUSY, 0, 1),
        (BUSY, 1, 2),
        (DENIED, 2, 1),
        (LATER, 2, 1),
        (UNSAFE, 2, 1),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
        job.network.retries = retries;
        job.network.retry_delay_ms = 100;
        job.source.push_str("?sig=secret");
        let mut task = tokio::spawn(download(client.clone(), job, ctl));
        let mut seen = 0;
        let result = timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    completed = &mut task => break completed,
                    accepted = listener.accept() => {
                        let (mut socket, _) = accepted.expect("accept");
                        let _request = read_request(&mut socket).await.expect("GET");
                        seen += 1;
                        socket.write_all(response.as_bytes()).await.expect("reply");
                    }
                }
            }
        })
        .await??;
        let reason = result.expect_err("terminal response");
        assert!(!format!("{reason:#}").contains("secret"));
        assert_eq!(seen, expected, "{response}");
    }
    Ok(())
}

#[tokio::test]
async fn paused_during_backoff_immediately_frees_the_slot() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, tx) = fixture(&listener)?;
    job.network.retry_delay_ms = 30_000;
    let progress = ctl.progress.clone();
    let task = tokio::spawn(download(client_builder().no_proxy().build()?, job, ctl));
    timeout(Duration::from_secs(5), async {
        reply(
            listener,
            &["HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n"],
        )
        .await?;
        while progress.connections.load(Relaxed) != 0 {
            tokio::task::yield_now().await;
        }
        Ok::<_, std::io::Error>(())
    })
    .await??;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(2), task).await???);
    Ok(())
}

#[tokio::test]
async fn configured_idle_timeout_applies_to_an_unresponsive_peer() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
    job.network.idle_timeout_s = 1;
    job.network.retries = 0;
    let task = tokio::spawn(download(client_builder().no_proxy().build()?, job, ctl));
    let (_socket, _) = timeout(Duration::from_secs(5), listener.accept()).await??;
    let error = timeout(Duration::from_secs(3), task)
        .await??
        .expect_err("idle");
    assert!(error.to_string().contains("超时"), "{error}");
    Ok(())
}

#[tokio::test]
async fn local_link_redirecting_to_a_remote_file_still_uses_the_proxy() -> Result<()> {
    let origin = TcpListener::bind("127.0.0.1:0").await?;
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&origin)?;
    job.network.proxy = format!("http://{}", proxy.local_addr()?);
    job.network.retries = 0;
    let (remote, local) = network::clients(&job.network)?;
    let client = network::for_source(&job.source, &remote, &local).clone();
    let part = job.part.clone();
    let server = tokio::spawn(async move {
        let (mut direct, _) = origin.accept().await?;
        let request = read_request(&mut direct).await?;
        assert!(request.starts_with("get /sample http/1.1"));
        direct.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://files.invalid/file\r\nContent-Length: 0\r\n\r\n").await?;
        let (mut forwarded, _) = proxy.accept().await?;
        let request = read_request(&mut forwarded).await?;
        assert!(request.starts_with("get http://files.invalid/file http/1.1"));
        forwarded
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nxyz")
            .await
    });
    assert!(timeout(Duration::from_secs(5), download(client, job, ctl)).await??);
    server.await??;
    assert_eq!(std::fs::read(part)?, b"xyz");
    Ok(())
}

#[tokio::test]
async fn retry_after_a_stalled_body_resumes_the_verified_prefix() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, _tx) = fixture(&listener)?;
    job.network.retries = 1;
    job.network.retry_delay_ms = 100;
    job.network.idle_timeout_s = 1;
    let part = job.part.clone();
    let client = client_builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()?;
    let server = tokio::spawn(async move {
        // Leave the first body open after three bytes. A retry must probe the
        // resource again, then request only the five uncommitted bytes.
        let mut held = None;
        for (start, end, body) in [(0, 1, "a"), (0, 8, "abc"), (0, 1, "a"), (3, 8, "defgh")] {
            let (mut socket, _) = listener.accept().await?;
            assert_eq!(requested_bounds(&mut socket).await?, (start, end));
            send_headers(&mut socket, start, end, 8).await?;
            socket.write_all(body.as_bytes()).await?;
            if body == "abc" {
                held = Some(socket);
            }
        }
        drop(held);
        Ok::<_, anyhow::Error>(())
    });
    assert!(timeout(Duration::from_secs(6), download(client, job, ctl)).await??);
    server.await??;
    assert_eq!(std::fs::read(&part)?, b"abcdefgh");
    assert_eq!(progress(&part), 8);
    Ok(())
}
