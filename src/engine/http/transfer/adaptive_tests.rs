//! Exercise the scheduler through real loopback requests, including admission
//! at the probe stage. Every fixture owns its staging file and cancel sender.
use super::super::limiter::Limiter;
use super::*;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};

fn fixture(
    listener: &TcpListener,
    limits: &Limiter,
) -> Result<(tempfile::TempDir, Job, Control, watch::Sender<bool>)> {
    let dir = tempfile::tempdir()?;
    let part = dir.path().join("download.part");
    std::fs::write(&part, [])?;
    let (tx, cancel) = watch::channel(false);
    let mut job = Job {
        source: format!("http://{}/test.bin", listener.local_addr()?),
        part,
        connections: 2,
        network: Default::default(),
    };
    job.network.retries = 1;
    job.network.retry_delay_ms = 100;
    job.network.idle_timeout_s = 1;
    let control = Control {
        progress: Arc::default(),
        cancel,
        limiter: limits.for_job(None),
    };
    Ok((dir, job, control, tx))
}

async fn receive(listener: &TcpListener) -> Result<(TcpStream, usize, usize)> {
    let (mut socket, _) = listener.accept().await?;
    let mut bytes = vec![];
    while !bytes.ends_with(b"\r\n\r\n") {
        bytes.push(socket.read_u8().await?);
    }
    let request = String::from_utf8(bytes)?.to_lowercase();
    let (first, last) = request
        .lines()
        .find_map(|line| line.strip_prefix("range: bytes="))
        .and_then(|span| span.split_once('-'))
        .context("expected byte range")?;
    if last != "0" {
        assert!(request.contains("if-range: \"v1\""));
    }
    Ok((socket, first.parse()?, last.parse::<usize>()? + 1))
}

async fn headers(socket: &mut TcpStream, from: usize, end: usize, total: usize) -> Result<()> {
    let fields = format!(
        "HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes {from}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        end - 1,
        end - from
    );
    socket.write_all(fields.as_bytes()).await?;
    Ok(())
}

async fn probe_reply(listener: &TcpListener, total: usize) -> Result<()> {
    let (mut socket, start, end) = receive(listener).await?;
    assert_eq!((start, end), (0, 1));
    headers(&mut socket, start, end, total).await?;
    socket.write_all(b"x").await?;
    Ok(())
}

#[tokio::test]
async fn three_active_peers_do_not_mask_a_stalled_lane_or_get_restarted() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let (_dir, mut job, ctl, _tx) = fixture(&listener, &limits)?;
    job.connections = 4;
    let part = job.part.clone();
    let client = client_builder().no_proxy().build()?;
    // Establish a four-lane site through the actual admission controller;
    // use real time for all of the sockets and network timeout below.
    tokio::time::pause();
    let site = limits.origins.site(&Url::parse(&job.source)?);
    let mut samples = vec![site.acquire(4).await?];
    for width in 2..=4 {
        samples.push(timeout(Duration::from_millis(20), site.acquire(4)).await??);
        for _ in 0..2 {
            tokio::time::advance(Duration::from_millis(500)).await;
            samples[0].sample(100 * width);
        }
    }
    drop(samples);
    tokio::time::resume();
    let n = MIB as usize;
    let total = 4 * n;
    let counters = ctl.progress.clone();
    let bytes: Vec<u8> = (0..total).map(|i| (i ^ (i >> 11)) as u8).collect();
    let serve = async {
        probe_reply(&listener, total).await?;
        let mut lanes = Vec::new();
        for _ in 0..4 {
            lanes.push(receive(&listener).await?);
        }
        lanes.sort_by_key(|(_, start, _)| *start);
        for (i, (socket, from, end)) in lanes.iter_mut().enumerate() {
            assert_eq!((*from, *end), (i * n, (i + 1) * n));
            headers(socket, *from, *end, total).await?;
        }
        assert_eq!(counters.connections.load(Relaxed), 4);
        let (mut slow, _, _) = lanes.remove(0);
        slow.write_all(&bytes[..733]).await?;
        let retry = receive(&listener);
        tokio::pin!(retry);
        let (mut socket, from, end) = loop {
            tokio::select! {
                request = &mut retry => break request?,
                _ = sleep(Duration::from_millis(100)) => {
                    for (healthy, next, _) in &mut lanes {
                        healthy.write_all(&bytes[*next..*next+1024]).await?;
                        *next += 1024;
                    }
                }
            }
        };
        assert_eq!((from, end), (733, n), "retry only the stalled suffix");
        headers(&mut socket, from, end, total).await?;
        lanes.push((socket, from, end));
        futures_util::future::try_join_all(
            lanes
                .iter_mut()
                .map(|(socket, next, end)| socket.write_all(&bytes[*next..*end])),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    let (done, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(download(client, job, ctl), serve)
    })
    .await??;
    assert!(done);
    assert_eq!(progress(&part), total as u64);
    assert_eq!(
        Sha256::digest(std::fs::read(&part)?),
        Sha256::digest(&bytes)
    );
    let report = counters.http_diagnostics().expect("HTTP diagnostics");
    assert_eq!((report.stalls, report.retries), (1, 1));
    assert_eq!(report.handoffs, 0);
    Ok(())
}

