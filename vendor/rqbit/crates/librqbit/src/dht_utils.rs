// Modified for Peregrine Falcon. See ../../../PEREGRINE.md.
use std::{
    collections::{HashMap, HashSet},
    io::ErrorKind,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::Context;
use buffers::ByteBufOwned;
use futures::{Stream, StreamExt, stream::FuturesUnordered};
use librqbit_core::torrent_metainfo::TorrentMetaV1Info;
use parking_lot::Mutex;
use tracing::{Instrument, debug, debug_span};

use crate::{
    Error,
    peer_connection::PeerConnectionOptions,
    peer_info_reader,
    spawn_utils::BlockingSpawner,
    stream_connect::{ConnectStep, ConnectionKind, StreamConnector},
};
use librqbit_core::hash_id::Id20;

/// How a magnet's metadata lookup is going (`AddTorrentOptions::metadata_progress`), for a client
/// that shows the wait: where peers came from, how many were asked, and how many answered. Every
/// count only grows.
#[derive(Debug, Default)]
pub struct MetadataProgress {
    /// Peer addresses the DHT gave (repeats included); with a `SessionOptions::peer_filter`,
    /// the ones it let through.
    pub from_dht: AtomicUsize,
    /// Peer addresses the trackers gave (repeats included); with a filter, the ones it let
    /// through.
    pub from_trackers: AtomicUsize,
    /// Peer addresses local service discovery gave (repeats included).
    pub from_lsd: AtomicUsize,
    /// Different peers asked for the metadata (the initial peers included).
    pub peers: AtomicUsize,
    /// Peers that answered the BitTorrent handshake.
    pub connected: AtomicUsize,
    /// Peers given up on: unreachable, closed the connection, or had no metadata to give.
    pub failed: AtomicUsize,
    /// Peers whose turn came: the others of `peers` still wait for one.
    pub tried: AtomicUsize,
    /// Peers that failed asked once more after the network changed; those tries are in
    /// `connected` when answered, and in no other count.
    pub asked_again: AtomicUsize,
    /// Peers tried and connected over each transport. Most are tried over TCP and, when that
    /// fails or takes a second, over uTP too. Through a proxy only `proxy` counts.
    pub tcp: TransportCounts,
    pub utp: TransportCounts,
    pub proxy: TransportCounts,
    failures: [AtomicUsize; PeerFailure::ALL.len()],
    /// Each tracker that ended an announce: whether it ever answered one.
    trackers: Mutex<HashMap<url::Url, bool>>,
}

/// Peers tried and connected over one transport.
#[derive(Debug, Default)]
pub struct TransportCounts {
    pub tried: AtomicUsize,
    pub connected: AtomicUsize,
}

/// Why a peer asked for a magnet's metadata was given up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerFailure {
    /// It refused the connection.
    Refused,
    /// Nothing came back within the connect timeout.
    NoAnswer,
    /// No way to its address from this computer.
    Unreachable,
    /// This computer refused to let the connection out.
    Blocked,
    /// The proxy didn't make the connection.
    Proxy,
    /// Connected, but it doesn't take the encryption required.
    Encryption,
    /// Connected, then it closed the connection before its handshake.
    HungUp,
    /// Connected, then nothing more came within the read timeout.
    Silent,
    /// Its handshake was for another torrent, or it is this very client.
    WrongTorrent,
    /// It has no metadata to give, or gave wrong metadata.
    NoMetadata,
    /// It closed the connection after its handshake, before the metadata was whole.
    Closed,
    Other,
}

impl PeerFailure {
    pub const ALL: [PeerFailure; 12] = [
        PeerFailure::Refused,
        PeerFailure::NoAnswer,
        PeerFailure::Unreachable,
        PeerFailure::Blocked,
        PeerFailure::Proxy,
        PeerFailure::Encryption,
        PeerFailure::HungUp,
        PeerFailure::Silent,
        PeerFailure::WrongTorrent,
        PeerFailure::NoMetadata,
        PeerFailure::Closed,
        PeerFailure::Other,
    ];
}

