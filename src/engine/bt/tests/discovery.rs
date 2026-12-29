use super::*;

#[tokio::test]
async fn live_discovery_shows_connections_separately_from_handshakes_and_clears_on_pause()
-> Result<()> {
    use crate::model::{BtDiagnostics, TransferDiagnostics};
    use std::sync::atomic::Ordering::Relaxed;
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let mut job = Job::new(root.path(), request(root.path(), true)?, &[])?;
    job.set_status(Status::Active);
    let counters = Arc::<MetadataProgress>::default();
    counters.tried.store(5, Relaxed);
    counters.asked_again.store(1, Relaxed);
    counters.tcp.connected.store(4, Relaxed);
    counters.utp.connected.store(1, Relaxed);
    counters.connected.store(2, Relaxed);
    counters.from_trackers.store(9, Relaxed);
    counters.from_dht.store(3, Relaxed);
    job.lookup = Some(counters);
    job.live = Some(Live::Resolving(tokio::spawn(std::future::pending())));
    assert!(!job.poll(root.path(), &session).await?);
    assert_eq!(
        job.task.diagnostics,
        Some(TransferDiagnostics::Bt(BtDiagnostics {
            attempts: 6,
            handshakes: 2,
            tcp: 4,
            utp: 1,
            tracker_peers: 9,
            dht_peers: 3,
            ..Default::default()
        }))
    );
    assert!(
        serde_json::to_value(&job.task)?
            .get("diagnostics")
            .is_none()
    );
    job.stop(Some(&session)).await?;
    job.set_status(Status::Paused);
    assert_eq!(job.task.diagnostics, None);
    Ok(())
}
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    time::{sleep, timeout},
};

async fn session(root: &Path) -> Result<Arc<Session>> {
    Session::new_with_opts(
        root.to_owned(),
        SessionOptions {
            dht: None,
            disable_local_service_discovery: true,
            ..Default::default()
        },
    )
    .await
}

async fn base_handshake(stream: &mut TcpStream, split: bool) -> Result<()> {
    stream.set_nodelay(true)?;
    exchange_handshake(stream, split).await
}

async fn exchange_handshake(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    split: bool,
) -> Result<()> {
    let mut header = [0; 68];
    stream.read_exact(&mut header).await?;
    header[20..28].fill(0);
    header[25] = 0x10;
    header[48..].fill(0x42);
    if split {
        stream.write_all(&header[..21]).await?;
        sleep(Duration::from_millis(35)).await;
        stream.write_all(&header[21..]).await?;
    } else {
        stream.write_all(&header).await?;
    }
    Ok(())
}

async fn extension(stream: &mut (impl AsyncWrite + Unpin), id: u8, body: &str) -> Result<()> {
    stream.write_u32((body.len() + 2) as u32).await?;
    stream.write_all(&[20, id]).await?;
    stream.write_all(body.as_bytes()).await?;
    Ok(())
}

async fn hello(stream: &mut TcpStream, info: &[u8], split: bool) -> Result<()> {
    base_handshake(stream, split).await?;
    // This peer's send and receive extension numbers differ.
    let hello = format!("d1:md11:ut_metadatai7ee13:metadata_sizei{}ee", info.len());
    extension(stream, 0, &hello).await?;
    expect_request(stream, 0).await
}

async fn expect_request(stream: &mut (impl AsyncRead + Unpin), piece: usize) -> Result<()> {
    expect_request_id(stream, piece, 7).await
}

async fn expect_request_id(
    stream: &mut (impl AsyncRead + Unpin),
    piece: usize,
    id: u8,
) -> Result<()> {
    loop {
        let n = stream.read_u32().await? as usize;
        ensure!(n <= 4096);
        let mut msg = vec![0; n];
        stream.read_exact(&mut msg).await?;
        if msg.starts_with(&[20]) && msg.get(1) != Some(&0) {
            assert_eq!(msg.get(1), Some(&id));
            assert_eq!(
                &msg[2..],
                format!("d8:msg_typei0e5:piecei{piece}ee").as_bytes()
            );
            return Ok(());
        }
    }
}

