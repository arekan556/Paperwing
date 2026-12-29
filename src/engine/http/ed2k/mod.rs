//! Outbound eD2k transfers share the queue's limit, pause and publication logic.
//! The server list is fetched only for a confirmed job with missing data.
mod kad;
mod peer;
mod queue;
mod servers;
mod sources_exchange;
mod store;
#[cfg(test)]
mod tests;
mod wire;

use super::{Control, Job, Network, network};
use crate::{
    ed2k::{FileLink, PART_SIZE, part_hash},
    model::{KadState, PeerPhase},
};
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use peer::Peer;
use std::{
    collections::{HashSet, VecDeque},
    io::ErrorKind,
    net::SocketAddrV4,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::mpsc,
    time::{Instant, sleep_until},
};

const SERVER_LIST: &str = "https://upd.emule-security.org/server.met";
const MAX_LIST: u64 = 1024 * 1024;
const PEER_LIMIT: u32 = 4;
// Queue ranks can arrive long before a peer grants an upload slot. Keep
// a bounded reserve for other candidates without allocating part buffers.
const CANDIDATE_LIMIT: u32 = PEER_LIMIT * 2;

#[derive(Clone, Copy, Debug)]
struct Source {
    peer: SocketAddrV4,
    #[cfg(test)]
    client_id: u32,
    #[cfg(test)]
    server: SocketAddrV4,
}

#[derive(Default)]
struct Directory {
    home: Option<PathBuf>,
    addresses: Vec<SocketAddrV4>,
    rejected_servers: HashSet<SocketAddrV4>,
}

// Count attempts, not distinct peers. No server address, peer id or file hash
// belongs in persisted diagnostics. Keep the original error chain intact.
#[derive(Default, Debug)]
struct LookupReport {
    rounds: u32,
    attempts: u32,
    confirmed: u32,
}

impl std::fmt::Display for LookupReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "找源 {} 轮，尝试连接 {} 次，确认文件 {} 次",
            self.rounds, self.attempts, self.confirmed
        )
    }
}

pub(super) fn failure_message(error: &anyhow::Error) -> String {
    if let Some(report) = error.downcast_ref::<LookupReport>() {
        // The first line is the actual failure shown in the compact task row.
        let reason = error
            .chain()
            .skip(1)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("：");
        format!("{reason}\n{report}")
    } else {
        format!("{error:#}")
    }
}

#[derive(Clone, Copy)]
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
            Stage::Queue => "等待上传位置时来源断开",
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