impl MetadataProgress {
    pub(crate) fn add(counter: &AtomicUsize) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// How many peers were given up on for `why`. Together they are `failed`.
    pub fn failed_for(&self, why: PeerFailure) -> usize {
        self.failures[why as usize].load(Ordering::Relaxed)
    }

    /// Trackers that answered at least once, and those that only failed so far. The others asked
    /// haven't ended their first announce.
    pub fn trackers(&self) -> (usize, usize) {
        let t = self.trackers.lock();
        let answered = t.values().filter(|a| **a).count();
        (answered, t.len() - answered)
    }

    pub(crate) fn on_tracker(&self, tracker: &url::Url, answered: bool) {
        *self.trackers.lock().entry(tracker.clone()).or_default() |= answered;
    }
}

/// How far a peer's connection got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Connecting,
    Connected,
    Handshaken,
}

#[derive(Debug)]
struct TryState {
    stage: Stage,
    handshaken: bool,
    /// Each transport counted once a peer, though a peer that hangs up on the encrypted
    /// handshake is connected to twice.
    tried: [bool; 3],
    connected: [bool; 3],
    /// Why a transport failed: TCP's reason is kept over uTP's, as most peers take TCP, and a
    /// refusal must not read as "no answer" because uTP waited until the timeout.
    connect_failure: Option<(ConnectionKind, PeerFailure)>,
    failure: Option<PeerFailure>,
}

/// One peer asked for the metadata, counted into the lookup's progress.
#[derive(Debug)]
pub(crate) struct PeerTry {
    progress: Arc<MetadataProgress>,
    /// Asked before (after a network change): only its answer is counted.
    again: bool,
    state: Mutex<TryState>,
}

impl PeerTry {
    fn new(progress: Arc<MetadataProgress>, again: bool) -> Self {
        MetadataProgress::add(if again {
            &progress.asked_again
        } else {
            &progress.tried
        });
        Self {
            progress,
            again,
            state: Mutex::new(TryState {
                stage: Stage::Connecting,
                handshaken: false,
                tried: [false; 3],
                connected: [false; 3],
                connect_failure: None,
                failure: None,
            }),
        }
    }

    pub(crate) fn on_connect_step(&self, kind: ConnectionKind, step: ConnectStep) {
        let (at, counts) = match kind {
            ConnectionKind::Tcp => (0, &self.progress.tcp),
            ConnectionKind::Utp => (1, &self.progress.utp),
            ConnectionKind::Socks => (2, &self.progress.proxy),
        };
        let mut s = self.state.lock();
        let first = |done: &mut bool| !std::mem::replace(done, true) && !self.again;
        match step {
            ConnectStep::Tried => {
                s.stage = Stage::Connecting;
                if first(&mut s.tried[at]) {
                    MetadataProgress::add(&counts.tried);
                }
            }
            ConnectStep::Connected => {
                s.stage = Stage::Connected;
                if first(&mut s.connected[at]) {
                    MetadataProgress::add(&counts.connected);
                }
            }
            ConnectStep::Failed(why) => {
                if !matches!(s.connect_failure, Some((ConnectionKind::Tcp, _))) {
                    s.connect_failure = Some((kind, why));
                }
            }
        }
    }

    pub(crate) fn on_handshake(&self) {
        let mut s = self.state.lock();
        s.stage = Stage::Handshaken;
        if !std::mem::replace(&mut s.handshaken, true) {
            MetadataProgress::add(&self.progress.connected);
        }
    }

    // An automatic retry still counts as the same peer. Remember any transport
    // or handshake already counted, but classify a new failure on its own.
    fn start_retry(&self) {
        let mut s = self.state.lock();
        s.stage = Stage::Connecting;
        s.connect_failure = None;
        s.failure = None;
    }