#[tokio::test]
async fn new_download_limits_first_wave_before_any_throughput_sample() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, mut job, ctl, tx) = fixture(&listener, &Limiter::new(0))?;
    job.connections = 16;
    job.network.idle_timeout_s = 5;
    let counters = ctl.progress.clone();
    let task = tokio::spawn(download(client_builder().no_proxy().build()?, job, ctl));
    probe_reply(&listener, 128 * MIB as usize).await?;
    let _first = timeout(Duration::from_secs(3), receive(&listener)).await??;
    let _second = timeout(Duration::from_secs(3), receive(&listener)).await??;
    let extra = timeout(Duration::from_millis(200), listener.accept()).await;
    tx.send(true)?;
    assert!(!timeout(Duration::from_secs(2), task).await???);
    assert!(extra.is_err(), "opened extra lanes before any data arrived");
    let report = counters.http_diagnostics().expect("HTTP diagnostics");
    assert_eq!((report.limit, report.target), (16, 2));
    Ok(())
}

#[tokio::test]
async fn busy_probe_embargo_is_shared_with_jobs_in_this_session_only() -> Result<()> {
    for status in [429, 503] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let limits = Limiter::new(0);
        let client = client_builder().no_proxy().build()?;
        let (_dir, mut job, ctl, _tx) = fixture(&listener, &limits)?;
        job.network.retries = 0;
        let first = tokio::spawn(download(client.clone(), job, ctl));
        let (mut socket, _, _) = receive(&listener).await?;
        let busy = format!(
            "HTTP/1.1 {status} Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let start = Instant::now();
        socket.write_all(busy.as_bytes()).await?;
        let error = first.await?.expect_err("busy status");
        assert!(error.to_string().contains(&status.to_string()));
        for (scope, sibling) in [(&Limiter::new(0), false), (&limits, true)] {
            let (_dir, job, ctl, _tx) = fixture(&listener, scope)?;
            let next = tokio::spawn(download(client.clone(), job, ctl));
            let (mut socket, _, _) = timeout(Duration::from_secs(3), receive(&listener)).await??;
            if sibling {
                assert!(
                    start.elapsed() >= Duration::from_secs(1),
                    "sibling probed too early"
                );
            } else {
                assert!(
                    start.elapsed() < Duration::from_secs(1),
                    "another session blocked"
                );
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc")
                .await?;
            assert!(next.await??);
        }
    }
    Ok(())
}

#[test]
fn handoff_uses_estimated_finish_instead_of_remaining_size() {
    let mut plan = Plan::new(24 * MIB, 3, true);
    let mut layout = Layout::new(24 * MIB, 3, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let start = Instant::now();
    plan.claim(&mut layout, &mut hashes, start).expect("first");
    for _ in 0..2 {
        plan.claim(&mut layout, &mut hashes, start + Duration::from_secs(9))
            .expect("peer");
    }
    // First lane has 5 MiB left at 0.3 MiB/s. The second has 7 MiB
    // left at 1 MiB/s. Help the first one even though its tail is smaller.
    layout.segments[0].next += 3 * MIB;
    layout.segments[1].next += MIB;
    layout.segments[2].next = 24 * MIB;
    let now = start + Duration::from_secs(10);
    plan.finish(2, 24 * MIB, now);
    let (_, tail) = plan.claim(&mut layout, &mut hashes, now).expect("handoff");
    assert_eq!(tail.wire_end, 8 * MIB, "help the lane with the longer ETA");
    assert!(tail.from > 3 * MIB);
    assert!(layout.valid(24 * MIB));
}
#[tokio::test]
async fn throttled_writes_do_not_expire_other_body_reads() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(8 * 1024);
    let (_dir, mut job, ctl, _tx) = fixture(&listener, &limits)?;
    job.network.retries = 0;
    let client = client_builder().no_proxy().build()?;
    let n = MIB as usize;
    let part = job.part.clone();
    let progress = ctl.progress.clone();
    let serve = async {
        probe_reply(&listener, 2 * n).await?;
        let mut lanes = [receive(&listener).await?, receive(&listener).await?];
        lanes.sort_by_key(|(_, start, _)| *start);
        let [(mut first, _, _), (mut second, _, _)] = lanes;
        headers(&mut first, 0, n, 2 * n).await?;
        headers(&mut second, n, 2 * n, 2 * n).await?;
        // The shared writer will be busy debiting this body for longer than
        // the network timeout. There is no opportunity to poll the second.
        // Don't wait for a full MiB to fit in the kernel's send buffer
        // before releasing the limiter. A small buffer causes backpressure.
        let body = vec![42; n];
        tokio::try_join!(first.write_all(&body), async {
            while progress.done.load(Relaxed) < 12 * 1024 {
                sleep(Duration::from_millis(25)).await;
            }
            limits.set_limit(0);
            second.write_all(&vec![43; n]).await
        })?;
        Ok::<_, anyhow::Error>(())
    };
    let (done, ()) = timeout(Duration::from_secs(7), async {
        tokio::try_join!(download(client, job, ctl), serve)
    })
    .await??;
    assert!(done);
    assert!(std::fs::read(&part)? == [vec![42; n], vec![43; n]].concat());
    Ok(())
}

#[tokio::test]
async fn bounded_lane_retries_do_not_multiply_into_new_probes_and_healthy_lane_drains() -> Result<()>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_dir, job, ctl, _tx) = fixture(&listener, &Limiter::new(0))?;
    let part = job.part.clone();
    let client = client_builder().no_proxy().build()?;
    let n = MIB as usize;
    let serve = async {
        probe_reply(&listener, 2 * n).await?;
        let mut lanes = [receive(&listener).await?, receive(&listener).await?];
        lanes.sort_by_key(|(_, start, _)| *start);
        let [(mut first, _, _), (mut healthy, _, _)] = lanes;
        headers(&mut healthy, n, 2 * n, 2 * n).await?;
        const TEMPORARY: &[u8] =
            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        first.write_all(TEMPORARY).await?;
        let (mut retry, from, end) = receive(&listener).await?;
        assert_eq!((from, end), (0, n), "the healthy response must stay open");
        retry.write_all(TEMPORARY).await?;
        sleep(Duration::from_millis(100)).await;
        healthy.write_all(&vec![99; n]).await?;
        Ok::<_, anyhow::Error>(())
    };
    let (error, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            async { Ok::<_, anyhow::Error>(download(client, job, ctl).await.expect_err("502")) },
            serve
        )
    })
    .await??;
    assert!(error.to_string().contains("502"));
    assert_eq!(progress(&part), n as u64);
    assert!(std::fs::read(&part)?[n..] == vec![99; n]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn admission_requires_stable_gain_backs_down_and_reopens_without_killing_leases() -> Result<()>
{
    use tokio::time::advance;
    let origins = Origins::default();
    let a = origins.site(&Url::parse("https://files.example/x?v=1")?);
    let b = origins.site(&Url::parse("https://files.example/y?v=2")?);
    let one = a.acquire(4).await?;
    let two = b.acquire(4).await?;
    let three = a.acquire(4);
    tokio::pin!(three);
    for bytes in [100, 900, 100] {
        advance(Duration::from_millis(500)).await;
        one.sample(bytes);
        assert!(
            futures_util::poll!(&mut three).is_pending(),
            "noisy samples must not increase concurrency"
        );
    }
    advance(Duration::from_millis(500)).await;
    two.sample(100);
    let third = timeout(Duration::from_millis(10), &mut three).await??;
    for _ in 0..2 {
        advance(Duration::from_millis(500)).await;
        third.sample(100); // No useful gain from the third request.
    }
    drop(third);
    let next = b.acquire(4);
    tokio::pin!(next);
    assert!(
        futures_util::poll!(&mut next).is_pending(),
        "trial must roll back on flat throughput"
    );
    advance(Duration::from_secs(6)).await;
    for _ in 0..3 {
        advance(Duration::from_millis(500)).await;
        one.sample(100);
    }
    let third = timeout(Duration::from_millis(10), &mut next).await??;
    for _ in 0..2 {
        advance(Duration::from_millis(500)).await;
        third.sample(150);
    }
    let fourth = timeout(Duration::from_millis(10), a.acquire(4)).await??;
    for _ in 0..4 {
        advance(Duration::from_millis(500)).await;
        fourth.sample(200);
    }
    assert!(
        timeout(Duration::from_millis(10), a.acquire(4))
            .await
            .is_err(),
        "user ceiling"
    );
    drop((one, two, third, fourth));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn disk_and_bandwidth_waits_suspend_every_lanes_deadline() -> Result<()> {
    use tokio::time::advance;
    let site = Origins::default().site(&Url::parse("https://files.example/")?);
    let clock = NetworkClock::default();
    let read = clock.read(
        0,
        site.acquire(2).await?,
        Duration::from_secs(3),
        std::future::pending(),
    );
    tokio::pin!(read);
    assert!(futures_util::poll!(&mut read).is_pending());
    advance(Duration::from_secs(1)).await;
    clock.local(advance(Duration::from_secs(60))).await;
    assert!(futures_util::poll!(&mut read).is_pending());
    advance(Duration::from_millis(1990)).await;
    assert!(futures_util::poll!(&mut read).is_pending());
    advance(Duration::from_millis(20)).await;
    let (_, _, result) = timeout(Duration::from_millis(1), read).await?;
    let Err(error) = result else {
        anyhow::bail!("stalled read succeeded")
    };
    assert!(error.to_string().contains("超时"));
    Ok(())
}

#[test]
fn stalled_lane_gets_first_help_even_when_it_started_after_the_completed_peer() {
    let mut plan = Plan::new(24 * MIB, 3, true);
    let mut layout = Layout::new(24 * MIB, 3, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let start = Instant::now();
    for i in 0..3 {
        plan.claim(&mut layout, &mut hashes, start + Duration::from_millis(i))
            .expect("claim");
    }
    layout.segments[0].next += 8 * MIB;
    layout.segments[1].next += MIB / 8;
    layout.segments[2].next += 4 * MIB;
    let now = start + Duration::from_secs(5);
    plan.received(1, now);
    plan.received(2, start + Duration::from_secs(1));
    plan.finish(0, 8 * MIB, now);
    let (_, tail) = plan
        .claim(&mut layout, &mut hashes, now)
        .expect("stalled lane eligible");
    assert_eq!(
        tail.wire_end,
        24 * MIB,
        "a stalled donor must outrank a slow one"
    );
    assert!(layout.valid(24 * MIB));
}

#[tokio::test]
async fn retry_after_on_one_range_pauses_new_same_origin_requests_only() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let other = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let (_dir, mut job, ctl, _tx) = fixture(&listener, &limits)?;
    job.network.idle_timeout_s = 4;
    let n = MIB as usize;
    let part = job.part.clone();
    let active = ctl.progress.clone();
    let client = client_builder().no_proxy().build()?;
    let task = tokio::spawn(download(client.clone(), job, ctl));
    timeout(Duration::from_secs(8), async {
        probe_reply(&listener, 2 * n).await?;
        let mut lanes = [receive(&listener).await?, receive(&listener).await?];
        lanes.sort_by_key(|(_, start, _)| *start);
        let [(mut first, _, _), (mut healthy, _, _)] = lanes;
        headers(&mut healthy, n, 2*n, 2*n).await?;
        let start = Instant::now();
        first.write_all(b"HTTP/1.1 429 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        while active.connections.load(Relaxed) != 1 {
            tokio::task::yield_now().await;
        }
        let report = active.http_diagnostics().expect("HTTP diagnostics");
        assert!(report.cooling);
        assert_eq!((report.limit, report.target, report.retries), (2, 1, 1));
        let (_dir, job, ctl, paused) = fixture(&listener, &limits)?;
        let sibling = tokio::spawn(download(client.clone(), job, ctl));
        let (_dir, job, ctl, _tx) = fixture(&other, &limits)?;
        let unrelated = tokio::spawn(download(client, job, ctl));
        let (mut socket, _, _) = receive(&other).await?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\nz").await?;
        assert!(unrelated.await??);
        assert!(start.elapsed() < Duration::from_secs(1));
        paused.send(true)?;
        assert!(!sibling.await??);
        healthy.write_all(&vec![2; n]).await?;
        let (mut retry, from, end) = receive(&listener).await?;
        assert!(start.elapsed() >= Duration::from_secs(1));
        assert_eq!((from, end), (0,n));
        headers(&mut retry, from,end,2*n).await?;
        retry.write_all(&vec![1; n]).await?;
        assert!(task.await??);
        assert!(std::fs::read(&part)? == [vec![1; n], vec![2; n]].concat());
        assert!(!active.http_diagnostics().expect("HTTP diagnostics").cooling);
        Ok::<_, anyhow::Error>(())
    }).await?
}

#[tokio::test]
#[ignore = "local load test: writes two 128 MiB temporary files"]
async fn same_origin_128_mib_pair_respects_busy_server_and_preserves_both_files() -> Result<()> {
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    const PAGE: usize = 64 * 1024;
    const TOTAL: usize = 128 * MIB as usize;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let client = client_builder().no_proxy().build()?;
    let (_dir1, mut job1, ctl1, _tx1) = fixture(&listener, &limits)?;
    let (_dir2, mut job2, ctl2, _tx2) = fixture(&listener, &limits)?;
    job1.source.push_str("?id=1");
    job2.source.push_str("?id=2");
    for job in [&mut job1, &mut job2] {
        job.connections = 8;
        job.network.retries = 3;
        job.network.idle_timeout_s = 10;
    }
    let paths = [job1.part.clone(), job2.part.clone()];
    let active = Arc::new(AtomicUsize::new(0));
    let wire = Arc::new(AtomicU64::new(0));
    let mut writers = tokio::task::JoinSet::new();
    let mut probes = 0;
    let mut requested = 0;
    let mut busy = 0;
    let mut peak = 0;
    let mut resume_at = None;
    let start = Instant::now();
    let downloads = async {
        tokio::try_join!(
            download(client.clone(), job1, ctl1),
            download(client, job2, ctl2)
        )
    };
    tokio::pin!(downloads);
    timeout(Duration::from_secs(120), async {
        loop {
            let (mut socket, from, end) = tokio::select! {
                result = &mut downloads => {
                    assert_eq!(result?, (true,true));
                    break;
                }
                request = receive(&listener) => request?,
            };
            if let Some(at) = resume_at.take() {
                assert!(Instant::now() >= at, "violated Retry-After");
            }
            if end == 1 {
                probes += 1;
                headers(&mut socket, from, end, TOTAL).await?;
                socket.write_all(&[0]).await?;
                continue;
            }
            requested += 1;
            let count = active.load(Relaxed);
            peak = peak.max(count + 1);
            if count >= 3 {
                busy += 1;
                resume_at = Some(Instant::now() + Duration::from_secs(1));
                socket.write_all(b"HTTP/1.1 429 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
                continue;
            }
            headers(&mut socket, from, end, TOTAL).await?;
            let active = active.clone();
            let wire = wire.clone();
            active.fetch_add(1, Relaxed);
            writers.spawn(async move {
                let mut at = from;
                let mut page = vec![0; PAGE];
                let mut interval = tokio::time::interval(Duration::from_millis(12));
                while at < end {
                    interval.tick().await;
                    let n = (PAGE - at % PAGE).min(end - at);
                    page[..n].fill(((at / PAGE) % 251) as u8);
                    if socket.write_all(&page[..n]).await.is_err() {
                        break; // A donor can close before its original wire boundary.
                    }
                    at += n;
                    wire.fetch_add(n as u64, Relaxed);
                }
                active.fetch_sub(1, Relaxed);
            });
        }
        while let Some(result) = writers.join_next().await {
            result?;
        }
        Ok::<_, anyhow::Error>(())
    }).await??;
    let duration = start.elapsed();
    let mut expected = Sha256::new();
    let mut page = vec![0; PAGE];
    for i in 0..TOTAL / PAGE {
        page.fill((i % 251) as u8);
        expected.update(&page);
    }
    let digest = expected.finalize();
    for part in paths {
        assert_eq!(progress(&part), TOTAL as u64);
        let mut actual = Sha256::new();
        std::io::copy(&mut std::fs::File::open(part)?, &mut actual)?;
        assert_eq!(actual.finalize(), digest);
    }
    let overhead = wire.load(Relaxed) - (2 * TOTAL) as u64;
    eprintln!(
        "two 128 MiB jobs in {duration:?}, peak requests={peak}, probes={probes}, ranges={requested}, HTTP 429={busy}, extra body bytes={overhead}, SHA-256={digest:x}"
    );
    assert_eq!(probes, 2);
    assert_eq!(peak, 4);
    assert!((1..=4).contains(&busy));
    assert!(overhead < 4 * MIB);
    Ok(())
}

#[test]
fn a_stalled_segment_has_priority_over_unclaimed_work() {
    let total = 128 * MIB;
    let mut layout = Layout::new(total, 2, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let mut plan = Plan::new(total, 2, true);
    let now = Instant::now();
    let (_, first) = plan.claim(&mut layout, &mut hashes, now).expect("first");
    let (peer, second) = plan.claim(&mut layout, &mut hashes, now).expect("second");
    layout.segments[first.segment].next = 401;
    layout.segments[second.segment].next = second.wire_end;
    let later = now + Duration::from_secs(3);
    plan.finish(peer, second.wire_end, later);
    let (_, next) = plan
        .claim(&mut layout, &mut hashes, later)
        .expect("handoff");
    assert_eq!(next.wire_end, first.wire_end);
    assert!(next.from > 401);
    assert!(layout.valid(total));
}

#[tokio::test]
async fn long_server_embargo_drains_active_peers_without_reserving_new_slots() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let (_dir1, mut job1, ctl1, _tx1) = fixture(&listener, &limits)?;
    let (_dir2, mut job2, ctl2, _tx2) = fixture(&listener, &limits)?;
    let client = client_builder().no_proxy().build()?;
    let n = MIB as usize;
    job1.connections = 4;
    job1.network.idle_timeout_s = 4;
    job2.network.retries = 0;
    let part = job1.part.clone();
    let sibling = tokio::spawn(download(client.clone(), job2, ctl2));
    timeout(Duration::from_secs(6), async {
        let (mut rejected, _, probe_end) = receive(&listener).await?;
        assert_eq!(probe_end,1);
        let main = tokio::spawn(download(client,job1,ctl1));
        probe_reply(&listener, 4*n).await?;
        let (mut socket, from, end) = receive(&listener).await?;
        assert_eq!(end - from, n);
        headers(&mut socket, from, end, 4*n).await?;
        // A probe holds the other permit. Its long cooldown must not kill
        // the one response in progress when a new lane is refused.
        rejected.write_all(b"HTTP/1.1 503 Busy\r\nRetry-After: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        assert!(sibling.await?.expect_err("busy").to_string().contains("600"));
        sleep(Duration::from_millis(100)).await;
        socket.write_all(&vec![2; n]).await?;
        let error = main.await?.expect_err("do not wait ten minutes");
        assert!(error.to_string().contains("503"));
        assert_eq!(progress(&part), n as u64);
        Ok::<_,anyhow::Error>(())
    }).await?
}

#[tokio::test(start_paused = true)]
async fn rejected_trial_restores_last_good_width_and_waits_before_probing_again() -> Result<()> {
    use tokio::time::advance;
    let site = Origins::default().site(&Url::parse("https://files.example/")?);
    let first = site.acquire(4).await?;
    let second = site.acquire(4).await?;
    for _ in 0..2 {
        advance(Duration::from_millis(500)).await;
        first.sample(200);
    }
    let third = timeout(Duration::from_millis(10), site.acquire(4)).await??;
    for _ in 0..2 {
        advance(Duration::from_millis(500)).await;
        third.sample(300);
    }
    let fourth = timeout(Duration::from_millis(10), site.acquire(4)).await??;
    let response = axum::http::Response::builder()
        .status(429)
        .header(RETRY_AFTER, "1")
        .body("")?;
    let busy = network::check_transient(&response.into()).expect_err("server rejected trial");
    site.observe_error(&busy, Duration::from_millis(100));
    drop((third, fourth));
    assert!(
        timeout(Duration::from_millis(900), site.acquire(4))
            .await
            .is_err()
    );
    advance(Duration::from_millis(101)).await;
    // Restoring the three proven connections should need no additional trial.
    let restored = timeout(Duration::from_millis(20), site.acquire(4)).await??;
    for _ in 0..20 {
        advance(Duration::from_millis(500)).await;
        second.sample(300);
    }
    assert!(
        timeout(Duration::from_millis(20), site.acquire(4))
            .await
            .is_err()
    );
    advance(Duration::from_secs(30)).await;
    for _ in 0..3 {
        advance(Duration::from_millis(500)).await;
        restored.sample(300);
    }
    let recovered = timeout(Duration::from_millis(20), site.acquire(4)).await??;
    drop((first, second, restored, recovered));
    Ok(())
}

#[tokio::test]
async fn fallback_get_after_unsupported_range_observes_sibling_retry_after() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let (_dir1, mut normal, ctl1, _tx1) = fixture(&listener, &limits)?;
    let (_dir2, mut busy, ctl2, _tx2) = fixture(&listener, &limits)?;
    let client = client_builder().no_proxy().build()?;
    normal.network.idle_timeout_s = 3;
    busy.network.retries = 0;
    let part = normal.part.clone();
    timeout(Duration::from_secs(6), async {
        let normal = tokio::spawn(download(client.clone(),normal,ctl1));
        let (mut first, _, _) = receive(&listener).await?;
        let busy = tokio::spawn(download(client,busy,ctl2));
        let (mut second, _, _) = receive(&listener).await?;
        let start = Instant::now();
        second.write_all(b"HTTP/1.1 429 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        assert!(busy.await?.expect_err("busy").to_string().contains("429"));
        first.write_all(b"HTTP/1.1 416 Unsupported\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        let (mut full, _) = listener.accept().await?;
        assert!(start.elapsed() >= Duration::from_secs(1), "fallback ignored same-origin embargo");
        let mut request = vec![];
        while !request.ends_with(b"\r\n\r\n") {
            request.push(full.read_u8().await?);
        }
        assert!(!String::from_utf8(request)?.to_lowercase().contains("range:"));
        full.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nxyz").await?;
        assert!(normal.await??);
        assert_eq!(std::fs::read(&part)?, b"xyz");
        Ok::<_,anyhow::Error>(())
    }).await?
}

#[tokio::test(start_paused = true)]
async fn site_backoff_survives_job_replacement_until_growth_can_be_retried() -> Result<()> {
    let origins = Origins::default();
    let url = Url::parse("https://files.example/one")?;
    let site = origins.site(&url);
    let response = axum::http::Response::builder()
        .status(503)
        .header(RETRY_AFTER, "1")
        .body("")?;
    let busy = network::check_transient(&response.into()).expect_err("server busy");
    site.observe_error(&busy, Duration::from_millis(100));
    drop(site);
    tokio::time::advance(Duration::from_secs(2)).await;
    let next = origins.site(&url.join("/two")?);
    let _one = timeout(Duration::from_millis(10), next.acquire(8)).await??;
    assert!(
        timeout(Duration::from_millis(10), next.acquire(8))
            .await
            .is_err(),
        "a fresh task must not immediately re-open the width that just failed"
    );
    Ok(())
}

#[test]
fn late_stall_with_a_splittable_tail_outranks_a_larger_live_range() {
    let total = 24 * MIB;
    let mut layout = Layout::new(total, 3, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let mut plan = Plan::new(total, 3, true);
    let start = Instant::now();
    for _ in 0..3 {
        plan.claim(&mut layout, &mut hashes, start).expect("claim");
    }
    let now = start + Duration::from_secs(6);
    layout.segments[0].next = 6 * MIB;
    layout.segments[1].next += MIB / 4;
    layout.segments[2].next = total;
    plan.received(0, start + Duration::from_secs(1));
    plan.received(1, now);
    plan.finish(2, total, now);
    let (_, next) = plan.claim(&mut layout, &mut hashes, now).expect("handoff");
    assert_eq!(next.wire_end, 8 * MIB);
    assert!(next.from > 6 * MIB);
}

#[test]
fn staggered_healthy_slow_peer_can_donate_after_a_measurement_window() {
    let total = 24 * MIB;
    let mut layout = Layout::new(total, 3, [0; 32]);
    let mut hashes = vec![Sha256::new()];
    let mut plan = Plan::new(total, 3, true);
    let start = Instant::now();
    plan.claim(&mut layout, &mut hashes, start).expect("first");
    plan.claim(&mut layout, &mut hashes, start).expect("second");
    let later = start + Duration::from_millis(10);
    plan.claim(&mut layout, &mut hashes, later).expect("third");
    layout.segments[0].next = 8 * MIB;
    layout.segments[1].next = 16 * MIB;
    layout.segments[2].next += MIB / 4;
    plan.finish(0, 8 * MIB, later);
    assert!(
        plan.claim(&mut layout, &mut hashes, later).is_none(),
        "do not steal a just-issued range"
    );
    let now = later + Duration::from_secs(1);
    plan.received(2, now);
    let (_, next) = plan
        .claim(&mut layout, &mut hashes, now)
        .expect("measured peer should be eligible now");
    assert_eq!(next.wire_end, total);
}

#[tokio::test]
async fn a_queued_probe_sees_a_new_sibling_embargo_before_it_can_open() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let limits = Limiter::new(0);
    let client = client_builder().no_proxy().build()?;
    let (_dir1, mut first, ctl1, _tx1) = fixture(&listener, &limits)?;
    let (_dir2, mut second, ctl2, tx2) = fixture(&listener, &limits)?;
    let (_dir3, third, ctl3, tx3) = fixture(&listener, &limits)?;
    first.network.retries = 0;
    second.network.idle_timeout_s = 10;
    let pending = ctl3.progress.clone();
    timeout(Duration::from_secs(5), async {
        let rejected = tokio::spawn(download(client.clone(), first, ctl1));
        let (mut first, _, _) = receive(&listener).await?;
        let healthy = tokio::spawn(download(client.clone(), second, ctl2));
        let _held = receive(&listener).await?;
        let queued = tokio::spawn(download(client, third, ctl3));
        while pending.http_diagnostics().is_none() {
            tokio::task::yield_now().await;
        }
        assert!(!pending.http_diagnostics().unwrap().cooling);
        first.write_all(b"HTTP/1.1 429 Busy\r\nRetry-After: 5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        assert!(rejected.await?.expect_err("busy").to_string().contains("429"));
        timeout(Duration::from_secs(1), async {
            while !pending.http_diagnostics().unwrap().cooling {
                sleep(Duration::from_millis(20)).await;
            }
        }).await.context("queued sibling missed new cooldown")?;
        assert_eq!(pending.connections.load(Relaxed), 0);
        assert_eq!(pending.http_diagnostics().unwrap().target, 1);
        tx3.send(true)?;
        tx2.send(true)?;
        assert!(!queued.await??);
        assert!(!healthy.await??);
        Ok::<_,anyhow::Error>(())
    }).await?
}
