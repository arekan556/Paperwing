//! Opt-in end-to-end measurement with one known loopback peer.
use super::*;
use bytes::{Buf, BufMut};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const BLOCK: usize = 16 * 1024;
const PIECE: usize = 16 * BLOCK;
const PIECES: usize = 64;

/// Explicit opt-in only. No payload is shared or retained. The rate limiter
/// reserves every outbound request before it is sent, including retries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit authorization for a limited magnet file transfer"]
async fn authorized_magnet_disk_sample() -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mode = std::env::var("PF_QA_DISK_SAMPLE")?;
    ensure!(matches!(mode.as_str(), "1" | "preview" | "cached"));
    let preview = mode == "preview";
    let cached = mode == "cached";
    let source = std::env::var("PF_QA_PUBLIC_MAGNET")?;
    let expected: u64 = std::env::var("PF_QA_EXPECT_BYTES")?.parse()?;
    ensure!(expected >= 256 * 1024 * 1024);
    let root = tempfile::tempdir()?;
    let bt = root.path().join("bt");
    fs::create_dir(&bt)?;
    let start = Instant::now();
    let mut input = Submission {
        source,
        directory: root.path().join("downloads"),
        filename: None,
        files: None,
        paused: false,
    };
    if preview {
        let profile = root.path().to_owned();
        let source = input.source.clone();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let files = tokio::task::spawn_blocking(move || {
            inspect_magnet(profile, source, Default::default(), cancel)
        })
        .await??;
        ensure!(files.len() == 1 && files[0].0 == 0 && files[0].2 == expected && files[0].3);
        input.files = Some(vec![0]);
        input.source = selected_source(&input.source, &[0])?;
        ensure!(!input.directory.exists());
        eprintln!(
            "DISK preview files={} verified={expected} elapsed={:?}",
            files.len(),
            start.elapsed()
        );
    }
    let mut job = Job::new(&bt, input, &[])?;
    if cached {
        // Replay a verified, offline recovery followed by the user's resume.
        // No previous peer sockets or cached addresses are available.
        let info = PathBuf::from(
            std::env::var_os("PF_QA_CACHED_INFO").context("missing public metadata")?,
        );
        let (bytes, meta) = archived::checked(&info, &job.hash)?;
        ensure!(!meta.restrict_trackers && meta.selected_size(None)? == expected);
        ensure!(meta.selected_entries(None).count() == 1 && job.files.is_none());
        job.set_status(Status::Error);
        job.task.error = format!("{METADATA_TIMEOUT}180 秒）");
        persist(&cache(&bt, &job.task.gid), &bytes)?;
        let mut queue = Queue::load(bt.clone(), Settings::default())?;
        queue.jobs.push(job);
        queue.save()?;
        drop(queue);
        let mut restored = Queue::load(bt.clone(), Settings::default())?;
        job = restored.jobs.pop().context("missing restored job")?;
        ensure!(job.task.status == Status::Paused && job.task.total == expected);
        ensure!(job.folder.is_none() && restored.session.is_none());
        eprintln!(
            "DISK recovered paused verified={expected} elapsed={:?}",
            start.elapsed()
        );
    }
    let mut options = session_options(true);
    options.ratelimits.download_bps = NonZeroU32::new(1_048_576);
    ensure!(
        options.disable_upload
            && options.listen.is_none()
            && options.disable_local_service_discovery
    );
    let session = Session::new_with_opts(root.path().to_path_buf(), options).await?;
    let _stop = session.cancellation_token().clone().drop_guard();
    let dictionary = if preview || cached {
        ensure!(job.task.total == expected && (cached || job.files == Some(vec![0])));
        let bytes = fs::read(cache(&bt, &job.task.gid))?;
        let raw = librqbit::torrent_from_bytes(&bytes)?;
        ensure!(!raw.info.data.private && raw.info_hash.as_string() == job.hash);
        job.begin(&bt, &session, 120, true).await?;
        ensure!(matches!(job.live, Some(Live::Downloading(_))));
        bytes
    } else {
        let url = crate::engine::magnet_sources::supplement(&job.task.source);
        let query = session.add_torrent(
            AddTorrent::from_url(url),
            Some(AddTorrentOptions {
                list_only: true,
                peer_opts: Some(librqbit::PeerConnectionOptions {
                    connect_timeout: Some(Duration::from_secs(4)),
                    read_write_timeout: Some(Duration::from_secs(6)),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        );
        let info = resolve_metadata(query, 120).await?;
        ensure!(info.info_hash.as_string() == job.hash && !info.info.info().private);
        ensure!(
            info.info.iter_file_details().count() == 1
                && info.info.lengths().total_length() == expected
        );
        let dictionary = archived::info_only(&info.torrent_bytes, &job.hash)?;
        let selected = Metadata::parse(&dictionary)?;
        ensure!(selected.selected_size(None)? == expected);
        eprintln!(
            "DISK sample verified metadata {:?}, peers={}, bytes={expected}",
            start.elapsed(),
            info.seen_peers.len()
        );
        job.set_status(Status::Active);
        job.live = Some(Live::Resolving(tokio::spawn(async move { Ok(info) })));
        dictionary
    };
    let (duration, target) = match mode.as_str() {
        "preview" => (17, 16),
        "cached" => (16, 6),
        _ => (62, 60),
    };
    let outcome = tokio::time::timeout(Duration::from_secs(duration), async {
        loop {
            job.poll(&bt, &session).await?;
            ensure!(session.stats_snapshot().counters.uploaded_bytes == 0);
            if job.task.done >= target * 1024 * 1024 {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await;
    job.stop(Some(&session)).await?;
    session.stop().await;
    let stats = session.stats_snapshot();
    eprintln!(
        "DISK elapsed={:?} received={} verified={} uploaded={}",
        start.elapsed(),
        stats.counters.fetched_bytes,
        job.task.done,
        stats.counters.uploaded_bytes
    );
    if let Ok(result) = outcome {
        result?;
    }
    ensure!(
        stats.counters.uploaded_bytes == 0
            && stats.counters.fetched_bytes <= (duration + 2) * 1024 * 1024
    );
    ensure!(job.task.done > 0 && job.task.path.starts_with(root.path()));
    let raw = librqbit::torrent_from_bytes(&dictionary)?;
    let pieces = &raw.info.data;
    let mut saved = fs::File::open(&job.task.path)?;
    let size = u64::from(pieces.piece_length);
    ensure!((1..=16 * 1024 * 1024).contains(&size));
    let mut buf = vec![0u8; size as usize];
    let mut checked = 0;
    let count = expected.div_ceil(size);
    for index in std::iter::once(count - 1).chain(0..(count - 1).min(256)) {
        let offset = index * size;
        let slice = &mut buf[..(expected - offset).min(size) as usize];
        saved.seek(SeekFrom::Start(offset))?;
        saved.read_exact(slice)?;
        if pieces.get_hash(index as u32) == Some(digest(&SHA1_FOR_LEGACY_USE_ONLY, slice).as_ref())
        {
            checked += slice.len();
        }
    }
    eprintln!("DISK verified_again={checked}");
    ensure!(checked > 0);
    drop(saved);
    drop(job);
    drop(session);
    root.close()?;
    Ok(())
}

/// Never run a public lookup as part of the normal/local test suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires a user-authorized public magnet; metadata only"]
async fn authorized_information_only_magnet() -> Result<()> {
    let Ok(original) = std::env::var("PF_QA_PUBLIC_MAGNET") else {
        return Ok(());
    };
    let expected = metadata::magnet(&original)?.0;
    let url = crate::engine::magnet_sources::supplement(&original);
    let count = url::Url::parse(&url)?
        .query_pairs()
        .filter(|(k, _)| k == "tr")
        .count();
    let root = tempfile::tempdir()?;
    let session = Session::new_with_opts(root.path().to_path_buf(), session_options(true)).await?;
    let start = Instant::now();
    let counts = Arc::<MetadataProgress>::default();
    let future = session.add_torrent(
        AddTorrent::from_url(url),
        Some(AddTorrentOptions {
            list_only: true,
            disable_trackers: false,
            initial_peers: Some(vec![]),
            metadata_progress: Some(counts.clone()),
            peer_opts: Some(librqbit::PeerConnectionOptions {
                connect_timeout: Some(Duration::from_secs(4)),
                read_write_timeout: Some(Duration::from_secs(6)),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let lookup = resolve_metadata(future, 180);
    tokio::pin!(lookup);
    let outcome = loop {
        use std::sync::atomic::Ordering::Relaxed;
        let done = tokio::select! {
            result = &mut lookup => Some(result),
            _ = tokio::time::sleep(Duration::from_secs(15)) => None,
        };
        let failures: Vec<_> = librqbit::PeerFailure::ALL
            .into_iter()
            .map(|kind| (kind, counts.failed_for(kind)))
            .filter(|(_, n)| *n > 0)
            .collect();
        eprintln!(
            "LOOKUP elapsed={:?} trackers={:?} from_tracker={} from_dht={} tried={} handshake={} TCP={}/{} uTP={}/{} failures={failures:?}",
            start.elapsed(),
            counts.trackers(),
            counts.from_trackers.load(Relaxed),
            counts.from_dht.load(Relaxed),
            counts.tried.load(Relaxed),
            counts.connected.load(Relaxed),
            counts.tcp.connected.load(Relaxed),
            counts.tcp.tried.load(Relaxed),
            counts.utp.connected.load(Relaxed),
            counts.utp.tried.load(Relaxed)
        );
        if let Some(result) = done {
            break result;
        }
    };
    let nodes = session
        .get_dht()
        .map(|dht| dht.responsive_nodes().len())
        .unwrap_or_default();
    session.cancellation_token().cancel();
    ensure!(session.with_torrents(|all| all.count()) == 0);
    ensure!(std::fs::read_dir(root.path())?.next().is_none());
    eprintln!(
        "PUBLIC BT metadata-only elapsed={:?} trackers={count} responsive_dht_nodes={nodes}, no file tasks",
        start.elapsed()
    );
    let reply = outcome?;
    ensure!(reply.info_hash.as_string() == expected);
    let meta = Metadata::parse(&reply.torrent_bytes)?;
    if let Some(path) = std::env::var_os("PF_QA_SAVE_PUBLIC_INFO") {
        ensure!(!reply.info.info().private && meta.hash == expected);
        let info = archived::info_only(&reply.torrent_bytes, &expected)?;
        let mut file = fs::File::create_new(path)?;
        file.write_all(&info)?;
        file.sync_all()?;
    }
    eprintln!(
        "PUBLIC BT verified_hash=true bytes={} peers_seen={}",
        meta.selected_size(None)?,
        reply.seen_peers.len()
    );
    Ok(())
}

fn fixture() -> (Vec<u8>, Vec<u8>) {
    let mut data = vec![0; PIECES * PIECE];
    // Distinct blocks expose incorrect ordering even across piece boundaries.
    for (i, block) in data.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
        block.fill((i % 251 + 1) as u8);
        block[..4].copy_from_slice(&(i as u32).to_be_bytes());
    }
    let mut torrent = format!(
        "d4:infod6:lengthi{}e4:name9:bench.bin12:piece lengthi{PIECE}e6:pieces{}:",
        data.len(),
        PIECES * 20
    )
    .into_bytes();
    for piece in data.as_chunks::<PIECE>().0 {
        torrent.extend_from_slice(digest(&SHA1_FOR_LEGACY_USE_ONLY, piece).as_ref());
    }
    torrent.extend_from_slice(b"ee");
    (torrent, data)
}

async fn handshake(listener: &TcpListener, extensions: bool) -> Result<TcpStream> {
    let (mut stream, _) = listener.accept().await?;
    stream.set_nodelay(true)?;
    let mut hello = [0u8; 68];
    stream.read_exact(&mut hello).await?;
    ensure!(&hello[..20] == b"\x13BitTorrent protocol");
    hello[20..28].fill(0);
    if extensions {
        hello[25] = 0x10;
    }
    hello[48..].fill(0x42);
    stream.write_all(&hello).await?;
    Ok(stream)
}

async fn message(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let n = stream.read_u32().await? as usize;
    ensure!(n <= 4096, "unexpected peer message length {n}");
    let mut msg = vec![0; n];
    stream.read_exact(&mut msg).await?;
    Ok(msg)
}

async fn seed(listener: TcpListener, torrent: &[u8], data: &[u8]) -> Result<()> {
    // BEP 9 serves just the info dictionary. It fits in one metadata block.
    let info = &torrent[7..torrent.len() - 1];
    ensure!(info.len() <= BLOCK);
    let mut discovery = handshake(&listener, true).await?;
    let hello = format!("d1:md11:ut_metadatai3ee13:metadata_sizei{}ee", info.len());
    discovery.write_u32(hello.len() as u32 + 2).await?;
    discovery.write_all(&[20, 0]).await?;
    discovery.write_all(hello.as_bytes()).await?;
    while !message(&mut discovery).await?.starts_with(&[20, 3]) {}
    let reply = format!("d8:msg_typei1e5:piecei0e10:total_sizei{}ee", info.len());
    discovery
        .write_u32((reply.len() + 2 + info.len()) as u32)
        .await?;
    discovery.write_all(&[20, 3]).await?;
    discovery.write_all(reply.as_bytes()).await?;
    discovery.write_all(info).await?;

    // The download reconnects using only the peer returned by discovery.
    let mut stream = handshake(&listener, false).await?;
    stream.write_u32((1 + PIECES / 8) as u32).await?;
    stream.write_u8(5).await?;
    stream.write_all(&[0xff; PIECES / 8]).await?;
    stream.write_all(&[0, 0, 0, 1, 1]).await?; // Unchoke.
    let mut response = Vec::with_capacity(BLOCK + 13);
    let mut sent = 0;
    while sent < data.len() {
        let msg = message(&mut stream).await?;
        if msg.first() != Some(&6) {
            continue;
        }
        ensure!(msg.len() == 13);
        let mut request = &msg[1..];
        let piece = request.get_u32() as usize;
        let begin = request.get_u32() as usize;
        let len = request.get_u32() as usize;
        ensure!(piece < PIECES && len == BLOCK && begin <= PIECE - BLOCK);
        let offset = piece * PIECE + begin;
        response.clear();
        response.put_u32((9 + len) as u32);
        response.put_u8(7);
        response.extend_from_slice(&msg[1..9]);
        response.extend_from_slice(&data[offset..offset + len]);
        stream.write_all(&response).await?;
        sent += len;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "local throughput measurement"]
async fn loopback_magnet_throughput() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (torrent, data) = fixture();
    let hash = Metadata::parse(&torrent)?.hash;
    let input = Submission {
        source: format!("magnet:?xt=urn:btih:{hash}"),
        directory: root.path().join("downloads"),
        filename: None,
        files: None,
        paused: false,
    };
    let mut job = Job::new(root.path(), input, &[])?;
    let session = Session::new_with_opts(root.path().to_owned(), session_options(false)).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let download = async {
        job.set_status(Status::Active);
        let lookup = resolve(session.clone(), job.task.source.clone(), vec![addr], 30);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let start = Instant::now();
        job.live = Some(Live::Resolving(tokio::spawn(async move {
            let result = lookup.await;
            let _ = tx.send(Instant::now());
            result
        })));
        let resolved = rx.await?;
        // The timestamp may precede JoinHandle::is_finished by one scheduling turn.
        while !job.poll(root.path(), &session).await? {
            tokio::task::yield_now().await;
        }
        let Some(Live::Downloading(handle)) = &job.live else {
            anyhow::bail!("magnet did not start a download");
        };
        handle.wait_until_completed().await?;
        let verified = Instant::now();
        job.poll(root.path(), &session).await?;
        Ok::<_, anyhow::Error>((resolved - start, verified - resolved))
    };
    let outcome = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::try_join!(download, seed(listener, &torrent, &data))
    })
    .await;
    session.cancellation_token().cancel();
    let ((metadata, transfer), ()) = outcome.context("loopback transfer timed out")??;
    assert_eq!(job.task.status, Status::Complete);
    assert_eq!(job.task.total, data.len() as u64);
    assert_eq!(job.task.done, job.task.total);
    assert_eq!(session.with_torrents(|jobs| jobs.count()), 0);
    assert_eq!(
        Metadata::parse(&fs::read(cache(root.path(), &job.task.gid))?)?.hash,
        hash
    );
    ensure!(fs::read(&job.task.path)? == data, "downloaded bytes differ");
    let mib = data.len() as f64 / 1048576.;
    eprintln!(
        "BT loopback: {mib:.2} MiB, metadata {metadata:?}, download incl. setup and verification {transfer:?}, {:.2} MiB/s",
        mib / transfer.as_secs_f64()
    );
    Ok(())
}
