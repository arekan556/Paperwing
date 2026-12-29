//! Exercise discovery, scheduling, verification and staging together. Only
//! the remote server and uploaders are simulated, on ephemeral loopback ports.
#[path = "discovery_tests.rs"]
mod discovery_tests;
#[path = "exchange_tests.rs"]
mod exchange_tests;
#[path = "queue_tests.rs"]
mod queue_tests;

use super::{
    super::{Control, Job, Network, Progress, files, limiter::Limiter},
    download_from,
    wire::{recv, send},
};
use crate::ed2k::{FileLink, PART_SIZE, part_hash};
use anyhow::Result;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{sleep, timeout},
};

async fn listener() -> Result<TcpListener> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?)
}

async fn frame(socket: &mut TcpStream, opcode: u8) -> Result<Vec<u8>> {
    let packet = recv(socket).await?;
    assert_eq!((packet.protocol, packet.opcode), (0xe3, opcode));
    Ok(packet.body)
}

struct Fixture {
    dir: tempfile::TempDir,
    part: PathBuf,
    link: FileLink,
    hashes: Vec<[u8; 16]>,
}

impl Fixture {
    fn new(parts: &[&[u8]]) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let part = files::part(dir.path(), "ed2k");
        fs::write(&part, [])?;
        let hashes: Vec<_> = parts.iter().map(|bytes| part_hash(bytes)).collect();
        let link = FileLink {
            name: "sample.bin".into(),
            size: parts.iter().map(|bytes| bytes.len() as u64).sum(),
            hash: if hashes.len() == 1 {
                hashes[0]
            } else {
                part_hash(hashes.as_flattened())
            },
        };
        Ok(Self {
            dir,
            part,
            link,
            hashes,
        })
    }

    async fn discover(&self, server: &TcpListener, peers: &[&TcpListener]) -> Result<()> {
        let (mut socket, _) = server.accept().await?;
        frame(&mut socket, 0x01).await?;
        send(&mut socket, 0xe3, 0x40, &7u32.to_le_bytes()).await?;
        let query = frame(&mut socket, 0x19).await?;
        assert_eq!(query[..16], self.link.hash);
        assert_eq!(query[16..], (self.link.size as u32).to_le_bytes());
        let mut reply = self.link.hash.to_vec();
        reply.push(peers.len() as u8);
        for peer in peers {
            reply.extend(Ipv4Addr::LOCALHOST.octets());
            reply.extend(peer.local_addr()?.port().to_le_bytes());
        }
        send(&mut socket, 0xe3, 0x42, &reply).await
    }

    // Keep mock failures separate from the expected client error in the
    // corrupt-only case. Each invocation uses a fresh scheduler and counters.
    async fn run(
        &self,
        connections: u32,
        peers: &[&TcpListener],
        serve: impl AsyncFnOnce(&Progress, &watch::Sender<bool>) -> Result<()>,
    ) -> Result<(Result<bool>, u64)> {
        self.run_with(
            connections,
            Network::default(),
            async move |server, progress, pause| {
                self.discover(server, peers).await?;
                serve(progress, pause).await
            },
        )
        .await
    }

    async fn run_with(
        &self,
        connections: u32,
        network: Network,
        serve: impl AsyncFnOnce(&TcpListener, &Progress, &watch::Sender<bool>) -> Result<()>,
    ) -> Result<(Result<bool>, u64)> {
        self.run_until(connections, network, Duration::from_secs(10), serve)
            .await
    }

    async fn run_until(
        &self,
        connections: u32,
        network: Network,
        budget: Duration,
        serve: impl AsyncFnOnce(&TcpListener, &Progress, &watch::Sender<bool>) -> Result<()>,
    ) -> Result<(Result<bool>, u64)> {
        let server = listener().await?;
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.local_addr()?.port());
        let job = Job {
            source: self.link.canonical(),
            part: self.part.clone(),
            connections,
            network,
        };
        let (pause, cancel) = watch::channel(false);
        let progress = Arc::new(Progress::default());
        let control = Control {
            progress: progress.clone(),
            cancel,
            limiter: Arc::new(Limiter::new(0)),
        };
        let directory = super::Directory {
            home: Some(self.dir.path().to_owned()),
            addresses: vec![address],
            ..Default::default()
        };
        let client = async { Ok::<_, anyhow::Error>(download_from(job, control, directory).await) };
        let (result, ()) = timeout(budget, async {
            tokio::try_join!(client, serve(&server, &progress, &pause))
        })
        .await??;
        assert_eq!(progress.total.load(Relaxed), self.link.size);
        assert_eq!(progress.connections.load(Relaxed), 0);
        assert!(!progress.verifying.load(Relaxed));
        assert!(progress.disposition.lock().unwrap().is_none());
        assert!(!self.dir.path().join(&self.link.name).exists());
        let done = progress.done.load(Relaxed);
        assert_eq!(super::progress(&self.part, &self.link), done);
        Ok((result, done))
    }

    async fn await_upload(&self, peer: &TcpListener, index: usize) -> Result<TcpStream> {
        self.await_upload_mask(peer, 1 << index).await
    }

    async fn await_upload_mask(&self, peer: &TcpListener, mask: u8) -> Result<TcpStream> {
        Ok(self.await_upload_as(peer, mask).await?.0)
    }

    async fn await_upload_as(&self, peer: &TcpListener, mask: u8) -> Result<(TcpStream, [u8; 16])> {
        let (mut stream, _) = peer.accept().await?;
        stream.set_nodelay(true)?;
        let hello = frame(&mut stream, 0x01).await?;
        // The short server lookup has already ended. Its Low ID is no
        // longer registered and cannot accept a callback.
        assert_eq!(hello[17..21], 0u32.to_le_bytes());
        assert_eq!(&hello[hello.len() - 6..], &[0; 6]);
        let mut answer = vec![9; 16];
        answer.extend([127, 0, 0, 1, 0x36, 0x12]);
        answer.extend([0; 10]); // No tags or server address.
        send(&mut stream, 0xe3, 0x4c, &answer).await?;
        let hash = self.link.hash;
        assert_eq!(frame(&mut stream, 0x58).await?, hash);
        if self.hashes.len() > 1 {
            assert_eq!(frame(&mut stream, 0x4f).await?, hash);
            let mut status = hash.to_vec();
            status.extend((self.hashes.len() as u16).to_le_bytes());
            status.push(mask);
            send(&mut stream, 0xe3, 0x50, &status).await?;
        }
        let mut name = hash.to_vec();
        name.extend(b"\x04\0../x");
        send(&mut stream, 0xe3, 0x59, &name).await?;
        if self.hashes.len() > 1 {
            assert_eq!(frame(&mut stream, 0x51).await?, hash);
            let mut reply = hash.to_vec();
            reply.extend((self.hashes.len() as u16).to_le_bytes());
            reply.extend_from_slice(self.hashes.as_flattened());
            send(&mut stream, 0xe3, 0x52, &reply).await?;
        }
        assert_eq!(frame(&mut stream, 0x54).await?, hash);
        Ok((stream, hello[1..17].try_into()?))
    }

    async fn slot(&self, peer: &TcpListener, index: usize) -> Result<TcpStream> {
        let mut stream = self.await_upload(peer, index).await?;
        send(&mut stream, 0xe3, 0x55, &[]).await?;
        Ok(stream)
    }

    async fn upload(&self, peer: &TcpListener, index: usize, data: &[u8]) -> Result<TcpStream> {
        let stream = self.slot(peer, index).await?;
        self.send_part(stream, index, data).await
    }

    async fn send_part(
        &self,
        mut stream: TcpStream,
        index: usize,
        data: &[u8],
    ) -> Result<TcpStream> {
        let base = index * PART_SIZE as usize;
        let mut sent = 0;
        while sent < data.len() {
            let request = frame(&mut stream, 0x47).await?;
            assert_eq!(request.len(), 40);
            assert_eq!(request[..16], self.link.hash);
            let ranges = request[16..].as_chunks::<4>().0;
            for i in 0..3 {
                let start = u32::from_le_bytes(ranges[i]) as usize;
                let end = u32::from_le_bytes(ranges[i + 3]) as usize;
                if end == 0 {
                    assert_eq!(start, 0);
                    continue;
                }
                assert_eq!(start, base + sent);
                assert!(start < end && end <= base + data.len());
                let mut response = self.link.hash.to_vec();
                response.extend(ranges[i]);
                response.extend(ranges[i + 3]);
                response.extend_from_slice(&data[sent..end - base]);
                send(&mut stream, 0xe3, 0x46, &response).await?;
                sent = end - base;
            }
        }
        Ok(stream)
    }
}