/// The remote peer accepts exactly one outstanding request. The second
/// block therefore needs the peer's current extension map, not a queued ID.
async fn metadata_update_case(split: bool, update: &str, next_id: u8, unknown: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut bytes = torrent("a.txt");
    bytes.truncate(bytes.len() - 2);
    bytes.extend_from_slice(format!("7:x-extra{BLOCK}:").as_bytes());
    bytes.extend(std::iter::repeat_n(b'x', BLOCK));
    bytes.extend_from_slice(b"ee");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(session, source, vec![listener.local_addr()?], 3);
    let peer = async {
        let info = &bytes[7..bytes.len() - 1];
        let (mut socket, _) = listener.accept().await?;
        base_handshake(&mut socket, false).await?;
        if split {
            extension(&mut socket, 0, "d1:md11:ut_metadatai7ee4:reqqi1ee").await?;
            extension(
                &mut socket,
                0,
                &format!("d13:metadata_sizei{}ee", info.len()),
            )
            .await?;
        } else {
            let msg = format!(
                "d1:md11:ut_metadatai7ee13:metadata_sizei{}e4:reqqi1ee",
                info.len()
            );
            extension(&mut socket, 0, &msg).await?;
        }
        expect_request(&mut socket, 0).await?;
        assert!(
            timeout(Duration::from_millis(50), socket.peek(&mut [0; 1]))
                .await
                .is_err(),
            "a peer with reqq=1 received a second request too soon"
        );
        if unknown {
            extension(&mut socket, 3, "d8:msg_typei99e5:piecei4ee").await?;
            extension(&mut socket, 3, "d8:msg_typei42ee").await?;
        }
        if !update.is_empty() {
            extension(&mut socket, 0, update).await?;
        }
        send_block(&mut socket, info, 0).await?;
        expect_request_id(&mut socket, 1, next_id).await?;
        send_block(&mut socket, info, 1).await?;
        Ok::<_, anyhow::Error>(())
    };
    let (reply, ()) = timeout(Duration::from_secs(4), async {
        tokio::try_join!(lookup, peer)
    })
    .await??;
    assert_eq!(archived::info_only(&reply.torrent_bytes, &hash)?, bytes);
    Ok(())
}

#[tokio::test]
async fn metadata_updates_do_not_erase_the_id_on_a_pex_or_port_update() -> Result<()> {
    metadata_update_case(false, "d1:md6:ut_pexi2eee", 7, false).await?;
    metadata_update_case(false, "d1:pi6881ee", 7, false).await
}

#[tokio::test]
async fn metadata_updates_can_complete_the_first_announcement_and_remap_the_id() -> Result<()> {
    metadata_update_case(true, "d1:md11:ut_metadatai9eee", 9, false).await
}

#[tokio::test]
async fn metadata_updates_ignore_unrecognized_bep9_types_without_losing_the_next_block()
-> Result<()> {
    metadata_update_case(false, "", 7, true).await
}