fn data_folder() -> Option<PathBuf> {
    std::env::var_os("PEREGRINE_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("PeregrineFalcon")))
}

async fn endpoints(network: &Network, home: Option<&Path>) -> Result<Vec<SocketAddrV4>> {
    // Only cache the public directory, never a user's hash or peer results.
    // A newly placed local server.met takes priority on every request.
    type CacheEntry = Option<(std::time::Instant, Vec<SocketAddrV4>)>;
    static PUBLIC_LIST: tokio::sync::Mutex<CacheEntry> = tokio::sync::Mutex::const_new(None);
    let folder = home.context("找不到电驴配置目录")?;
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
    download_from(
        job,
        control,
        Directory {
            home: data_folder(),
            ..Default::default()
        },
    )
    .await
}

async fn download_from(job: Job, control: Control, directory: Directory) -> Result<bool> {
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
        if !file.complete() && !transfer(&link, &job, &control, directory, &mut file).await? {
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
    directory: Directory,
    file: &mut store::Store,
) -> Result<bool> {
    let mut report = LookupReport::default();
    let result = fetch(link, job, control, directory, file, &mut report).await;
    if report.rounds == 0 {
        result
    } else {
        result.context(report)
    }
}

// Return the directory to the scheduler for the next round. The future owns
// its sockets and never holds a borrow of the live peers or their clocks.
async fn discover(
    mut directory: Directory,
    link: &FileLink,
    network: &Network,
    identity: [u8; 16],
    tx: mpsc::Sender<Source>,
    excluded: HashSet<SocketAddrV4>,
) -> (Directory, Result<()>) {
    let result = async {
        if directory.addresses.is_empty() {
            directory.addresses = endpoints(network, directory.home.as_deref()).await?;
        }
        servers::search_filtered(
            link,
            identity,
            &directory.addresses,
            tx,
            &mut directory.rejected_servers,
            excluded,
        )
        .await
    }
    .await;
    let rotation = directory.addresses.len().min(6);
    directory.addresses.rotate_left(rotation);
    (directory, result)
}

async fn wait_until(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

async fn read(
    mut peer: Peer,
    index: usize,
    control: &Control,
    link: &FileLink,
) -> Result<(Peer, Vec<u8>)> {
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

async fn fetch(
    link: &FileLink,
    job: &Job,
    control: &Control,
    directory: Directory,
    file: &mut store::Store,
    report: &mut LookupReport,
) -> Result<bool> {
    // Retain a process-local identity across reasks without writing a user
    // identifier, peer addresses or the queue state to disk.
    static CLIENT_ID: std::sync::OnceLock<[u8; 16]> = std::sync::OnceLock::new();
    let identity = *CLIENT_ID.get_or_init(|| *uuid::Uuid::new_v4().as_bytes());
    let network = &job.network;
    let mut cancel = control.cancel.clone();
    let (tx, mut sources) = mpsc::channel(servers::MAX_SOURCES);
    let (replies, mut referrals) = mpsc::channel::<Vec<Source>>(queue::MAX_EXCHANGES);
    let mut directory = Some(directory);
    let mut discovery = FuturesUnordered::new();
    let mut kad_discovery = FuturesUnordered::new();
    let mut kad_state = KadState::Off;
    let mut refresh = Some(Instant::now());
    let mut server_error = None;
    let mut queue = queue::Queue::new(network);
    let mut opening = FuturesUnordered::new();
    let mut waiting = FuturesUnordered::new();
    let mut reading = FuturesUnordered::new();
    let mut idle: VecDeque<(Source, Peer)> = VecDeque::new();
    let mut busy = vec![false; link.size.div_ceil(PART_SIZE) as usize];
    let limit = job.connections.clamp(1, PEER_LIMIT) as usize;
    let budget = job.connections.clamp(1, CANDIDATE_LIMIT) as usize;
    // Every socket, lookup and reask is owned here. Dropping the futures
    // cancels them, including partially read frames, without background work.
    while !file.complete() {
        if *cancel.borrow() {
            return Ok(false);
        }
        while let Ok(source) = sources.try_recv() {
            queue.add(source, true);
        }
        while let Ok(batch) = referrals.try_recv() {
            for hint in batch {
                queue.add(hint, false);
            }
        }
        for _ in 0..idle.len() {
            if reading.len() >= limit {
                break;
            }
            let Some((source, mut peer)) = idle.pop_front() else {
                break;
            };
            let available = |n: usize| !file.has(n) && peer.has_part(n);
            if let Some(index) = (0..busy.len()).find(|&n| !busy[n] && available(n)) {
                busy[index] = true;
                let permit = queue.watch(source, &mut peer, Some(index), network);
                reading.push(async move {
                    (
                        source,
                        index,
                        permit.run(read(peer, index, control, link)).await,
                    )
                });
            } else if (0..busy.len()).any(available) {
                idle.push_back((source, peer));
            } else {
                queue.missing_parts = true;
            }
        }
        let active = reading.len() + idle.len() + waiting.len();
        let quiet =
            !queue.has_pending() && opening.is_empty() && idle.is_empty() && queue.all_ranked();
        if !quiet || queue.exhausted() {
            refresh = None;
        } else if discovery.is_empty() && kad_discovery.is_empty() && refresh.is_none() {
            let pass = report.rounds.saturating_sub(1);
            let delay = queue.refresh_delay(pass, network).or_else(|| {
                network::retry_delay(
                    server_error.as_ref()?,
                    pass,
                    network.retries,
                    network.retry_delay_ms,
                )
            });
            refresh = delay.map(|delay| Instant::now() + delay);
        }
        if refresh.is_some_and(|at| at <= Instant::now())
            && let Some(state) = directory.take()
        {
            report.rounds += 1;
            refresh = None;
            queue.new_round();
            if network.ed2k_kad {
                kad_state = KadState::Searching;
                kad_discovery.push(kad::search(
                    link,
                    tx.clone(),
                    queue.seen.clone(),
                    state.home.clone(),
                ));
            }
            discovery.push(discover(
                state,
                link,
                network,
                identity,
                tx.clone(),
                queue.seen.clone(),
            ));
        }
        let searching = !discovery.is_empty() || !kad_discovery.is_empty();
        while reading.len() < limit && active + opening.len() < budget {
            let Some(source) = queue.next(searching) else {
                break;
            };
            report.attempts += 1;
            opening.push(async move { (source, Peer::connect(source, identity, link).await) });
        }
        let due = queue.deferred_at(searching);
        let full = active + opening.len() >= budget || reading.len() >= limit;
        let needs_space = queue.has_pending() || due.is_some_and(|at| at <= Instant::now());
        let release_at = queue.yield_slot(full && needs_space && reading.len() < limit, |part| {
            (needs_space && reading.len() >= limit)
                || idle.iter().any(|(_, peer)| peer.has_part(part))
        });
        let retry_at = refresh
            .into_iter()
            .chain(due.filter(|at| *at > Instant::now() || !full))
            .min();
        let wake_at = retry_at.into_iter().chain(release_at).min();
        let sample = queue.sample(opening.len(), idle.len(), retry_at, kad_state);
        control.progress.set_ed2k_diagnostics(sample);
        let phase = if refresh.is_some() && active == 0 && opening.is_empty() && sample.queued == 0
        {
            PeerPhase::Ed2kRetry(report.rounds)
        } else {
            PeerPhase::Ed2k {
                tried: report.attempts,
                connecting: opening.len() as u32,
                waiting: sample.confirmed - idle.len() as u32 - sample.transferring,
                transferring: sample.transferring,
            }
        };
        control.progress.set_ed2k_phase(phase);
        control
            .progress
            .connections
            .store(active as u32, Ordering::Relaxed);
        if !searching && active == 0 && opening.is_empty() && wake_at.is_none() {
            let reason = queue
                .failures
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
            Some((source, index, response)) = reading.next(), if !reading.is_empty() => {
                busy[index] = false;
                match response {
                    Ok((peer,data)) => {
                        queue.finish(source);
                        file.write(index, &data, peer.hashes(), &control.progress).await?;
                        // Serve existing grants before reusing a fast peer.
                        idle.push_back((source, peer));
                    }
                    Err(error) => queue.failed(source, Stage::Download, error, network),
                }
            }
            Some((source, result)) = waiting.next(), if !waiting.is_empty() => {
                match result {
                    Ok(peer) => {
                        queue.finish(source);
                        idle.push_back((source, peer));
                    }
                    Err(error) => queue.failed(source, Stage::Queue, error, network),
                }
            }
            Some((source, result)) = opening.next(), if !opening.is_empty() => {
                match result {
                    Ok(mut peer) => {
                        report.confirmed += 1;
                        if (0..busy.len()).any(|n| !file.has(n) && peer.has_part(n)) {
                            queue.exchange(source, &mut peer, &replies);
                            let permit = queue.watch(source, &mut peer, None, network);
                            waiting.push(async move {
                                let slot = permit.run(peer.acquire_slot()).await;
                                (source, slot.map(|()| peer))
                            });
                        } else {
                            queue.missing_parts = true;
                        }
                    }
                    Err(error) => queue.failed(source, Stage::Handshake, error, network),
                }
            }
            Some((state, reply)) = discovery.next(), if !discovery.is_empty() => {
                directory = Some(state);
                server_error = reply.err();
            }
            Some(state) = kad_discovery.next(), if !kad_discovery.is_empty() => {
                kad_state = state;
            }
            Some(source) = sources.recv() => queue.add(source, true),
            Some(batch) = referrals.recv() => {
                for hint in batch {
                    queue.add(hint, false);
                }
            }
            _ = queue.changed.notified() => {}
            _ = wait_until(wake_at) => {}
        }
    }
    Ok(true)
}