    /// The connection ended with `e` before the metadata came.
    pub(crate) fn on_error(&self, e: &Error) {
        let mut s = self.state.lock();
        s.failure = Some(match (s.stage, e) {
            (Stage::Connecting, Error::Timeout(_)) => {
                s.connect_failure.map_or(PeerFailure::NoAnswer, |(_, w)| w)
            }
            (Stage::Connecting, _) => s.connect_failure.map_or(PeerFailure::Other, |(_, w)| w),
            (_, Error::WrongInfoHash | Error::ConnectingToOurselves) => PeerFailure::WrongTorrent,
            (_, Error::Timeout(_)) => PeerFailure::Silent,
            // Before the handshake only the encryption's own error is one of these.
            (Stage::Connected, Error::Anyhow(_)) => PeerFailure::Encryption,
            (Stage::Connected, _) => PeerFailure::HungUp,
            (Stage::Handshaken, Error::Anyhow(_)) => PeerFailure::NoMetadata,
            (Stage::Handshaken, Error::PeerDisconnected | Error::Read(_) | Error::Write(_)) => {
                PeerFailure::Closed
            }
            (Stage::Handshaken, _) => PeerFailure::Other,
        });
    }

    /// The peer is given up on, for the reason [`Self::on_error`] had (metadata that can't be
    /// read has none of the connection's).
    fn gave_up(&self) {
        if self.again {
            return;
        }
        let why = self.state.lock().failure.unwrap_or(PeerFailure::NoMetadata);
        MetadataProgress::add(&self.progress.failed);
        MetadataProgress::add(&self.progress.failures[why as usize]);
    }
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ReadMetainfoResult<Rx> {
    Found {
        info: TorrentMetaV1Info<ByteBufOwned>,
        info_bytes: ByteBufOwned,
        rx: Rx,
        seen: Vec<SocketAddr>,
    },
    ChannelClosed {
        #[allow(dead_code)]
        seen: HashSet<SocketAddr>,
    },
}

fn transient_transport_failure(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<Error>() {
        Some(
            Error::Timeout(_) | Error::PeerDisconnectedReadingHandshake | Error::PeerDisconnected,
        ) => true,
        Some(
            Error::ReadHandshake(io)
            | Error::WriteHandshake(io)
            | Error::Read(io)
            | Error::Write(io)
            | Error::TcpConnect(librqbit_dualstack_sockets::Error::Connect(io))
            | Error::Connect {
                tcp: librqbit_dualstack_sockets::Error::Connect(io),
                ..
            },
        ) => matches!(
            io.kind(),
            ErrorKind::TimedOut
                | ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
        ),
        _ => false,
    }
}

/// Each address is asked once, with a bounded retry for transient transport failures
/// when using the session's connection options. `network` (the session's network changes,
/// `Session::network_changed`): when it changes, every address that failed is asked once more
/// at once: while the network was gone every one of them failed, and the DHT and the trackers
/// naming them again doesn't ask them again.
#[allow(clippy::too_many_arguments)]
pub async fn read_metainfo_from_peer_receiver<A: Stream<Item = SocketAddr> + Unpin>(
    peer_id: Id20,
    info_hash: Id20,
    initial_addrs: Vec<SocketAddr>,
    addrs_stream: A,
    peer_connection_options: Option<PeerConnectionOptions>,
    connector: Arc<StreamConnector>,
    client_name_and_version: String,
    progress: Option<Arc<MetadataProgress>>,
    mut network: Option<tokio::sync::watch::Receiver<u64>>,
) -> ReadMetainfoResult<A> {
    let mut seen = HashSet::<SocketAddr>::new();
    // The addresses whose last try failed, asked again when the network changes.
    let mut failed = HashSet::<SocketAddr>::new();
    let mut addrs = addrs_stream;

    let semaphore = tokio::sync::Semaphore::new(128);
    // Session::resolve_magnet supplies the merged connection options. The low-level
    // reader with no policy keeps its original network-change-only behavior.
    let mut retries_left = if peer_connection_options.is_some() {
        16
    } else {
        0
    };
    enum Attempt {
        First,
        Retry(Option<Arc<PeerTry>>),
        NetworkChanged,
    }

    let read_info_guarded = |addr, attempt: Attempt| {
        let semaphore = &semaphore;
        let connector = connector.clone();
        let client_name_and_version = client_name_and_version.clone();
        let progress = progress.clone();
        async move {
            let first = matches!(attempt, Attempt::First);
            if let Some(p) = progress.as_ref().filter(|_| first) {
                MetadataProgress::add(&p.peers);
            }
            // Waiting for a retry must not occupy one of the active peer slots.
            if matches!(attempt, Attempt::Retry(_)) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let token = match semaphore.acquire().await {
                Ok(token) => token,
                Err(e) => return (addr, false, None, Err(e.into())),
            };
            let peer_try = match attempt {
                Attempt::Retry(previous) => {
                    if let Some(t) = &previous {
                        t.start_retry();
                    }
                    previous
                }
                _ => progress.map(|p| Arc::new(PeerTry::new(p, !first))),
            };
            let ret = peer_info_reader::read_metainfo_from_peer(
                addr,
                peer_id,
                info_hash,
                peer_connection_options,
                // This shouldn't be called anyway as we aren't reading/writing to disk, so it's
                // ok not to use a shared one.
                BlockingSpawner::new(1),
                connector,
                client_name_and_version,
                peer_try.clone(),
            )
            .instrument(debug_span!("read_metainfo_from_peer", ?addr))
            .await
            .with_context(|| format!("error reading metainfo from {addr}"));
            drop(token);
            (addr, first, peer_try, ret)
        }
    };

    let mut unordered = FuturesUnordered::new();

    for a in initial_addrs {
        if seen.insert(a) {
            unordered.push(read_info_guarded(a, Attempt::First));
        }
    }

    let mut addrs_completed = false;

    loop {
        if addrs_completed && unordered.is_empty() {
            return ReadMetainfoResult::ChannelClosed { seen };
        }

        tokio::select! {
            done = unordered.next(), if !unordered.is_empty() => {
                match done {
                    Some((addr, _, _, Ok((info, info_bytes)))) => {
                        // Prefer the verified source when starting the payload transfer.
                        seen.remove(&addr);
                        let seen = std::iter::once(addr).chain(seen).collect();
                        return ReadMetainfoResult::Found { info, info_bytes, seen, rx: addrs };
                    }
                    Some((addr, first, peer_try, Err(e))) => {
                        debug!("{:#}", e);
                        if first && retries_left > 0 && transient_transport_failure(&e) {
                            retries_left -= 1;
                            unordered.push(read_info_guarded(addr, Attempt::Retry(peer_try)));
                            continue;
                        }
                        if let Some(t) = peer_try {
                            t.gave_up();
                        }
                        failed.insert(addr);
                    },
                    None => unreachable!()
                }
            }

            changed = async { network.as_mut().unwrap().changed().await }, if network.is_some() => {
                match changed {
                    Ok(()) => {
                        debug!(peers = failed.len(), "network changed, asking the peers that failed again");
                        for addr in failed.drain() {
                            unordered.push(read_info_guarded(addr, Attempt::NetworkChanged));
                        }
                    }
                    // The session is gone.
                    Err(_) => network = None,
                }
            }

            next_addr = addrs.next(), if !addrs_completed => {
                match next_addr {
                    Some(addr) => {
                        if seen.insert(addr) {
                            unordered.push(read_info_guarded(addr, Attempt::First));
                        }
                        continue;
                    },
                    None => {
                        addrs_completed = true;
                    },
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use dht::{DhtBuilder, Id20};
    use librqbit_core::peer_id::generate_peer_id;

    use super::*;
    use crate::stream_connect::StreamConnectorArgs;
    use std::{
        str::FromStr,
        sync::{Arc, Once},
    };

    static LOG_INIT: Once = Once::new();

    fn init_logging() {
        #[allow(unused_must_use)]
        LOG_INIT.call_once(|| {
            // pretty_env_logger::try_init();
        })
    }

    /// A peer that takes connections and treats each as `f` says.
    async fn peer<F, Fut>(f: F) -> SocketAddr
    where
        F: Fn(tokio::net::TcpStream) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                tokio::spawn(f(s));
            }
        });
        addr
    }

    /// Answers the plain handshake with one for `info_hash`, then closes.
    async fn shake(mut s: tokio::net::TcpStream, info_hash: [u8; 20], extended: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut theirs = [0u8; 68];
        if s.read_exact(&mut theirs).await.is_err() {
            return;
        }
        let mut ours = [0u8; 68];
        ours[0] = 19;
        ours[1..20].copy_from_slice(b"BitTorrent protocol");
        ours[25] = if extended { 0x10 } else { 0 };
        ours[28..48].copy_from_slice(&info_hash);
        ours[48..68].copy_from_slice(b"-xx0000-abcdefghijkl");
        let _ = s.write_all(&ours).await;
        let _ = s.shutdown().await;
        // Until the other side is done, so its last bytes don't turn the end into a reset.
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest).await;
    }

