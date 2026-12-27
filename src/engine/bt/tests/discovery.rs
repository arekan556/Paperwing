use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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

async fn hello(stream: &mut TcpStream, info: &[u8], split: bool) -> Result<()> {
    let mut header = [0; 68];
    stream.read_exact(&mut header).await?;
    header[20..28].fill(0);
    header[25] = 0x10;
    header[48..].fill(0x42);
    stream.set_nodelay(true)?;
    if split {
        stream.write_all(&header[..21]).await?;
        sleep(Duration::from_millis(35)).await;
        stream.write_all(&header[21..]).await?;
    } else {
        stream.write_all(&header).await?;
    }
    // This peer's send and receive extension numbers differ.
    let hello = format!("d1:md11:ut_metadatai7ee13:metadata_sizei{}ee", info.len());
    stream.write_u32((hello.len() + 2) as u32).await?;
    stream.write_all(&[20, 0]).await?;
    stream.write_all(hello.as_bytes()).await?;
    expect_request(stream, 0).await
}

async fn expect_request(stream: &mut TcpStream, piece: usize) -> Result<()> {
    loop {
        let n = stream.read_u32().await? as usize;
        ensure!(n <= 4096);
        let mut msg = vec![0; n];
        stream.read_exact(&mut msg).await?;
        if msg.starts_with(&[20, 7]) {
            assert_eq!(
                &msg[2..],
                format!("d8:msg_typei0e5:piecei{piece}ee").as_bytes()
            );
            return Ok(());
        }
    }
}

async fn serve(mut stream: TcpStream, info: &[u8]) -> Result<()> {
    hello(&mut stream, info, true).await?;
    send_block(&mut stream, info, 0).await?;
    stream.shutdown().await?;
    Ok(())
}

const BLOCK: usize = 16 * 1024;

async fn send_block(stream: &mut TcpStream, info: &[u8], piece: usize) -> Result<()> {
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
