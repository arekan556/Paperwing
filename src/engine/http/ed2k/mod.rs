//! Outbound eD2k transfers share the queue's limit, pause and publication logic.
//! The server list is fetched only for a confirmed job with missing data.
mod peer;
mod servers;
mod store;
#[cfg(test)]
mod tests;
mod wire;

use super::{Control, Job, Network, network};
use crate::ed2k::{FileLink, PART_SIZE, part_hash};
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use peer::Peer;
use std::{
    collections::{HashSet, VecDeque},
    io::ErrorKind,
    net::SocketAddrV4,
    path::Path,
    sync::atomic::Ordering,
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::mpsc, time::sleep};

const SERVER_LIST: &str = "https://upd.emule-security.org/server.met";
const MAX_LIST: u64 = 1024 * 1024;
const PEER_LIMIT: u32 = 4;

#[derive(Clone, Copy, Debug)]
struct Source {
    peer: SocketAddrV4,
    #[cfg(test)]
    client_id: u32,
    #[cfg(test)]
    server: SocketAddrV4,
}

struct Lookup {
    identity: [u8; 16],
    addresses: Vec<SocketAddrV4>,
    rejected_servers: HashSet<SocketAddrV4>,
    rejected_peers: HashSet<SocketAddrV4>,
}

enum Stage {
    Discovery,
    Handshake,
    Queue,
    Download,
}

// Classify errors only at socket boundaries. A local checkpoint may fail
// with the very same io::ErrorKind as a truncated network frame.
fn interruption(stage: Stage, error: &anyhow::Error) -> Option<&'static str> {
    let kind = if error.is::<tokio::time::error::Elapsed>() {
        ErrorKind::TimedOut
    } else {
        error.downcast_ref::<std::io::Error>()?.kind()
    };
    Some(match kind {
        ErrorKind::TimedOut => match stage {
            Stage::Discovery => "电驴服务器找源超时",
            Stage::Handshake => "电驴来源握手或查询超时",
            Stage::Queue => "等待来源提供上传位置超时",
            Stage::Download => "等待电驴来源上传超时",
        },
        ErrorKind::ConnectionRefused => match stage {
            Stage::Discovery => "电驴服务器拒绝连接",
            _ => "电驴来源拒绝连接",
        },
        ErrorKind::NetworkDown | ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => {
            match stage {
                Stage::Discovery => "暂时无法连接电驴服务器",
                _ => "暂时无法连接电驴来源",
            }
        }
        ErrorKind::UnexpectedEof
        | ErrorKind::ConnectionAborted
        | ErrorKind::ConnectionReset
        | ErrorKind::NotConnected
        | ErrorKind::Interrupted
        | ErrorKind::BrokenPipe => match stage {
            Stage::Discovery => "电驴服务器连接中断，未收到完整的找源结果",
            Stage::Handshake => match error.downcast_ref::<peer::Negotiating>() {
                Some(peer::Negotiating::Hello) => "电驴来源在握手时断开",
                Some(peer::Negotiating::Status) => "电驴来源在返回分块状态前断开",
                Some(peer::Negotiating::Hashes) => "电驴来源在返回分块哈希表前断开",
                None => "连接电驴来源时中断",
            },
            Stage::Queue => "等待上传位置时来源断开，请稍后重试",
            Stage::Download => "电驴来源连接中断，分块尚未传完",
        },
        _ => return None,
    })
}

#[derive(Default)]
struct Failures {
    temporary: Option<anyhow::Error>,
    permanent: Option<anyhow::Error>,
    queued: Option<u32>,
}

impl Failures {
    fn record(
        &mut self,
        stage: Stage,
        address: SocketAddrV4,
        error: anyhow::Error,
        rejected: &mut HashSet<SocketAddrV4>,
    ) {
        if let Some(queued) = error.downcast_ref::<peer::Queued>() {
            self.queued = Some(
                self.queued
                    .map_or(queued.rank, |rank| rank.min(queued.rank)),
            );
        } else if let Some(reason) = interruption(stage, &error) {
            self.temporary = Some(network::interrupted(format!("{reason}，请稍后重试")));
        } else {
            // Never return to a malformed or corrupt endpoint just because
            // a different endpoint also dropped its connection this round.
            rejected.insert(address);
            self.permanent = Some(error);
        }
    }

    fn reason(self) -> Option<anyhow::Error> {
        self.queued
            .map(|rank| peer::Queued { rank }.into())
            .or(self.temporary)
            .or(self.permanent)
    }
}

pub(super) fn progress(part: &Path, link: &FileLink) -> u64 {
    store::progress(part, link)
}

