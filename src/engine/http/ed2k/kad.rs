//! Optional outbound-only Kad2 source lookup for a confirmed eD2k file.
mod packet;
#[cfg(test)]
mod tests;

use super::{Source, wire};
use crate::{ed2k::FileLink, model::KadState};
use futures_util::{StreamExt, stream::FuturesUnordered};
use packet::Target;
use std::{
    collections::{BTreeMap, HashSet},
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::UdpSocket,
    sync::mpsc,
    time::{Instant, sleep_until, timeout, timeout_at},
};

const MAX_SEEDS: usize = 5000;
const CONTACT_BYTES: usize = 25;
const MAX_FILE_BYTES: u64 = (16 + MAX_SEEDS * (CONTACT_BYTES + 9)) as u64;
const MAX_PENDING: usize = 64;
const MAX_QUERIES: usize = 24;
const MAX_PARALLEL: usize = 3;
const MAX_SOURCES: usize = 64;
const MAX_DATAGRAM: usize = 8192;
const NODE_TIMEOUT: Duration = Duration::from_millis(1800);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(18);

fn read<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (data, rest) = bytes.split_first_chunk()?;
    *bytes = rest;
    Some(*data)
}

fn public(addr: SocketAddrV4) -> bool {
    // Exclude Low IDs and possible directed broadcasts as well as the
    // non-public ranges shared with server and peer exchange discovery.
    addr.port() >= 1024 && !matches!(addr.ip().octets()[3], 0 | 255) && wire::public_peer(addr)
}

#[derive(Debug, Clone, Copy)]
struct Node {
    id: [u8; 16],
    addr: SocketAddrV4,
}

#[derive(Default)]
struct Frontier {
    // Distances are unique per node ID for a fixed search key.
    pending: BTreeMap<u128, Node>,
    queried: Vec<(u128, Ipv4Addr)>,
}

impl Frontier {
    fn offer(&mut self, target: &Target, node: Node) {
        let distance = target.distance(node);
        let host = *node.addr.ip();
        if self
            .queried
            .iter()
            .any(|(key, ip)| *key == distance || *ip == host)
            || self.pending.values().any(|n| *n.addr.ip() == host)
        {
            return;
        }
        self.pending.entry(distance).or_insert(node);
        // Keep the closest two per /24, counting nodes already queried.
        // Apply this before trimming the list so a single network can't
        // displace all the other bootstrap nodes.
        let same_network = |ip: Ipv4Addr| u32::from(ip) >> 8 == u32::from(host) >> 8;
        let used = self
            .queried
            .iter()
            .filter(|(_, ip)| same_network(*ip))
            .count();
        if let Some((&excess, _)) = self
            .pending
            .iter()
            .filter(|(_, n)| same_network(*n.addr.ip()))
            .nth(2usize.saturating_sub(used))
        {
            self.pending.remove(&excess);
        }
        if self.pending.len() > MAX_PENDING {
            self.pending.pop_last();
        }
    }

    fn next(&mut self) -> Option<Node> {
        if self.queried.len() >= MAX_QUERIES {
            return None;
        }
        let (distance, node) = self.pending.pop_first()?;
        self.queried.push((distance, *node.addr.ip()));
        Some(node)
    }
}

fn node(mut bytes: &[u8]) -> Option<Node> {
    let id = read(&mut bytes)?;
    // Kad writes an IPv4 number little endian, unlike server.met's octets.
    let ip = Ipv4Addr::from(u32::from_le_bytes(read(&mut bytes)?));
    let port = u16::from_le_bytes(read(&mut bytes)?);
    read::<2>(&mut bytes)?; // The advertised TCP port is never a file source.
    let [version] = read(&mut bytes)?;
    let addr = SocketAddrV4::new(ip, port);
    // Version 3 introduced the file-size-aware Kad2 source request.
    let reserved = matches!(port, 1900 | 3702 | 5353 | 5355 | 11211);
    (version >= 3 && id != [0; 16] && !reserved && public(addr)).then_some(Node { id, addr })
}

// https://amule-org.github.io/docs/developer/file-formats/nodes-dat
// The v2 extension belongs to a different client's session and is ignored.
fn nodes(mut bytes: &[u8]) -> Option<Vec<Node>> {
    if read::<4>(&mut bytes)? != [0; 4] {
        return None;
    }
    let stride = match u32::from_le_bytes(read(&mut bytes)?) {
        1 => CONTACT_BYTES,
        2 => CONTACT_BYTES + 9,
        3 => match u32::from_le_bytes(read(&mut bytes)?) {
            0 => CONTACT_BYTES + 9,
            1 => CONTACT_BYTES,
            _ => return None,
        },
        _ => return None,
    };
    let count = u32::from_le_bytes(read(&mut bytes)?) as usize;
    if count > MAX_SEEDS || bytes.len() != count * stride {
        return None;
    }
    Some(bytes.chunks_exact(stride).filter_map(node).collect())
}

pub(super) async fn search(
    link: &FileLink,
    tx: mpsc::Sender<Source>,
    rejected: HashSet<SocketAddrV4>,
    home: Option<PathBuf>,
) -> KadState {
    let Some(home) = home.filter(|dir| dir.is_absolute()) else {
        return KadState::NoBootstrap;
    };
    from_path(&home.join("nodes.dat"), link, tx, rejected).await
}