fn retry_settings(retries: u32) -> Network {
    Network {
        retries,
        retry_delay_ms: 100,
        ..Network::default()
    }
}

// Advance the long protocol timers only after the loopback exchange has
// settled. Resume real time for socket I/O and the test's guard timeouts.
async fn advance_queue_clock(seconds: u64) {
    sleep(Duration::from_millis(25)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
    tokio::task::yield_now().await;
}

async fn live_state(
    progress: &Progress,
    ready: impl Fn(crate::model::Ed2kDiagnostics) -> bool,
) -> Result<crate::model::Ed2kDiagnostics> {
    Ok(timeout(Duration::from_secs(1), async {
        loop {
            let sample = *progress.ed2k_diagnostics.lock().unwrap();
            if let Some(value) = sample
                && ready(value)
            {
                return value;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?)
}

async fn drop_during_login(server: &TcpListener) -> Result<()> {
    let (mut stream, _) = server.accept().await?;
    frame(&mut stream, 0x01).await?;
    stream.write_all(&[0xe3, 5]).await?;
    Ok(())
}

#[tokio::test]
async fn disconnects_are_reported_at_the_actual_negotiation_step() -> Result<()> {
    let data = vec![7; PART_SIZE as usize];
    let file = Fixture::new(&[&data, b"end"])?;
    for (step, wanted) in [(0, "握手"), (1, "分块状态"), (2, "哈希表")] {
        let peer = listener().await?;
        let (result, done) = file
            .run_with(1, retry_settings(0), async |server, _, _| {
                file.discover(server, &[&peer]).await?;
                let (mut stream, _) = peer.accept().await?;
                frame(&mut stream, 0x01).await?;
                if step == 0 {
                    return Ok(());
                }
                let mut answer = vec![9; 16];
                answer.extend([127, 0, 0, 1, 0x36, 0x12]);
                answer.extend([0; 10]);
                send(&mut stream, 0xe3, 0x4c, &answer).await?;
                frame(&mut stream, 0x58).await?;
                frame(&mut stream, 0x4f).await?;
                if step == 1 {
                    return Ok(());
                }
                let mut status = file.link.hash.to_vec();
                status.extend([0, 0]);
                send(&mut stream, 0xe3, 0x50, &status).await?;
                frame(&mut stream, 0x51).await?;
                Ok(())
            })
            .await?;
        assert_eq!(done, 0);
        let message = format!("{:#}", result.unwrap_err());
        assert!(
            message.contains(wanted) && !message.contains("early eof"),
            "{message}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_real_queue_rank_is_not_hidden_by_a_failed_handshake() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let queued = listener().await?;
    let broken = listener().await?;
    let (result, done) = file
        .run_with(2, retry_settings(0), async |server, _, _| {
            file.discover(server, &[&queued, &broken]).await?;
            let mut stream = file.await_upload(&queued, 0).await?;
            send(&mut stream, 0xe3, 0x5c, &13u32.to_le_bytes()).await?;
            drop(stream);
            drop_during_login(&broken).await
        })
        .await?;
    assert_eq!(done, 0);
    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("排队") && message.contains("13"),
        "{message}"
    );
    Ok(())
}

// This is an explicit opt-in peer transfer, separate from server-only tests.
// One verified part at most. No inbound connections, files or uploads.
#[tokio::test]
#[ignore = "requires explicit authorization to transfer one public eD2k part"]
async fn authorized_one_ed2k_part() -> Result<()> {
    use super::peer::Peer;
    use anyhow::ensure;
    use futures_util::{StreamExt, stream};
    let raw = std::env::var("PF_QA_PUBLIC_ED2K")?;
    ensure!(std::env::var("PF_QA_ED2K_ONE_PART").as_deref() == Ok("1"));
    let link = FileLink::parse(&raw)?;
    ensure!(link.size > PART_SIZE);
    let identity = *uuid::Uuid::new_v4().as_bytes();
    let start = std::time::Instant::now();
    let servers = super::endpoints(&Network::default(), super::data_folder().as_deref()).await?;
    ensure!(servers.iter().all(|s| !s.ip().is_loopback()));
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let mut rejected = std::collections::HashSet::new();
    let search = super::servers::search(&link, identity, &servers, tx, &mut rejected);
    let candidates = stream::poll_fn(|cx| rx.poll_recv(cx))
        .filter(|s| std::future::ready(!s.peer.ip().is_loopback()))
        .take(16)
        .enumerate()
        .map(|(index, source)| {
            let link = &link;
            async move {
                eprintln!(
                    "ED2K candidate {index} discovered {:?}, low_id={}",
                    start.elapsed(),
                    source.client_id < 1 << 24
                );
                let mut peer = Peer::connect(source, identity, link).await?;
                eprintln!(
                    "ED2K candidate {index} file confirmed {:?}",
                    start.elapsed()
                );
                peer.acquire_slot().await?;
                Ok::<_, anyhow::Error>(peer)
            }
        })
        .buffer_unordered(4);
    let fetch = async {
        tokio::pin!(candidates);
        while let Some(opened) = candidates.next().await {
            let mut peer = match opened {
                Ok(peer) => peer,
                Err(error) => {
                    eprintln!("ED2K negotiation {:?} {error:#}", start.elapsed());
                    continue;
                }
            };
            let Some(index) =
                (0..link.size.div_ceil(PART_SIZE) as usize).find(|&i| peer.has_part(i))
            else {
                continue;
            };
            let received = std::sync::atomic::AtomicU64::new(0);
            let bytes = peer.read_part(index, &Limiter::new(0), &received).await;
            eprintln!(
                "ED2K payload wire={} elapsed={:?}",
                received.load(Relaxed),
                start.elapsed()
            );
            let bytes = bytes?;
            ensure!(peer.hashes().and_then(|h| h.get(index)) == Some(&part_hash(&bytes)));
            eprintln!(
                "ED2K verified={} elapsed={:?}",
                bytes.len(),
                start.elapsed()
            );
            return Ok::<(), anyhow::Error>(());
        }
        anyhow::bail!("ED2K no usable peer")
    };
    timeout(Duration::from_secs(145), async {
        tokio::try_join!(search, fetch)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn retry_server_header_eof_rediscovers_after_backoff() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(1), async |server, progress, _| {
            drop_during_login(server).await?;
            assert!(
                timeout(Duration::from_millis(50), server.accept())
                    .await
                    .is_err()
            );
            assert_eq!(progress.connections.load(Relaxed), 0);
            file.discover(server, &[&peer]).await?;
            file.upload(&peer, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn retry_peer_eof_keeps_verified_tail_and_queries_for_a_new_source() -> Result<()> {
    let head = vec![0x2a; PART_SIZE as usize];
    let tail = b"verified";
    let file = Fixture::new(&[&head, tail])?;
    let first = listener().await?;
    let interrupted = listener().await?;
    let replacement = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(1), async |server, progress, _| {
            file.discover(server, &[&first, &interrupted]).await?;
            file.upload(&first, 1, tail).await?;
            let mut stream = file.slot(&interrupted, 0).await?;
            frame(&mut stream, 0x47).await?;
            stream.write_all(&[0xe3, 30, 0, 0, 0, 0x46, 1, 2]).await?;
            drop(stream);
            file.discover(server, &[&replacement]).await?;
            assert_eq!(progress.done.load(Relaxed), tail.len() as u64);
            file.upload(&replacement, 0, &head).await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, file.link.size);
    let saved = fs::read(&file.part)?;
    assert!(saved.starts_with(&head));
    assert_eq!(&saved[head.len()..], tail);
    Ok(())
}

#[tokio::test]
async fn retry_budget_is_exact_and_zero_bytes_never_claim_retained_parts() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    for retries in [0, 2] {
        let (result, done) = file
            .run_with(1, retry_settings(retries), async |server, _, _| {
                for _ in 0..=retries {
                    drop_during_login(server).await?;
                }
                Ok(())
            })
            .await?;
        assert_eq!(done, 0);
        let message = format!("{:#}", result.unwrap_err());
        assert!(!message.contains("已保留"), "{message}");
        assert!(!message.contains("early eof"), "{message}");
        assert!(
            message.contains("服务器") && message.contains("中断"),
            "{message}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn retry_pause_interrupts_long_backoff() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let network = Network {
        retry_delay_ms: 30_000,
        ..retry_settings(1)
    };
    let (result, done) = file
        .run_with(1, network, async |server, _, pause| {
            drop_during_login(server).await?;
            sleep(Duration::from_millis(100)).await;
            pause.send(true)?;
            Ok(())
        })
        .await?;
    assert!(!result?);
    assert_eq!(done, 0);
    Ok(())
}

#[tokio::test]
async fn retry_rejects_malformed_server_packets_without_rediscovery() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let (result, done) = file
        .run_with(1, retry_settings(2), async |server, _, _| {
            let (mut stream, _) = server.accept().await?;
            frame(&mut stream, 0x01).await?;
            stream.write_all(&[0xe3, 0, 0, 0, 0]).await?;
            Ok(())
        })
        .await?;
    assert_eq!(done, 0);
    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("数据包长度无效"), "{message}");
    assert!(!message.contains("已保留"), "{message}");
    Ok(())
}

#[tokio::test]
async fn retry_empty_source_list_is_not_a_disconnect() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let (result, done) = file
        .run_with(1, retry_settings(2), async |server, _, _| {
            for _ in 0..3 {
                file.discover(server, &[]).await?;
            }
            Ok(())
        })
        .await?;
    assert_eq!(done, 0);
    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("未返回可直连的来源"), "{message}");
    assert!(
        !message.contains("中断") && !message.contains("已保留"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn an_empty_lookup_can_recover_on_the_next_round() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let ready = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(1), async |server, _, _| {
            file.discover(server, &[]).await?;
            file.discover(server, &[&ready]).await?;
            file.upload(&ready, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn four_queued_peers_do_not_starve_a_ready_fifth_source() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let (a, b, c, d, ready) = (
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
    );
    let (result, done) = file
        .run(8, &[&a, &b, &c, &d, &ready], async |_, _| {
            let mut queued = Vec::new();
            for host in [&a, &b, &c, &d] {
                let mut stream = file.await_upload(host, 0).await?;
                send(&mut stream, 0xe3, 0x5c, &13u32.to_le_bytes()).await?;
                queued.push(stream);
            }
            timeout(Duration::from_secs(2), file.upload(&ready, 0, b"good")).await??;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn the_next_free_transfer_goes_to_an_already_granted_peer() -> Result<()> {
    let block = vec![7; PART_SIZE as usize];
    let file = Fixture::new(&[&block, &block, &block, &block, b"tail"])?;
    let (a, b, c, d, spare) = (
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
    );
    let (outcome, done) = file
        .run(8, &[&a, &b, &c, &d, &spare], async |progress, pause| {
            let mut first = file.await_upload_mask(&a, 0b10001).await?;
            let mut others = [
                file.await_upload(&b, 1).await?,
                file.await_upload(&c, 2).await?,
                file.await_upload(&d, 3).await?,
            ];
            let mut next = file.await_upload(&spare, 4).await?;
            // Fill all four readers before granting a fifth upload slot.
            send(&mut first, 0xe3, 0x55, &[]).await?;
            for other in &mut others {
                send(other, 0xe3, 0x55, &[]).await?;
                frame(other, 0x47).await?;
            }
            assert_eq!(first.peek(&mut [0u8; 1]).await?, 1);
            send(&mut next, 0xe3, 0x55, &[]).await?;
            timeout(Duration::from_secs(2), async {
                while !matches!(
                    progress.ed2k_phase(),
                    crate::model::PeerPhase::Ed2k {
                        waiting: 0,
                        transferring: 4,
                        ..
                    }
                ) {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            assert!(matches!(
                next.try_read(&mut [0u8; 1]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
            ));
            let mut previous = file.send_part(first, 0, &block).await?;
            // Both can supply the tail. Reusing the same fast peer forever
            // would let the unused grant expire at the remote end.
            let request = tokio::select! {
                packet = frame(&mut next, 0x47) => packet?,
                _ = frame(&mut previous, 0x47) => panic!("a granted peer was bypassed"),
            };
            assert_eq!(request[16..20], ((PART_SIZE * 4) as u32).to_le_bytes());
            pause.send(true)?;
            Ok(())
        })
        .await?;
    assert!(!outcome?);
    assert_eq!(done, PART_SIZE);
    Ok(())
}

#[tokio::test]
async fn a_one_connection_limit_and_actual_queue_grant_are_both_respected() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let spare = listener().await?;
    let (outcome, done) = file
        .run(1, &[&first, &spare], async |progress, pause| {
            let mut stream = file.await_upload(&first, 0).await?;
            send(&mut stream, 0xe3, 0x5c, &16u32.to_le_bytes()).await?;
            assert!(
                timeout(Duration::from_millis(100), spare.accept())
                    .await
                    .is_err()
            );
            assert_eq!(
                progress.ed2k_phase(),
                crate::model::PeerPhase::Ed2k {
                    tried: 1,
                    connecting: 0,
                    waiting: 1,
                    transferring: 0,
                }
            );
            send(&mut stream, 0xe3, 0x55, &[]).await?;
            frame(&mut stream, 0x47).await?;
            assert_eq!(
                progress.ed2k_phase(),
                crate::model::PeerPhase::Ed2k {
                    tried: 1,
                    connecting: 0,
                    waiting: 0,
                    transferring: 1,
                }
            );
            pause.send(true)?;
            assert!(recv(&mut stream).await.is_err());
            Ok(())
        })
        .await?;
    assert!(!outcome?);
    assert_eq!(done, 0);
    Ok(())
}

#[tokio::test]
async fn an_all_failed_lookup_reports_attempts_without_peer_addresses() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (outcome, _) = file
        .run_with(1, retry_settings(1), async |server, _, _| {
            for _ in 0..2 {
                file.discover(server, &[&peer]).await?;
                let (mut socket, _) = peer.accept().await?;
                frame(&mut socket, 0x01).await?;
            }
            Ok(())
        })
        .await?;
    let error = outcome.unwrap_err();
    let text = super::failure_message(&error);
    assert!(
        text.lines().next().unwrap().contains("握手时断开"),
        "{text}"
    );
    assert!(
        text.contains("握手时断开") && text.contains("找源 2 轮") && text.contains("尝试连接 2 次"),
        "{text}"
    );
    assert!(
        !text.contains("127.0.0.1") && !text.contains("sample.bin") && !text.contains("ed2k://")
    );
    Ok(())
}

#[tokio::test]
async fn retry_skips_rejected_servers_when_a_different_lookup_is_interrupted() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let bad = listener().await?;
    let server = listener().await?;
    let peer = listener().await?;
    let addresses = [
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, bad.local_addr()?.port()),
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.local_addr()?.port()),
    ];
    let mut rejected = std::collections::HashSet::new();
    let (tx, _rx) = tokio::sync::mpsc::channel(2);
    let first = async {
        Ok::<_, anyhow::Error>(
            super::servers::search(&file.link, [1; 16], &addresses, tx, &mut rejected).await,
        )
    };
    let refuse = async {
        let (mut stream, _) = bad.accept().await?;
        frame(&mut stream, 0x01).await?;
        send(&mut stream, 0xe3, 0x05, &[]).await
    };
    let interrupt = async {
        let (mut stream, _) = server.accept().await?;
        frame(&mut stream, 0x01).await?;
        send(&mut stream, 0xe3, 0x40, &7u32.to_le_bytes()).await?;
        frame(&mut stream, 0x19).await?;
        Ok(())
    };
    let (result, (), ()) = timeout(Duration::from_secs(3), async {
        tokio::try_join!(first, refuse, interrupt)
    })
    .await??;
    let reason = result.unwrap_err();
    assert!(
        reason.to_string().contains("未收到完整的找源结果"),
        "{reason:#}"
    );
    assert!(super::network::retry_delay(&reason, 0, 1, 100).is_some());
    assert_eq!(rejected, [addresses[0]].into_iter().collect());
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let peers = [&peer];
    timeout(Duration::from_secs(3), async {
        tokio::try_join!(
            super::servers::search(&file.link, [1; 16], &addresses, tx, &mut rejected),
            file.discover(&server, &peers)
        )
    })
    .await??;
    assert_eq!(
        rx.recv().await.unwrap().peer.port(),
        peer.local_addr()?.port()
    );
    Ok(())
}

#[tokio::test]
async fn retry_never_reopens_a_corrupt_peer_after_another_peer_disconnects() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let bad = listener().await?;
    let interrupted = listener().await?;
    let good = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(1), async |server, progress, _| {
            file.discover(server, &[&bad, &interrupted]).await?;
            file.upload(&bad, 0, b"evil").await?;
            drop_during_login(&interrupted).await?;
            file.discover(server, &[&bad, &good]).await?;
            assert_eq!(progress.done.load(Relaxed), 0);
            tokio::select! {
                _ = bad.accept() => panic!("retried a peer that sent corrupt data"),
                result = file.upload(&good, 0, b"good") => { result?; }
            }
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn retry_terminal_peer_drop_reports_only_the_durable_tail() -> Result<()> {
    let head = vec![0x11; PART_SIZE as usize];
    let tail = b"verified";
    let file = Fixture::new(&[&head, tail])?;
    let first = listener().await?;
    let second = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(0), async |server, _, _| {
            file.discover(server, &[&first, &second]).await?;
            file.upload(&first, 1, tail).await?;
            let mut stream = file.slot(&second, 0).await?;
            frame(&mut stream, 0x47).await?;
            Ok(())
        })
        .await?;
    assert_eq!(done, tail.len() as u64);
    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("已保留校验通过的分块"), "{message}");
    assert!(message.contains("电驴来源连接中断"), "{message}");
    assert!(
        !message.contains("服务器") && !message.contains("early eof"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn retry_checkpoint_failure_does_not_reconnect_or_credit_bytes() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(2), async |server, _, _| {
            file.discover(server, &[&peer]).await?;
            // Swap in a directory only after the store is open.
            fs::create_dir(super::super::transfer::checkpoint(&file.part))?;
            file.upload(&peer, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert_eq!(done, 0);
    let message = format!("{:#}", result.unwrap_err());
    assert!(message.contains("断点不是普通文件"), "{message}");
    assert!(!message.contains("已保留"), "{message}");
    Ok(())
}

#[tokio::test]
async fn same_length_staged_bytes_must_match_the_link_before_publication() -> Result<()> {
    let data = b"expected";
    let file = Fixture::new(&[data])?;
    let peer = listener().await?;
    // Leave a genuine complete checkpoint in place, then change the staged
    // data. A new run must recheck the bytes and download them again.
    for attempt in 0..2 {
        if attempt == 1 {
            fs::write(&file.part, b"tampered")?;
        }
        let (result, done) = file
            .run(1, &[&peer], async |_, _| {
                file.upload(&peer, 0, data).await?;
                Ok(())
            })
            .await?;
        assert!(result?);
        assert_eq!(done, file.link.size);
        assert_eq!(fs::read(&file.part)?, data);
    }
    Ok(())
}

#[tokio::test]
async fn corrupt_only_source_cannot_commit_or_credit_bytes() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let bad = listener().await?;
    let (result, done) = file
        .run(1, &[&bad], async |_, _| {
            file.upload(&bad, 0, b"evil").await?;
            Ok(())
        })
        .await?;
    let error = result.unwrap_err();
    assert!(
        error.root_cause().to_string().contains("校验失败"),
        "{error:#}"
    );
    assert_eq!(done, 0);
    assert_ne!(fs::read(&file.part)?, b"evil");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a user-authorized public ed2k link; source count only"]
async fn authorized_information_only_ed2k() -> Result<()> {
    let Ok(raw) = std::env::var("PF_QA_PUBLIC_ED2K") else {
        return Ok(());
    };
    let link = crate::ed2k::FileLink::parse(&raw)?;
    let start = std::time::Instant::now();
    let servers = super::endpoints(&Network::default(), super::data_folder().as_deref()).await?;
    eprintln!("PUBLIC ED2K server list fetched in {:?}", start.elapsed());
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let search_started = std::time::Instant::now();
    let mut rejected = std::collections::HashSet::new();
    let search = super::servers::search(
        &link,
        *uuid::Uuid::new_v4().as_bytes(),
        &servers,
        tx,
        &mut rejected,
    );
    let collect = async {
        let mut count = 0;
        while rx.recv().await.is_some() {
            if count == 0 {
                eprintln!(
                    "PUBLIC ED2K first candidate {:?} after start, {:?} after server list",
                    start.elapsed(),
                    search_started.elapsed()
                );
            }
            count += 1;
        }
        count
    };
    let (result, count) = tokio::join!(search, collect);
    eprintln!(
        "PUBLIC ED2K server-only elapsed={:?} listed={} sources={} no peer connections",
        start.elapsed(),
        servers.len(),
        count
    );
    result
}

#[tokio::test]
async fn late_server_in_list_is_not_blocked_by_three_stalled_servers() -> Result<()> {
    let fixture = Fixture::new(&[b"good"])?;
    let mut servers = Vec::new();
    for _ in 0..4 {
        servers.push(listener().await?);
    }
    let addresses = servers
        .iter()
        .map(|l| SocketAddrV4::new(Ipv4Addr::LOCALHOST, l.local_addr().unwrap().port()))
        .collect::<Vec<_>>();
    let peer = listener().await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let mut rejected = std::collections::HashSet::new();
    let search = super::servers::search(&fixture.link, [2; 16], &addresses, tx, &mut rejected);
    let answer = async {
        fixture.discover(&servers[3], &[&peer]).await?;
        assert_eq!(
            rx.recv().await.unwrap().peer.port(),
            peer.local_addr()?.port()
        );
        drop(rx);
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(2), async {
        tokio::try_join!(search, answer)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn queued_source_cannot_reserve_the_only_remaining_part() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let waiting = listener().await?;
    let ready = listener().await?;
    let (result, done) = file
        .run(2, &[&waiting, &ready], async |_, _| {
            let mut first = file.await_upload(&waiting, 0).await?;
            send(&mut first, 0xe3, 0x5c, &16u32.to_le_bytes()).await?;
            // Keep the ranked peer open. A second willing source can send immediately.
            timeout(Duration::from_secs(2), file.upload(&ready, 0, b"good")).await??;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn drops_corrupt_source_and_retries_the_same_part_on_another_peer() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let bad = listener().await?;
    let good = listener().await?;
    let (result, done) = file
        .run(1, &[&bad, &good], async |progress, _| {
            let mut rejected = file.upload(&bad, 0, b"evil").await?;
            assert!(recv(&mut rejected).await.is_err());
            assert_eq!(progress.received.load(Relaxed), 4);
            assert_eq!(progress.done.load(Relaxed), 0);
            file.upload(&good, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn parallel_sources_pause_with_verified_tail_and_resume_only_missing_part() -> Result<()> {
    let first = vec![0x6b; PART_SIZE as usize];
    let tail = b"verified tail";
    let file = Fixture::new(&[&first, tail])?;
    let head_peer = listener().await?;
    let tail_peer = listener().await?;
    let (result, done) = file
        .run(2, &[&head_peer, &tail_peer], async |progress, pause| {
            // Send one fragment, keeping the first part incomplete. It must
            // affect the receive rate without advancing the durable offset.
            let mut held = file.slot(&head_peer, 0).await?;
            let request = frame(&mut held, 0x47).await?;
            assert_eq!(request[16..20], 0u32.to_le_bytes());
            let mut fragment = file.link.hash.to_vec();
            fragment.extend(0u32.to_le_bytes());
            fragment.extend(1024u32.to_le_bytes());
            fragment.extend_from_slice(&first[..1024]);
            send(&mut held, 0xe3, 0x46, &fragment).await?;
            while progress.received.load(Relaxed) == 0 {
                sleep(Duration::from_millis(5)).await;
            }
            assert!(!progress.verifying.load(Relaxed));
            assert_eq!(progress.received.load(Relaxed), 1024);
            assert_eq!(progress.done.load(Relaxed), 0);
            let _tail = file.upload(&tail_peer, 1, tail).await?;
            while progress.done.load(Relaxed) == 0 {
                sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(progress.done.load(Relaxed), tail.len() as u64);
            assert_eq!(progress.received.load(Relaxed), 1024 + tail.len() as u64);
            pause.send(true)?;
            assert!(recv(&mut held).await.is_err());
            Ok(())
        })
        .await?;
    assert!(!result?);
    assert_eq!(done, tail.len() as u64);
    let mut staged = fs::File::open(&file.part)?;
    staged.seek(SeekFrom::Start(PART_SIZE))?;
    let mut saved = Vec::new();
    staged.read_to_end(&mut saved)?;
    assert_eq!(saved, tail);
    drop(staged);

    // This server knows no source for the tail. A fresh control can only
    // succeed if the previous run retained the verified non-prefix bytes.
    let (result, done) = file
        .run(1, &[&head_peer], async |_, _| {
            file.upload(&head_peer, 0, &first).await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, file.link.size);
    let bytes = fs::read(&file.part)?;
    assert!(bytes.starts_with(&first));
    assert_eq!(&bytes[first.len()..], tail);
    Ok(())
}