async fn endpoints(network: &Network) -> Result<Vec<SocketAddrV4>> {
    // Only cache the public directory, never a user's hash or peer results.
    // A newly placed local server.met takes priority on every request.
    type Directory = Option<(std::time::Instant, Vec<SocketAddrV4>)>;
    static PUBLIC_LIST: tokio::sync::Mutex<Directory> = tokio::sync::Mutex::const_new(None);
    let folder = std::env::var_os("PEREGRINE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("PeregrineFalcon")))
        .context("找不到电驴配置目录")?;
    let path = folder.join("server.met");
    let mut bytes = Vec::new();
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => {
            ensure!(
                meta.is_file() && meta.len() <= MAX_LIST,
                "本地 server.met 文件无效"
            );
            tokio::fs::File::open(&path)
                .await?
                .take(MAX_LIST + 1)
                .read_to_end(&mut bytes)
                .await?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut cached = PUBLIC_LIST.lock().await;
            if let Some((fetched, addresses)) = cached.as_ref()
                && fetched.elapsed() < Duration::from_secs(1800)
            {
                return Ok(addresses.clone());
            }
            let (client, _) = network::clients_from(network, || {
                reqwest::Client::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(15))
            })?;
            let mut response = client
                .get(SERVER_LIST)
                .send()
                .await
                .map_err(network::request_error)
                .context("电驴服务器列表获取失败，可在用户数据目录放置 server.met")?;
            ensure!(response.status().is_success(), "电驴服务器列表暂时不可用");
            ensure!(
                response.content_length().unwrap_or_default() <= MAX_LIST,
                "电驴服务器列表过大"
            );
            while let Some(chunk) = response.chunk().await.map_err(network::request_error)? {
                ensure!(
                    bytes.len() + chunk.len() <= MAX_LIST as usize,
                    "电驴服务器列表过大"
                );
                bytes.extend_from_slice(&chunk);
            }
            let addresses = servers::parse_met(&bytes)?;
            ensure!(!addresses.is_empty(), "电驴服务器列表没有可用地址");
            *cached = Some((std::time::Instant::now(), addresses.clone()));
            return Ok(addresses);
        }
        Err(e) => return Err(e.into()),
    }
    let servers = servers::parse_met(&bytes)?;
    ensure!(!servers.is_empty(), "电驴服务器列表没有可用地址");
    Ok(servers)
}

pub(super) async fn download(job: Job, control: Control) -> Result<bool> {
    download_from(job, control, Vec::new()).await
}

async fn download_from(
    job: Job,
    control: Control,
    endpoints_override: Vec<SocketAddrV4>,
) -> Result<bool> {
    let outcome = async {
        ensure!(
            matches!(job.network.proxy.as_str(), "" | "direct"),
            "电驴使用直连，无法通过已设置的 HTTP 代理传输"
        );
        let link = FileLink::parse(&job.source)?;
        job.check_space(&control.progress, Some(link.size)).await?;
        control.progress.verifying.store(true, Ordering::Relaxed);
        let mut file =
            store::Store::open(&job.part, &link, &control.progress, &control.cancel).await?;
        control.progress.verifying.store(false, Ordering::Relaxed);
        if !file.complete()
            && !transfer(&link, &job, &control, endpoints_override, &mut file).await?
        {
            return Ok(false);
        }
        control.progress.connections.store(0, Ordering::Relaxed);
        control.progress.verifying.store(true, Ordering::Relaxed);
        file.finish(&control.cancel).await?;
        Ok(true)
    };
    if *control.cancel.borrow() {
        return Ok(false);
    }
    let result = outcome.await;
    control.progress.verifying.store(false, Ordering::Relaxed);
    control.progress.connections.store(0, Ordering::Relaxed);
    if *control.cancel.borrow() {
        return Ok(false);
    }
    result
}

async fn transfer(
    link: &FileLink,
    job: &Job,
    control: &Control,
    addresses: Vec<SocketAddrV4>,
    file: &mut store::Store,
) -> Result<bool> {
    // Keep one ephemeral identity and one verified, open store for the
    // entire job. Each lookup owns fresh sockets and a fresh busy bitmap.
    // A peer sees one client identity during this process, even if several
    // jobs connect to it. No permanent user identifier is written to disk.
    static CLIENT_ID: std::sync::OnceLock<[u8; 16]> = std::sync::OnceLock::new();
    let mut lookup = Lookup {
        identity: *CLIENT_ID.get_or_init(|| *uuid::Uuid::new_v4().as_bytes()),
        addresses,
        rejected_servers: HashSet::new(),
        rejected_peers: HashSet::new(),
    };
    let options = &job.network;
    let mut cancel = control.cancel.clone();
    let mut pass = 0;
    loop {
        if *cancel.borrow() {
            return Ok(false);
        }
        let result = async {
            if lookup.addresses.is_empty() {
                lookup.addresses = tokio::select! {
                    biased;
                    _ = cancel.changed() => return Ok(false),
                    result = endpoints(options) => result?,
                };
            }
            fetch(link, &mut lookup, control, job.connections, file).await
        }
        .await;
        control.progress.connections.store(0, Ordering::Relaxed);
        let Err(error) = result else { return result };
        let Some(delay) =
            network::retry_delay(&error, pass, options.retries, options.retry_delay_ms)
        else {
            return Err(error);
        };
        pass += 1;
        // Try a new set first if the original servers exhausted the deadline.
        let rotation = lookup.addresses.len().min(6);
        lookup.addresses.rotate_left(rotation);
        tokio::select! {
            biased;
            _ = cancel.changed() => return Ok(false),
            _ = sleep(delay) => {}
        }
    }
}