#[tokio::test]
async fn metadata_updates_respect_an_explicit_disable() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = async {
        let result = resolve(session, source, vec![listener.local_addr()?], 4).await;
        ensure!(
            result.is_err(),
            "a disabled peer supplied a finished torrent"
        );
        Ok::<_, anyhow::Error>(())
    };
    let peer = async {
        let (mut socket, _) = listener.accept().await?;
        hello(&mut socket, &bytes[7..bytes.len() - 1], false).await?;
        extension(&mut socket, 0, "d1:md11:ut_metadatai0eee").await?;
        assert_eq!(socket.read(&mut [0; 1]).await?, 0);
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(2), async {
        tokio::try_join!(lookup, peer)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn a_known_metadata_message_without_a_piece_number_is_still_invalid() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let progress = Arc::<MetadataProgress>::default();
    let lookup = resolve_watched(
        session,
        source,
        vec![listener.local_addr()?],
        4,
        progress.clone(),
    );
    let peer = async {
        let (mut socket, _) = listener.accept().await?;
        hello(&mut socket, &bytes[7..bytes.len() - 1], false).await?;
        extension(&mut socket, 3, "d8:msg_typei1e10:total_sizei94ee").await?;
        Ok::<_, anyhow::Error>(socket)
    };
    let (result, held) =
        timeout(Duration::from_secs(2), async { tokio::join!(lookup, peer) }).await?;
    let _socket = held?;
    assert!(result.is_err());
    assert_eq!(
        progress.failed.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    Ok(())
}

async fn serve(mut stream: TcpStream, info: &[u8]) -> Result<()> {
    hello(&mut stream, info, true).await?;
    send_block(&mut stream, info, 0).await?;
    stream.shutdown().await?;
    Ok(())
}

async fn dual_session(root: &Path) -> Result<Arc<Session>> {
    let mut opts = session_options(false);
    opts.outbound_utp = true;
    Session::new_with_opts(root.to_owned(), opts).await
}

async fn close_after_tcp_accept(tcp: &TcpListener) -> Result<()> {
    let (mut socket, _) = tcp.accept().await?;
    let mut header = [0; 68];
    socket.read_exact(&mut header).await?;
    socket.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_fallback_uses_utp_after_tcp_accept_and_eof() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let root = tempfile::tempdir()?;
    let session = dual_session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let tcp = TcpListener::bind("127.0.0.1:0").await?;
    let addr = tcp.local_addr()?;
    let udp = librqbit_utp::UtpSocketUdp::new_udp(addr).await?;
    let manifest = torrent("good.txt");
    let hash = Metadata::parse(&manifest)?.hash;
    let magnet = format!("magnet:?xt=urn:btih:{hash}");
    let progress = Arc::<MetadataProgress>::default();
    let lookup = resolve_watched(
        session.clone(),
        magnet.clone(),
        vec![addr],
        7,
        progress.clone(),
    );
    let serve_utp = async || -> Result<_> {
        let info = &manifest[7..manifest.len() - 1];
        let mut socket = udp.accept().await?;
        exchange_handshake(&mut socket, false).await?;
        let msg = format!("d1:md11:ut_metadatai7ee13:metadata_sizei{}ee", info.len());
        extension(&mut socket, 0, &msg).await?;
        expect_request(&mut socket, 0).await?;
        send_block(&mut socket, info, 0).await?;
        // Keep the stream alive until the reader has verified the info hash.
        // A final flush waits for an extra transport ACK that can race with
        // the reader closing immediately after it receives the last block.
        Ok(socket)
    };
    let responder = async {
        close_after_tcp_accept(&tcp).await?;
        tokio::select! {
            good = serve_utp() => good,
            bad = tcp.accept() => {
                let _ = bad?;
                anyhow::bail!("a TCP handshake that just failed beat a working uTP peer again");
            }
        }
    };
    let (reply, _first) = timeout(Duration::from_secs(8), async {
        tokio::try_join!(lookup, responder)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(progress.tcp.connected.load(Relaxed), 1);
    assert_eq!(progress.utp.connected.load(Relaxed), 1);
    assert_eq!(progress.connected.load(Relaxed), 1);
    // The payload connection to this address must not lose the working route.
    let next = Arc::<MetadataProgress>::default();
    let second = resolve_watched(session, magnet, vec![addr], 5, next.clone());
    let (reply, _second) = timeout(Duration::from_secs(6), async {
        tokio::try_join!(second, serve_utp())
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(next.tcp.tried.load(Relaxed), 0);
    assert_eq!(next.utp.connected.load(Relaxed), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_fallback_returns_to_tcp_when_udp_is_silent() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let root = tempfile::tempdir()?;
    let session = dual_session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let tcp = TcpListener::bind("127.0.0.1:0").await?;
    let addr = tcp.local_addr()?;
    let udp = UdpSocket::bind(addr).await?;
    let manifest = torrent("test.txt");
    let hash = Metadata::parse(&manifest)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let progress = Arc::<MetadataProgress>::default();
    let lookup = resolve_watched(session, source, vec![addr], 6, progress.clone());
    let peer = async {
        close_after_tcp_accept(&tcp).await?;
        let (stream, _) = tcp.accept().await?;
        serve(stream, &manifest[7..manifest.len() - 1]).await
    };
    let (reply, ()) = timeout(Duration::from_secs(7), async {
        tokio::try_join!(lookup, peer)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(progress.utp.tried.load(Relaxed), 1);
    assert_eq!(progress.utp.connected.load(Relaxed), 0);
    assert!(udp.try_recv_from(&mut [0; 128]).is_ok());
    Ok(())
}

const BLOCK: usize = 16 * 1024;

async fn send_block(
    stream: &mut (impl AsyncWrite + Unpin),
    info: &[u8],
    piece: usize,
) -> Result<()> {
    let data = &info[piece * BLOCK..info.len().min((piece + 1) * BLOCK)];
    let reply = format!(
        "d8:msg_typei1e5:piecei{piece}e10:total_sizei{}ee",
        info.len()
    );
    let len = (2 + reply.len() + data.len()) as u32;
    let response = [
        len.to_be_bytes().as_slice(),
        &[20, 3],
        reply.as_bytes(),
        data,
    ]
    .concat();
    stream.write_all(&response).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_metadata_never_floods_a_peer_and_accepts_out_of_order_blocks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut bytes = torrent("a.txt");
    bytes.truncate(bytes.len() - 2);
    bytes.extend_from_slice(format!("7:x-extra{}:", 9 * BLOCK).as_bytes());
    bytes.extend(std::iter::repeat_n(b'x', 9 * BLOCK));
    bytes.extend_from_slice(b"ee");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(session.clone(), source, vec![listener.local_addr()?], 5);
    let server = async {
        let info = &bytes[7..bytes.len() - 1];
        assert_eq!(info.len().div_ceil(BLOCK), 10);
        let (mut stream, _) = listener.accept().await?;
        hello(&mut stream, info, false).await?;
        for piece in 1..8 {
            expect_request(&mut stream, piece).await?;
        }
        assert!(
            timeout(Duration::from_millis(100), stream.read_u32())
                .await
                .is_err()
        );
        send_block(&mut stream, info, 7).await?;
        expect_request(&mut stream, 8).await?;
        send_block(&mut stream, info, 6).await?;
        expect_request(&mut stream, 9).await?;
        for piece in [9, 8, 5, 4, 3, 2, 1, 0] {
            send_block(&mut stream, info, piece).await?;
        }
        stream.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let (reply, ()) = timeout(Duration::from_secs(6), async {
        tokio::try_join!(lookup, server)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(archived::info_only(&reply.torrent_bytes, &hash)?, bytes);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fragmented_handshake_and_final_eof_keep_verified_source_first() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let slow = TcpListener::bind("127.0.0.1:0").await?;
    let healthy = TcpListener::bind("127.0.0.1:0").await?;
    let first = slow.local_addr()?;
    let second = healthy.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(session.clone(), source, vec![first, second], 5);
    let server = async {
        let (_idle, _) = slow.accept().await?;
        let (stream, _) = healthy.accept().await?;
        serve(stream, &bytes[7..bytes.len() - 1]).await
    };
    let start = Instant::now();
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(lookup, server)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(reply.seen_peers.first(), Some(&second));
    assert!(reply.seen_peers.contains(&first));
    eprintln!(
        "BT split handshake, silent peer and immediate EOF in {:?}",
        start.elapsed()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magnet_timeout_distinguishes_a_rejecting_peer_from_a_silent_peer() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let first = TcpListener::bind("127.0.0.1:0").await?;
    let second = TcpListener::bind("127.0.0.1:0").await?;
    let bytes = torrent("fixture.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(
        session,
        source,
        vec![first.local_addr()?, second.local_addr()?],
        1,
    );
    let peer = async {
        let info = &bytes[7..bytes.len() - 1];
        let (mut a, _) = first.accept().await?;
        let (mut b, _) = second.accept().await?;
        hello(&mut a, info, false).await?;
        hello(&mut b, info, false).await?;
        extension(&mut a, 3, "d8:msg_typei2e5:piecei0ee").await?;
        Ok::<_, anyhow::Error>((a, b))
    };
    let (result, held) =
        timeout(Duration::from_secs(3), async { tokio::join!(lookup, peer) }).await?;
    let _sockets = held?;
    let error = result
        .err()
        .context("incomplete torrent accepted")?
        .to_string();
    assert!(
        error.contains("握手 2 次") && error.contains("未提供有效种子信息 1"),
        "{error}"
    );
    assert!(
        !error.contains("127.0.0.1") && !error.contains("fixture.txt") && !error.contains(&hash)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bt_failure_shows_early_hangup_and_distinguishes_tcp_from_bt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let closes = TcpListener::bind("127.0.0.1:0").await?;
    let holds = TcpListener::bind("127.0.0.1:0").await?;
    let hash = Metadata::parse(&torrent("demo.iso"))?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(
        session,
        source,
        vec![closes.local_addr()?, holds.local_addr()?],
        3,
    );
    let peer = async {
        let (other, _) = holds.accept().await?;
        close_after_tcp_accept(&closes).await?;
        close_after_tcp_accept(&closes).await?;
        Ok::<_, anyhow::Error>(other)
    };
    let (result, server) =
        timeout(Duration::from_secs(5), async { tokio::join!(lookup, peer) }).await?;
    let _open = server?;
    let err = result
        .err()
        .context("accepted without any BT handshake")?
        .to_string();
    assert!(
        err.contains("握手前断开 1") && err.contains("TCP 接通 2") && err.contains("握手 0 次"),
        "{err}"
    );
    assert!(!err.contains(&hash) && !err.contains("127.0.0.1") && !err.contains("demo.iso"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magnet_timeout_after_handshake_distinguishes_missing_metadata() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let manifest = torrent("a.txt");
    let hash = Metadata::parse(&manifest)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = resolve(session, source, vec![listener.local_addr()?], 1);
    let remote = async {
        let (mut peer, _) = listener.accept().await?;
        hello(&mut peer, &manifest[7..manifest.len() - 1], false).await?;
        Ok::<_, anyhow::Error>(peer)
    };
    let (result, remote) = tokio::join!(lookup, remote);
    let _peer = remote?;
    let Err(error) = result else {
        anyhow::bail!("incomplete manifest was accepted")
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("1 秒") && text.contains("握手") && text.contains("种子信息"),
        "{text}"
    );
    assert!(text.contains("尝试 1") && text.contains("握手 1"), "{text}");
    assert!(!text.contains("deadline") && !text.contains("127.0.0.1") && !text.contains(&hash));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_trackers_for_one_lookup_cannot_announce_its_hash() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let tracker = UdpSocket::bind("127.0.0.1:0").await?;
    let hash = Metadata::parse(&torrent("a.txt"))?.hash;
    let source = format!(
        "magnet:?xt=urn:btih:{hash}&tr=udp://{}/announce",
        tracker.local_addr()?
    );
    let mut packet = [0; 512];
    let query = session.add_torrent(
        AddTorrent::from_url(source),
        Some(AddTorrentOptions {
            disable_trackers: true,
            list_only: true,
            ..Default::default()
        }),
    );
    tokio::select! {
        result = query => ensure!(result.is_err(), "no discovery provider available"),
        _ = tracker.recv_from(&mut packet) => anyhow::bail!("disabled tracker was contacted"),
        _ = tokio::time::sleep(Duration::from_secs(3)) => anyhow::bail!("disabled lookup remained active"),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magnet_without_metadata_requests_seeds_from_a_loopback_tracker() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let tracker = UdpSocket::bind("127.0.0.1:0").await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let peer = listener.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    // No public additions, DHT or preselected peers. Only the tracker knows the seed.
    let source = format!(
        "magnet:?xt=urn:btih:{hash}&tr=udp://{}/announce",
        tracker.local_addr()?
    );
    let query = session.add_torrent(
        AddTorrent::from_url(source),
        Some(AddTorrentOptions {
            list_only: true,
            disable_trackers: false,
            ..Default::default()
        }),
    );
    let server = async {
        // BEP 15 connect, then announce. Echo the transaction IDs in both replies.
        let mut packet = [0_u8; 512];
        let (n, from) = tracker.recv_from(&mut packet).await?;
        ensure!(from.ip().is_loopback() && n >= 16);
        assert_eq!(&packet[8..12], &0_u32.to_be_bytes());
        let connection = 1234_u64.to_be_bytes();
        let connected = [&packet[8..16], &connection].concat();
        tracker.send_to(&connected, from).await?;
        let (n, sender) = tracker.recv_from(&mut packet).await?;
        ensure!(sender == from && n >= 98);
        assert_eq!(&packet[..8], &connection);
        assert_eq!(&packet[8..12], &1_u32.to_be_bytes());
        let left = u64::from_be_bytes(packet[64..72].try_into()?);
        ensure!(left > 0, "an unresolved magnet announced itself as a seed");
        let reply = [
            &packet[8..16],
            &3600_u32.to_be_bytes(),
            &0_u32.to_be_bytes(),
            &1_u32.to_be_bytes(),
            &[127, 0, 0, 1],
            &peer.port().to_be_bytes(),
        ]
        .concat();
        tracker.send_to(&reply, from).await?;
        let (stream, _) = listener.accept().await?;
        serve(stream, &bytes[7..bytes.len() - 1]).await
    };
    let (reply, ()) = timeout(Duration::from_secs(6), async {
        tokio::try_join!(resolve_metadata(query, 5), server)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(reply.seen_peers, [peer]);
    assert_eq!(session.with_torrents(|t| t.count()), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eof_during_metadata_response_retries_the_peer() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let peer = listener.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let server = async {
        let info = &bytes[7..bytes.len() - 1];
        let (mut interrupted, _) = listener.accept().await?;
        hello(&mut interrupted, info, false).await?;
        // The socket closes halfway through the response length prefix.
        interrupted.write_all(&[0, 0]).await?;
        interrupted.shutdown().await?;
        let (fresh, _) = listener.accept().await?;
        serve(fresh, info).await
    };
    let (reply, ()) = timeout(Duration::from_secs(6), async {
        tokio::try_join!(resolve(session, source, vec![peer], 5), server)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(reply.seen_peers, [peer]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_metadata_eof_exhausts_one_retry_before_the_deadline() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let peer = listener.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let query = async {
        ensure!(
            resolve(session, source, vec![peer, peer], 10)
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    };
    let server = async {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await?;
            hello(&mut stream, &bytes[7..bytes.len() - 1], false).await?;
            stream.shutdown().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    // Zero retries leave the second accept pending. A third attempt stalls in
    // the listener backlog and would outlast this shorter test deadline.
    timeout(Duration::from_secs(4), async {
        tokio::try_join!(query, server)
    })
    .await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_metadata_rejection_ends_lookup_without_a_transport_retry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let peer = listener.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let lookup = async {
        ensure!(resolve(session, source, vec![peer], 10).await.is_err());
        Ok::<_, anyhow::Error>(())
    };
    let server = async {
        let (mut stream, _) = listener.accept().await?;
        hello(&mut stream, &bytes[7..bytes.len() - 1], false).await?;
        let reject = b"\x14\x03d8:msg_typei2e5:piecei0ee";
        stream.write_u32(reject.len() as u32).await?;
        stream.write_all(reject).await?;
        Ok::<_, anyhow::Error>(stream)
    };
    // Keep the socket open: neither a read timeout nor an unserved retry can
    // finish before this deadline. A BEP 9 rejection must release it promptly.
    let ((), _open) = timeout(Duration::from_secs(4), async {
        tokio::try_join!(lookup, server)
    })
    .await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keepalives_without_metadata_release_the_slot_and_allow_one_retry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let session = session(root.path()).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let bytes = torrent("a.txt");
    let hash = Metadata::parse(&bytes)?.hash;
    let source = format!("magnet:?xt=urn:btih:{hash}");
    let query = session.add_torrent(
        AddTorrent::from_url(source),
        Some(AddTorrentOptions {
            list_only: true,
            disable_trackers: true,
            initial_peers: Some(vec![addr, addr]),
            peer_opts: Some(librqbit::PeerConnectionOptions {
                read_write_timeout: Some(Duration::from_millis(450)),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let server = async {
        let info = &bytes[7..bytes.len() - 1];
        let (mut stalled, _) = listener.accept().await?;
        hello(&mut stalled, info, false).await?;
        let accepted = listener.accept();
        tokio::pin!(accepted);
        let fresh = loop {
            tokio::select! {
                result = &mut accepted => break result?.0,
                _ = sleep(Duration::from_millis(50)) => {
                    let _ = stalled.write_u32(0).await;
                }
            }
        };
        serve(fresh, info).await
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(resolve_metadata(query, 5), server)
    })
    .await??;
    assert_eq!(reply.info_hash.as_string(), hash);
    assert_eq!(reply.seen_peers, [addr]);
    Ok(())
}