    #[tokio::test]
    async fn each_peer_given_up_on_is_counted_once_with_its_reason() {
        let hash = [7u8; 20];
        // Bound, not listening: nothing else can take the port while the test runs.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let asked = vec![
            (closed.local_addr().unwrap(), PeerFailure::Refused),
            (
                peer(|s| async move {
                    let _open = s;
                    std::future::pending::<()>().await
                })
                .await,
                PeerFailure::Silent,
            ),
            (
                peer(move |s| shake(s, [8; 20], true)).await,
                PeerFailure::WrongTorrent,
            ),
            (
                peer(move |s| shake(s, hash, false)).await,
                PeerFailure::NoMetadata,
            ),
            (
                peer(move |s| shake(s, hash, true)).await,
                PeerFailure::Closed,
            ),
            // Not an address to connect to: nothing is tried.
            ("127.0.0.1:0".parse().unwrap(), PeerFailure::Other),
        ];
        let connector = StreamConnector::new(StreamConnectorArgs {
            enable_tcp: true,
            ..Default::default()
        })
        .await
        .unwrap();
        connector.set_encryption(crate::EncryptionPolicy::Disabled);
        let progress = Arc::new(MetadataProgress::default());
        let addrs: Vec<_> = asked.iter().map(|(a, _)| *a).collect();
        // The same peers named twice are asked once.
        let named = addrs.clone();
        let res = read_metainfo_from_peer_receiver(
            generate_peer_id(b"-xx1234-"),
            Id20::new(hash),
            addrs,
            futures::stream::iter(named),
            Some(PeerConnectionOptions {
                read_write_timeout: Some(std::time::Duration::from_secs(2)),
                ..Default::default()
            }),
            Arc::new(connector),
            String::new(),
            Some(progress.clone()),
            None,
        )
        .await;
        assert!(matches!(res, ReadMetainfoResult::ChannelClosed { .. }));