async fn read(
    mut peer: Peer,
    index: usize,
    control: &Control,
    link: &FileLink,
) -> (usize, Result<(Peer, Vec<u8>)>) {
    let result = async {
        let data = peer
            .read_part(index, &control.limiter, &control.progress.received)
            .await?;
        let expected = match peer.hashes() {
            Some(hashes) => *hashes.get(index).context("电驴分块缺少校验值")?,
            None => link.hash,
        };
        ensure!(
            part_hash(&data) == expected,
            "电驴分块校验失败，已丢弃损坏的数据"
        );
        Ok((peer, data))
    }
    .await;
    (index, result)
}

async fn fetch(
    link: &FileLink,
    lookup: &mut Lookup,
    control: &Control,
    connections: u32,
    file: &mut store::Store,
) -> Result<bool> {
    let identity = lookup.identity;
    let mut cancel = control.cancel.clone();
    let (tx, mut sources) = mpsc::channel(128);
    let discovery = servers::search_filtered(
        link,
        identity,
        &lookup.addresses,
        tx,
        &mut lookup.rejected_servers,
        lookup.rejected_peers.clone(),
    );
    tokio::pin!(discovery);
    let mut searching = true;
    let mut server_error = None;
    let mut failures = Failures::default();
    let mut opening = FuturesUnordered::new();
    let mut waiting = FuturesUnordered::new();
    let mut reading = FuturesUnordered::new();
    let mut idle: VecDeque<(SocketAddrV4, Peer)> = VecDeque::new();
    let mut busy = vec![false; link.size.div_ceil(PART_SIZE) as usize];
    let limit = connections.clamp(1, PEER_LIMIT) as usize;
    let mut receiving = true;
    // Own all futures here. Dropping the queue drops every network socket.
    while !file.complete() {
        if *cancel.borrow() {
            return Ok(false);
        }
        for _ in 0..idle.len() {
            let Some((address, peer)) = idle.pop_front() else {
                break;
            };
            let available = |n: usize| !file.has(n) && peer.has_part(n);
            if let Some(index) = (0..busy.len()).find(|&n| !busy[n] && available(n)) {
                busy[index] = true;
                reading.push(async move { (address, read(peer, index, control, link).await) });
            } else if (0..busy.len()).any(available) {
                // A backup for in-flight data. Do not retain peers which
                // cannot help with any unfinished part.
                idle.push_back((address, peer));
            }
        }
        let active = reading.len() + idle.len() + waiting.len();
        control
            .progress
            .connections
            .store(active as u32, Ordering::Relaxed);
        if !searching
            && !receiving
            && opening.is_empty()
            && reading.is_empty()
            && waiting.is_empty()
        {
            let reason = failures
                .reason()
                .or(server_error)
                .unwrap_or_else(|| anyhow!("电驴来源缺少剩余分块，请稍后重试"));
            return if control.progress.done.load(Ordering::Relaxed) > 0 {
                Err(reason).context("已保留校验通过的分块")
            } else {
                Err(reason)
            };
        }
        tokio::select! {
            biased;
            _ = cancel.changed() => return Ok(false),
            Some((address, (index, response))) = reading.next(), if !reading.is_empty() => {
                busy[index] = false;
                match response {
                    Ok((peer,data)) => {
                        file.write(index, &data, peer.hashes(), &control.progress).await?;
                        idle.push_front((address, peer));
                    }
                    Err(error) => failures.record(Stage::Download, address, error, &mut lookup.rejected_peers),
                }
            }
            Some((address, result)) = waiting.next(), if !waiting.is_empty() => {
                match result {
                    Ok(peer) => idle.push_back((address, peer)),
                    Err(error) => failures.record(Stage::Queue, address, error, &mut lookup.rejected_peers),
                }
            }
            Some((address, result)) = opening.next(), if !opening.is_empty() => {
                match result {
                    Ok(peer) => {
                        let mut peer: Peer = peer;
                        // A queue rank does not grant an upload slot. Wait for
                        // each peer independently before it can reserve a part.
                        if (0..busy.len()).any(|n|!file.has(n) && peer.has_part(n)) {
                            waiting.push(async move {
                                let slot = peer.acquire_slot().await;
                                (address, slot.map(|()|peer))
                            });
                        }
                    },
                    Err(error) => failures.record(Stage::Handshake, address, error, &mut lookup.rejected_peers),
                }
            }
            reply = &mut discovery, if searching => {
                searching = false;
                server_error = reply.err();
            }
            source = sources.recv(), if receiving && active + opening.len() < limit => {
                if let Some(source) = source {
                    if !lookup.rejected_peers.contains(&source.peer) {
                        opening.push(async move { (source.peer, Peer::connect(source, identity, link).await) });
                    }
                } else {
                    receiving = false;
                }
            }
        }
    }
    Ok(true)
}