async fn bootstrap(path: &Path) -> Result<Vec<Node>, KadState> {
    let meta = match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(KadState::NoBootstrap),
        Err(_) => return Err(KadState::Unavailable),
    };
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err(KadState::Unavailable);
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| KadState::Unavailable)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| KadState::Unavailable)?;
    let seeds = nodes(&bytes).ok_or(KadState::Unavailable)?;
    if seeds.is_empty() {
        return Err(KadState::NoBootstrap);
    }
    Ok(seeds)
}

// The queue owns this future. No UDP listener, worker or persistent routing
// table survives its cancellation. Closing the source channel also stops it.
async fn from_path(
    path: &Path,
    link: &FileLink,
    tx: mpsc::Sender<Source>,
    rejected: HashSet<SocketAddrV4>,
) -> KadState {
    let end = Instant::now() + LOOKUP_TIMEOUT;
    let seeds = tokio::select! {
        biased;
        _ = tx.closed() => return KadState::Unavailable,
        result = timeout(Duration::from_secs(3), bootstrap(path)) => match result {
            Ok(Ok(nodes)) => nodes,
            Ok(Err(state)) => return state,
            Err(_) => return KadState::Unavailable,
        },
    };
    let target = Target::new(link);
    walk(&target, seeds, tx, rejected, end, |node| {
        probe(&target, node)
    })
    .await
}

async fn walk<F: Future<Output = Option<(Vec<Node>, Vec<Source>)>>>(
    target: &Target,
    seeds: Vec<Node>,
    tx: mpsc::Sender<Source>,
    rejected: HashSet<SocketAddrV4>,
    end: Instant,
    query: impl Fn(Node) -> F,
) -> KadState {
    let mut frontier = Frontier::default();
    for seed in seeds {
        frontier.offer(target, seed);
    }
    let mut active = FuturesUnordered::new();
    let mut delivered = HashSet::new();
    let mut answered = false;
    loop {
        while active.len() < MAX_PARALLEL {
            let Some(node) = frontier.next() else { break };
            active.push(query(node));
        }
        let result = tokio::select! {
            biased;
            _ = tx.closed() => break,
            _ = sleep_until(end) => break,
            result = active.next() => result,
        };
        let Some(response) = result else { break };
        let Some((contacts, sources)) = response else {
            continue;
        };
        answered = true;
        for contact in contacts {
            frontier.offer(target, contact);
        }
        for source in sources {
            if rejected.contains(&source.peer) || delivered.contains(source.peer.ip()) {
                continue;
            }
            if !matches!(timeout_at(end, tx.send(source)).await, Ok(Ok(()))) {
                return KadState::Ready(delivered.len() as u32);
            }
            delivered.insert(*source.peer.ip());
            if delivered.len() == MAX_SOURCES {
                return KadState::Ready(delivered.len() as u32);
            }
        }
    }
    if answered {
        KadState::Ready(delivered.len() as u32)
    } else {
        KadState::Unavailable
    }
}

async fn probe(target: &Target, node: Node) -> Option<(Vec<Node>, Vec<Source>)> {
    // A connected ephemeral socket lets the kernel reject datagrams from
    // every other IP/port. Never answer requests or send a callback.
    #[cfg(test)]
    if !node.addr.ip().is_loopback() {
        return None;
    }
    let mut buffer = vec![0; MAX_DATAGRAM + 1];
    let (socket, local, contacts) = timeout(NODE_TIMEOUT, async {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
        socket.connect(node.addr).await.ok()?;
        let local = socket.local_addr().ok()?.ip();
        if !local.is_loopback() && local == *node.addr.ip() {
            return None;
        }
        socket.send(&target.lookup(node)).await.ok()?;
        for _ in 0..6 {
            let n = socket.recv(&mut buffer).await.ok()?;
            if n <= MAX_DATAGRAM
                && let Some(contacts) = target.contacts(&buffer[..n])
            {
                return Some((socket, local, contacts));
            }
        }
        None
    })
    .await
    .ok()??;
    let mut sources = Vec::new();
    // Kad publishes only within SEARCHTOLERANCE of the key. A distant
    // routing node never receives a file size or a second query.
    if (target.distance(node) >> 96) <= 0x0100_0000 {
        let mut until = Instant::now() + NODE_TIMEOUT;
        if matches!(
            timeout_at(until, socket.send(&target.search())).await,
            Ok(Ok(_))
        ) {
            for _ in 0..10 {
                let Ok(Ok(n)) = timeout_at(until, socket.recv(&mut buffer)).await else {
                    break;
                };
                if n > MAX_DATAGRAM {
                    continue;
                }
                let Some(peers) = target.sources(node, &buffer[..n]) else {
                    continue;
                };
                // The reply can span several datagrams. Invalid or repeated
                // frames never extend the deadline.
                until = until.min(Instant::now() + Duration::from_millis(200));
                for peer in peers {
                    if local != *peer.ip() {
                        sources.push(Source {
                            peer,
                            #[cfg(test)]
                            client_id: 0,
                            #[cfg(test)]
                            server: node.addr,
                        });
                    }
                }
            }
        }
    }
    Some((contacts, sources))
}