        for why in PeerFailure::ALL {
            let want = asked.iter().filter(|(_, w)| *w == why).count();
            assert_eq!(progress.failed_for(why), want, "{why:?}: {progress:?}");
        }
        let n = |c: &AtomicUsize| c.load(Ordering::Relaxed);
        assert_eq!(
            (n(&progress.peers), n(&progress.tried), n(&progress.failed)),
            (6, 6, 6)
        );
        assert_eq!((n(&progress.tcp.tried), n(&progress.tcp.connected)), (5, 4));
        assert_eq!((n(&progress.utp.tried), n(&progress.proxy.tried)), (0, 0));
        // Those whose handshake was for this torrent.
        assert_eq!(n(&progress.connected), 2);
    }

    #[test]
    fn a_refusal_is_not_read_as_no_answer_when_utp_waits_on() {
        let progress = Arc::new(MetadataProgress::default());
        let t = PeerTry::new(progress.clone(), false);
        t.on_connect_step(ConnectionKind::Tcp, ConnectStep::Tried);
        t.on_connect_step(
            ConnectionKind::Tcp,
            ConnectStep::Failed(PeerFailure::Refused),
        );
        t.on_connect_step(ConnectionKind::Utp, ConnectStep::Tried);
        t.on_error(&Error::Timeout("connecting"));
        t.gave_up();
        assert_eq!(progress.failed_for(PeerFailure::Refused), 1);
        assert_eq!(progress.failed_for(PeerFailure::NoAnswer), 0);
    }

    #[tokio::test]
    async fn transient_retries_are_bounded_and_count_each_peer_once() {
        let hash = [7; 20];
        let dials = Arc::new(AtomicUsize::new(0));
        let mut addresses = Vec::new();
        for _ in 0..17 {
            let count = dials.clone();
            let addr = peer(move |s| {
                count.fetch_add(1, Ordering::Relaxed);
                shake(s, hash, true)
            })
            .await;
            addresses.extend([addr, addr]);
        }
        let connector = StreamConnector::new(StreamConnectorArgs {
            enable_tcp: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let p = Arc::new(MetadataProgress::default());
        let result = read_metainfo_from_peer_receiver(
            generate_peer_id(b"-xx1234-"),
            Id20::new(hash),
            addresses,
            futures::stream::empty(),
            Some(PeerConnectionOptions::default()),
            Arc::new(connector),
            String::new(),
            Some(p.clone()),
            None,
        )
        .await;
        assert!(matches!(result, ReadMetainfoResult::ChannelClosed { .. }));
        assert_eq!(dials.load(Ordering::Relaxed), 17 + 16);
        for count in [
            &p.peers,
            &p.tried,
            &p.connected,
            &p.failed,
            &p.tcp.connected,
        ] {
            assert_eq!(count.load(Ordering::Relaxed), 17, "{p:?}");
        }
        assert_eq!(p.asked_again.load(Ordering::Relaxed), 0);
        assert_eq!(p.failed_for(PeerFailure::Closed), 17);
    }

    /// What a magnet lookup tells its trackers, and how it counts their answers.
    #[tokio::test]
    async fn a_magnet_lookup_is_no_seeder_to_its_trackers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel::<String>();
        let good = peer(move |mut s| {
            let tx = tx.clone();
            async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req).into_owned());
                let body = "d8:intervali1800e5:peers0:e";
                let _ = s
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        })
        .await;
        let bad = peer(|s| async move { drop(s) }).await;

        let dir = tempfile::tempdir().unwrap();
        let session = crate::Session::new_with_opts(
            dir.path().to_owned(),
            crate::SessionOptions {
                disable_local_service_discovery: true,
                persistence: None,
                listen: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let progress = Arc::new(MetadataProgress::default());
        let magnet = format!(
            "magnet:?xt=urn:btih:{}&tr=http://{good}/announce&tr=http://{bad}/announce",
            "07".repeat(20)
        );
        let lookup = session.add_torrent(
            crate::AddTorrent::from_url(magnet),
            Some(crate::AddTorrentOptions {
                list_only: true,
                metadata_progress: Some(progress.clone()),
                ..Default::default()
            }),
        );
        let counted = async {
            let request = asked.recv().await.unwrap();
            while progress.trackers() != (1, 1) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            request
        };
        let request = tokio::select! {
            _ = lookup => panic!("nobody has this torrent"),
            r = tokio::time::timeout(std::time::Duration::from_secs(30), counted) => {
                r.unwrap_or_else(|_| panic!("trackers counted: {:?}", progress.trackers()))
            }
        };
        let left = request
            .split(['&', ' '])
            .find_map(|kv| kv.strip_prefix("left="))
            .map(str::to_owned);
        assert_eq!(left.as_deref(), Some("16384"), "{request}");
        session.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn read_metainfo_from_dht() {
        init_logging();

        let info_hash = Id20::from_str("cab507494d02ebb1178b38f2e9d7be299c86b862").unwrap();
        let dht = DhtBuilder::new().await.unwrap();

        let peer_rx = dht.get_peers(info_hash, None);
        let peer_id = generate_peer_id(b"-xx1234-");
        match read_metainfo_from_peer_receiver(
            peer_id,
            info_hash,
            Vec::new(),
            peer_rx,
            None,
            Arc::new(StreamConnector::new(Default::default()).await.unwrap()),
            crate::client_name_and_version().to_owned(),
            None,
            None,
        )
        .await
        {
            ReadMetainfoResult::Found { info, .. } => dbg!(info),
            ReadMetainfoResult::ChannelClosed { .. } => todo!("should not have happened"),
        };
    }
}
