//! In-process BitTorrent queue. Only active jobs need a peer-discovery session.
//! Metadata is retained separately from the original .torrent so that resuming
//! after a restart works even when the user has moved the input file.
mod archived;
#[cfg(test)]
mod bench;
pub(crate) mod detail;
mod dht_cache;
mod metadata;
mod preview;
pub(crate) use preview::inspect_magnet;
mod reselect;
mod selection;
pub(crate) use reselect::selection_for_task;
#[cfg(test)]
mod tests;

use super::{
    Command, Event, Protocol,
    capacity::{Capacity, Launch, Slot},
    disk,
};
use crate::model::{PeerPhase, Settings, Status, Submission, Task};
use anyhow::{Context, Result, ensure};
pub(crate) use archived::{forget_archived, purge_outputs, verify_outputs};
use librqbit::limits::LimitsConfig;
use librqbit::storage::StorageFactoryExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, MetadataProgress, Session,
    SessionOptions, TorrentStatsState,
};
use metadata::Metadata;
pub(crate) use metadata::{inspect, magnet_selection, selected_source, source_with_selection};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

#[derive(Serialize, Deserialize)]
struct Job {
    task: Task,
    directory: PathBuf,
    folder: Option<PathBuf>,
    hash: String,
    /// Original metainfo indices, including any gaps for BEP 47 padding.
    #[serde(default)]
    files: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outputs: Option<metadata::Outputs>,
    // A previously known private tracker must stay protected after its URL
    // is stripped from reusable metadata.
    #[serde(default)]
    restrict_trackers: bool,
    #[serde(skip)]
    public_trackers: bool,
    #[serde(skip)]
    checked_history: bool,
    #[serde(skip)]
    lookup: Option<Arc<MetadataProgress>>,
    #[serde(skip)]
    live: Option<Live>,
    #[serde(skip)]
    slot: Option<Slot>,
}

enum Live {
    Resolving(JoinHandle<Result<librqbit::ListOnlyResponse>>),
    Downloading(Arc<ManagedTorrent>),
}

// MDM's four bootstrap hosts answer independently. Keep only our own
// bounded routing cache. Do not publish an incoming port, accept web seeds,
// or start a LAN discovery service when a magnet is pasted.
fn session_options(online: bool) -> SessionOptions {
    SessionOptions {
        dht: online.then(|| librqbit::DhtSessionConfig {
            bootstrap_addrs: Some(
                [
                    "dht.libtorrent.org:25401",
                    "dht.transmissionbt.com:6881",
                    "router.bittorrent.com:6881",
                    "router.utorrent.com:6881",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ),
            port: None,
            persistence: None,
        }),
        disable_local_service_discovery: true,
        disable_trackers: !online,
        disable_network_watch: !online,
        listen: None,
        outbound_utp: online,
        disable_upload: cfg!(test),
        web_seed_filter: Some(Arc::new(|_| false)),
        client_name_and_version: Some("Paperwing/1.0".into()),
        encryption: if online {
            librqbit::EncryptionPolicy::Prefer
        } else {
            librqbit::EncryptionPolicy::Disabled
        },
        peer_filter: online.then(|| Arc::new(dht_cache::public_endpoint) as librqbit::PeerFilter),
        udp_tracker_filter: online
            .then(|| Arc::new(dht_cache::public_endpoint) as librqbit::UdpTrackerAddrFilter),
        ..Default::default()
    }
}

fn persist(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少任务目录")?)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn cache(root: &Path, gid: &str) -> PathBuf {
    root.join(format!("{gid}.torrent"))
}

const METADATA_TIMEOUT: &str = "磁力解析超时（";

// List-only obtains the manifest before any peer-provided paths reach disk.
async fn resolve(
    session: Arc<Session>,
    source: String,
    initial_peers: Vec<SocketAddr>,
    timeout_s: u64,
) -> Result<librqbit::ListOnlyResponse> {
    resolve_watched(session, source, initial_peers, timeout_s, Arc::default()).await
}

async fn resolve_watched(
    session: Arc<Session>,
    source: String,
    initial_peers: Vec<SocketAddr>,
    timeout_s: u64,
    progress: Arc<MetadataProgress>,
) -> Result<librqbit::ListOnlyResponse> {
    let query = session.add_torrent(
        AddTorrent::from_url(source),
        Some(AddTorrentOptions {
            list_only: true,
            initial_peers: Some(initial_peers),
            // The session disables discovery for all offline tests. A call
            // with preselected peers also needs no trackers in loopback QA.
            disable_trackers: cfg!(test) && session.get_dht().is_none(),
            metadata_progress: Some(progress.clone()),
            // Free stuck discovery slots early, keeping the configured
            // overall deadline and normal payload transfer timeouts intact.
            peer_opts: Some(librqbit::PeerConnectionOptions {
                connect_timeout: Some(Duration::from_secs(4)),
                read_write_timeout: Some(Duration::from_secs(6)),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    match resolve_metadata(query, timeout_s).await {
        Err(error) if error.is::<tokio::time::error::Elapsed>() => {
            use std::sync::atomic::Ordering::Relaxed;
            let asked = progress.tried.load(Relaxed) + progress.asked_again.load(Relaxed);
            let handshakes = progress.connected.load(Relaxed);
            let reason = if handshakes > 0 {
                "未收到完整种子信息"
            } else if asked > 0 {
                "没有节点完成握手"
            } else {
                "尚未找到可连接的节点，请检查网络或换用本地种子"
            };
            // A metadata timeout is not necessarily a connection timeout.
            // Keep aggregate counts only, never tracker URLs or peer addresses.
            let mut report = format!(
                "{METADATA_TIMEOUT}{timeout_s} 秒），{reason}\n尝试 {asked} 次 · 握手 {handshakes} 次"
            );
            let (answered, failed) = progress.trackers();
            if answered + failed > 0 {
                report.push_str(&format!(" · Tracker 应答 {answered} 个"));
            }
            if asked > 0 {
                report.push_str(&format!(
                    "\nTCP 接通 {} · uTP 接通 {} · DHT 推荐 {}",
                    progress.tcp.connected.load(Relaxed),
                    progress.utp.connected.load(Relaxed),
                    progress.from_dht.load(Relaxed)
                ));
            }
            use librqbit::PeerFailure;
            let mut detail = PeerFailure::ALL
                .into_iter()
                .filter_map(|why| {
                    let count = progress.failed_for(why);
                    let label = match why {
                        PeerFailure::HungUp => "握手前断开",
                        PeerFailure::NoMetadata => "未提供有效种子信息",
                        PeerFailure::Closed => "握手后断开",
                        PeerFailure::Silent => "等待回复超时",
                        PeerFailure::Refused => "拒绝连接",
                        PeerFailure::NoAnswer => "连接无应答",
                        PeerFailure::Unreachable => "网络不可达",
                        PeerFailure::Blocked => "本机拒绝连接",
                        PeerFailure::Proxy => "代理连接失败",
                        PeerFailure::Encryption => "加密协商失败",
                        PeerFailure::WrongTorrent => "任务或节点标识不符",
                        PeerFailure::Other => "其他连接错误",
                    };
                    (count > 0).then(|| (count, format!("{label} {count}")))
                })
                .collect::<Vec<_>>();
            detail.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
            if !detail.is_empty() {
                report.push('\n');
                report.push_str(
                    &detail
                        .into_iter()
                        .map(|(_, s)| s)
                        .collect::<Vec<_>>()
                        .join(" · "),
                );
            }
            if handshakes == 0
                && progress.failed_for(PeerFailure::HungUp) > 0
                && progress.utp.tried.load(Relaxed) > 0
                && progress.utp.connected.load(Relaxed) == 0
            {
                report.push_str("\n请检查网络或代理是否允许 BT 和 UDP 连接");
            }
            anyhow::bail!("{report}")
        }
        other => other,
    }
}

async fn resolve_metadata(
    query: impl Future<Output = Result<AddTorrentResponse>>,
    timeout_s: u64,
) -> Result<librqbit::ListOnlyResponse> {
    match tokio::time::timeout(Duration::from_secs(timeout_s), query)
        .await
        .with_context(|| format!("获取磁力任务信息超时（{timeout_s} 秒）"))??
    {
        AddTorrentResponse::ListOnly(info) => Ok(info),
        _ => anyhow::bail!("无法获取种子信息"),
    }
}

impl Job {
    fn pending(&self) -> bool {
        matches!(
            self.task.status,
            Status::Paused | Status::Waiting | Status::Active
        )
    }

    fn new(root: &Path, request: Submission, others: &[Self]) -> Result<Self> {
        ensure!(request.directory.is_absolute(), "请选择完整的下载目录");
        let gid = format!("bt-{}", uuid::Uuid::new_v4().simple());
        let mut restrict_trackers;
        let (hash, name, total, bytes, files) = if request.source.starts_with("magnet:") {
            let (hash, name, files) = metadata::magnet(&request.source)?;
            ensure!(
                request.files.is_none() || request.files == files,
                "磁力链接与文件选择不一致"
            );
            restrict_trackers =
                url::Url::parse(&request.source)?
                    .query_pairs()
                    .any(|(key, value)| {
                        key.eq_ignore_ascii_case("tr")
                            && super::magnet_sources::sensitive_tracker(&value)
                    });
            if let Some((bytes, meta)) =
                archived::find(root, &hash, others).or_else(|| preview::known(root, &hash))
            {
                let total = meta.selected_size(files.as_deref())?;
                restrict_trackers |= meta.restrict_trackers;
                (hash, meta.name, total, Some(bytes), files)
            } else {
                (hash, name, 0, None, files)
            }
        } else {
            let path = Path::new(&request.source);
            ensure!(
                path.is_absolute() && request.source.to_ascii_lowercase().ends_with(".torrent"),
                "需要磁力链接或种子文件"
            );
            let bytes = metadata::read(path)?;
            let meta = Metadata::parse(&bytes)?;
            restrict_trackers = meta.restrict_trackers;
            let files = meta.local_selection(request.files)?;
            let total = meta.selected_size(files.as_deref())?;
            (meta.hash, meta.name, total, Some(bytes), files)
        };
        ensure!(
            !others.iter().any(|j| j.hash == hash && j.pending()),
            "已有相同内容的 BT 任务"
        );
        if let Some(bytes) = bytes {
            persist(&cache(root, &gid), &bytes)?;
        }
        Ok(Self {
            task: Task {
                gid,
                path: request.directory.join(&name),
                status: if request.paused {
                    Status::Paused
                } else {
                    Status::Waiting
                },
                created: chrono::Utc::now().timestamp(),
                name,
                total,
                source: request.source,
                ..Task::default()
            },
            directory: request.directory,
            folder: None,
            hash,
            files,
            outputs: None,
            restrict_trackers,
            public_trackers: false,
            checked_history: true,
            lookup: None,
            live: None,
            slot: None,
        })
    }

    fn set_status(&mut self, status: Status) {
        if matches!(status, Status::Error | Status::Paused) {
            self.checked_history = false;
        }
        self.task.status = status;
        self.task.speed = 0;
        self.task.upload = 0;
        self.task.connections = 0;
        self.task.peers = None;
        self.task.diagnostics = None;
    }

    fn verified_size(&self, meta: &Metadata) -> Result<u64> {
        ensure!(meta.hash == self.hash, "种子信息与原任务不一致");
        let total = meta.selected_size(self.files.as_deref())?;
        // A legacy unfiltered total can include padding. A smaller saved
        // payload must never turn into a larger transfer after a restart.
        ensure!(
            self.task.total == 0 || total <= self.task.total,
            "种子文件选择与原任务不一致"
        );
        Ok(total)
    }

    // Check the same ownership proof on admission and again immediately before
    // the engine opens the files. A job may wait for a slot between these steps.
    fn validate_retry(&self, root: &Path) -> Result<()> {
        let path = cache(root, &self.task.gid);
        let from_disk = path.try_exists()?;
        if !from_disk && self.task.source.starts_with("magnet:") {
            ensure!(
                metadata::magnet(&self.task.source)?.0 == self.hash,
                "磁力链接无效"
            );
            if let Some(folder) = &self.folder {
                self.check_folder(folder)?;
            }
            return Ok(());
        }
        let bytes = if from_disk {
            detail::check_root(root)?;
            detail::read(&path, metadata::MAX_META)?
        } else {
            // A lost cache may be rebuilt only from the original local
            // torrent and only if its content still matches the task.
            let source = Path::new(&self.task.source);
            ensure!(
                source.is_absolute() && self.task.source.to_ascii_lowercase().ends_with(".torrent"),
                "种子路径无效"
            );
            metadata::read(source)?
        };
        let meta = Metadata::parse(&bytes)?;
        self.verified_size(&meta)?;
        if let Some(folder) = &self.folder {
            if self.outputs.is_some() {
                self.resume_outputs(&meta, folder, self.files.as_deref())?;
            } else {
                meta.check_resume(folder, &self.task.gid, self.files.as_deref())?;
            }
        }
        if !from_disk {
            persist(&path, &bytes)?;
        }
        Ok(())
    }

    async fn begin(
        &mut self,
        root: &Path,
        session: &Arc<Session>,
        magnet_timeout_s: u64,
        public_trackers: bool,
    ) -> Result<()> {
        let path = cache(root, &self.task.gid);
        self.set_status(Status::Active);
        self.public_trackers = public_trackers;
        let magnet = self.task.source.starts_with("magnet:");
        if magnet {
            // Revalidate the original identity before any network operation.
            let (hash, _, files) = metadata::magnet(&self.task.source)?;
            ensure!(hash == self.hash && files == self.files, "磁力链接无效");
        }
        if magnet && !path.try_exists()? {
            let source = if self.public_trackers && !self.restrict_trackers {
                super::magnet_sources::supplement(&self.task.source)
            } else {
                self.task.source.clone()
            };
            self.task.peers = Some(PeerPhase::Resolving);
            let progress = Arc::<MetadataProgress>::default();
            self.lookup = Some(progress.clone());
            self.live = Some(Live::Resolving(tokio::spawn(resolve_watched(
                session.clone(),
                source,
                vec![],
                magnet_timeout_s,
                progress,
            ))));
            Ok(())
        } else {
            detail::check_root(root)?;
            let mut bytes = detail::read(&path, metadata::MAX_META)?;
            if magnet {
                // Old per-job caches may contain trackers from a previous
                // resolution. Only this submission can supply announce URLs.
                self.restrict_trackers |= Metadata::parse(&bytes)?.restrict_trackers;
                bytes = archived::info_only(&bytes, &self.hash)?;
            }
            let peers = if magnet && !self.restrict_trackers && self.public_trackers {
                preview::recent_peers(root, &self.hash)
            } else {
                Vec::new()
            };
            self.start_bytes(session, bytes, peers).await
        }
    }

    fn transfer_trackers(&self, meta: &Metadata) -> Result<Vec<String>> {
        let magnet = self.task.source.starts_with("magnet:");
        let mut trackers = if magnet {
            librqbit::Magnet::parse(&self.task.source)?.trackers
        } else {
            Vec::new() // librqbit reads original local torrent trackers itself.
        };
        if self.public_trackers && !self.restrict_trackers && !meta.restrict_trackers {
            let local;
            let source = if magnet {
                self.task.source.as_str()
            } else {
                local = format!("magnet:?xt=urn:btih:{}", meta.hash);
                &local
            };
            trackers.extend(super::magnet_sources::extra_trackers(source));
        }
        Ok(trackers)
    }

    async fn start_bytes(
        &mut self,
        session: &Arc<Session>,
        bytes: Vec<u8>,
        peers: Vec<SocketAddr>,
    ) -> Result<()> {
        let meta = Metadata::parse(&bytes)?;
        let total = self.verified_size(&meta)?;
        let trackers = self.transfer_trackers(&meta)?;
        // Only verified metadata establishes a magnet's size. Keep it on
        // failure so the saved job can explain the shortage and retry.
        self.task.total = total;
        self.task.name.clone_from(&meta.name);
        let resume = self.folder.is_some();
        let (folder, outputs) = match &self.folder {
            Some(folder) => {
                let (existing, outputs) =
                    self.resume_outputs(&meta, folder, self.files.as_deref())?;
                disk::check(folder, total.saturating_sub(existing.allocated))?;
                (folder.clone(), outputs)
            }
            None => {
                self.task.path = self.directory.join(&meta.name);
                disk::check(&self.directory, total)?;
                let folder = meta.allocate(&self.directory, &self.task.gid)?;
                let outputs = metadata::Outputs::new(&folder)?;
                (folder, outputs)
            }
        };
        self.task.path = meta.output(&folder);
        let plan = selection::Selection {
            folder: folder.clone(),
            indices: self.files.clone(),
            outputs: Arc::new(std::sync::Mutex::new(outputs)),
        };
        let options = AddTorrentOptions {
            output_folder: Some(folder.to_str().context("目录编码无效")?.to_owned()),
            overwrite: resume,
            only_files: self.files.clone(),
            storage_factory: Some(plan.clone().boxed()),
            initial_peers: Some(peers),
            trackers: Some(trackers),
            // Mirror the lookup's isolation rule. Only explicit, ignored
            // network probes opt into a session with public DHT enabled.
            disable_trackers: cfg!(test) && session.get_dht().is_none(),
            ..Default::default()
        };
        let result = session
            .add_torrent(AddTorrent::from_bytes(bytes), Some(options))
            .await;
        // Storage initialization can fail after creating a subset. Retain
        // only those exclusive creations, never the path that collided.
        let mut outputs = plan.outputs()?.clone();
        if !matches!(result, Ok(AddTorrentResponse::Added(..))) {
            if !resume && outputs.files.is_empty() {
                metadata::release_marker(&folder, &self.task.gid);
            } else {
                outputs.closed();
                self.outputs = Some(outputs);
                self.folder = Some(folder.clone());
            }
        } else {
            self.outputs = Some(outputs);
        }
        match result? {
            AddTorrentResponse::Added(_, handle) => {
                self.folder = Some(folder);
                self.task.peers = Some(PeerPhase::Checking);
                self.live = Some(Live::Downloading(handle));
            }
            _ => anyhow::bail!("已有相同内容的 BT 任务"),
        }
        Ok(())
    }

    async fn poll(&mut self, root: &Path, session: &Arc<Session>) -> Result<bool> {
        use crate::model::{BtDiagnostics, TransferDiagnostics};
        use std::sync::atomic::Ordering::Relaxed;
        // Keep the resolver sample when handing over to the data connection.
        // The two phases measure different events, including on the same peer.
        if let Some(p) = self.lookup.as_ref() {
            self.task.diagnostics = Some(TransferDiagnostics::Bt(BtDiagnostics {
                attempts: p
                    .tried
                    .load(Relaxed)
                    .saturating_add(p.asked_again.load(Relaxed)),
                handshakes: p.connected.load(Relaxed),
                trackers: p.trackers().0,
                tracker_peers: p.from_trackers.load(Relaxed),
                dht_peers: p.from_dht.load(Relaxed),
                tcp: p.tcp.connected.load(Relaxed),
                utp: p.utp.connected.load(Relaxed),
                ..Default::default()
            }));
        }
        match self.live.as_mut() {
            Some(Live::Resolving(handle)) if handle.is_finished() => {
                self.lookup = None;
                let info = handle.await??;
                ensure!(
                    self.hash == info.info_hash.as_string(),
                    "磁力链接与种子不匹配"
                );
                let bytes = archived::info_only(&info.torrent_bytes, &self.hash)?;
                self.verified_size(&Metadata::parse(&bytes)?)?;
                persist(&cache(root, &self.task.gid), &bytes)?;
                self.start_bytes(session, bytes, info.seen_peers).await?;
                return Ok(true);
            }
            Some(Live::Resolving(_)) => {
                if let Some(p) = &self.lookup {
                    let attempted = p
                        .tried
                        .load(Relaxed)
                        .saturating_add(p.asked_again.load(Relaxed));
                    let answered = p.connected.load(Relaxed);
                    self.task.peers = Some(if attempted == 0 {
                        PeerPhase::Resolving
                    } else {
                        PeerPhase::Metadata {
                            attempted,
                            answered,
                        }
                    });
                }
            }
            Some(Live::Downloading(handle)) => {
                let stats = handle.stats();
                if matches!(stats.state, TorrentStatsState::Error) {
                    anyhow::bail!("{}", stats.error.unwrap_or_else(|| "种子下载失败".into()));
                }
                if !matches!(stats.state, TorrentStatsState::Initializing { .. }) {
                    // The wire total includes pieces shared with skipped files.
                    // Show the verified bytes for precisely the selected files.
                    self.task.done = if let Some(indices) = &self.files {
                        indices
                            .iter()
                            .filter_map(|id| stats.file_progress.get(*id))
                            .copied()
                            .sum::<u64>()
                            .min(self.task.total)
                    } else {
                        stats.progress_bytes.min(self.task.total)
                    };
                }
                if stats.finished {
                    // Release peers as soon as verification completes.
                    self.stop(Some(session)).await?;
                    self.task.done = self.task.total;
                    self.set_status(Status::Complete);
                    return Ok(true);
                }
                self.task.peers = Some(
                    if matches!(stats.state, TorrentStatsState::Initializing { .. }) {
                        PeerPhase::Checking
                    } else {
                        PeerPhase::Sharing
                    },
                );
                if let Some(live) = stats.live {
                    let prior = match self.task.diagnostics {
                        Some(TransferDiagnostics::Bt(d)) => d,
                        _ => BtDiagnostics::default(),
                    };
                    let peers = &live.snapshot.peer_stats;
                    self.task.diagnostics = Some(TransferDiagnostics::Bt(BtDiagnostics {
                        connected: peers.live,
                        connecting: peers.connecting,
                        queued: peers.queued,
                        ..prior
                    }));
                    self.task.speed = (live.download_speed.mbps * 1048576.) as u64;
                    self.task.upload = (live.upload_speed.mbps * 1048576.) as u64;
                    self.task.connections = live.snapshot.peer_stats.live;
                    if self.task.connections == 0 && live.snapshot.peer_stats.connecting > 0 {
                        self.task.peers =
                            Some(PeerPhase::Connecting(live.snapshot.peer_stats.connecting));
                    }
                }
            }
            _ => {}
        }
        Ok(false)
    }

    async fn stop(&mut self, session: Option<&Arc<Session>>) -> Result<()> {
        self.lookup = None;
        match self.live.take() {
            Some(Live::Resolving(handle)) => {
                // A resolver may still have peer connections open. Wait for
                // cancellation before lending its slot to another task.
                if !handle.is_finished() {
                    handle.abort();
                    let _ = handle.await;
                }
            }
            Some(Live::Downloading(handle)) => {
                // false keeps user data intact. Re-adding verifies pieces again.
                session
                    .context("缺少 BT 会话")?
                    .delete(handle.id().into(), false)
                    .await?;
                if let Some(outputs) = &mut self.outputs {
                    outputs.closed();
                }
            }
            None => {}
        }
        self.slot = None;
        Ok(())
    }

    fn release_marker(&self) {
        if let Some(folder) = &self.folder
            && self.check_folder(folder).is_ok()
        {
            metadata::release_marker(folder, &self.task.gid);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved<T> {
    version: u32,
    jobs: T,
}

const FORMAT: u32 = 1;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(350);
const RESOLVER_INTERVAL: Duration = Duration::from_millis(25);

struct Queue {
    capacity: Capacity,
    root: PathBuf,
    jobs: Vec<Job>,
    settings: Settings,
    session: Option<Arc<Session>>,
    applied_limits: LimitsConfig,
}

const BT_MIN_RATE: u32 = 16 * 1024;

fn limit(value: u64) -> Option<NonZeroU32> {
    // rqbit's quota couples its per-second rate to its burst capacity.
    // Requesting a block larger than the burst fails instead of waiting.
    NonZeroU32::new(value.min(u32::MAX as u64) as u32)
        .map(|n| n.max(NonZeroU32::new(BT_MIN_RATE).expect("nonzero block")))
}

impl Queue {
    fn load(root: PathBuf, launch: impl Into<Launch>) -> Result<Self> {
        let Launch { settings, capacity } = launch.into();
        fs::create_dir_all(&root)?;
        let path = root.join("queue.json");
        let mut jobs = if path.try_exists()? {
            let saved: Saved<Vec<Job>> = serde_json::from_slice(&fs::read(&path)?)
                .context("BT 任务记录损坏，原文件已保留")?;
            ensure!(saved.version == FORMAT, "不支持的 BT 队列版本");
            saved.jobs
        } else {
            Vec::new()
        };
        let mut ids = HashSet::new();
        for job in &mut jobs {
            ensure!(
                ids.insert(job.task.gid.clone())
                    && job.task.gid.strip_prefix("bt-").is_some_and(
                        |id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
                    ),
                "BT 任务编号无效"
            );
            ensure!(
                job.directory.is_absolute()
                    && job
                        .folder
                        .as_ref()
                        .is_none_or(|p| p.parent() == Some(&job.directory)),
                "BT 保存路径无效"
            );
            if let Some(files) = &job.files {
                ensure!(
                    !files.is_empty() && files.windows(2).all(|p| p[0] < p[1]),
                    "BT 任务的文件选择已损坏"
                );
            }
            if job.task.source.starts_with("magnet:") {
                let url = url::Url::parse(&job.task.source)?;
                ensure!(
                    magnet_selection(&url)? == job.files,
                    "磁力链接与已保存的文件选择不一致"
                );
            }
            if job.task.status == Status::Active {
                job.set_status(Status::Waiting);
            }
        }
        let mut queue = Self {
            capacity,
            root,
            jobs,
            settings,
            session: None,
            applied_limits: LimitsConfig::default(),
        };
        queue.restore_verified_timeouts();
        Ok(queue)
    }

    // A verified info dictionary can become available after the failed lookup.
    // Reconcile only an untouched metadata timeout. A recovered job must not
    // start a transfer, claim the destination or displace another pending job.
    fn restore_verified_timeouts(&mut self) {
        if !self
            .jobs
            .iter()
            .any(|job| job.task.error.starts_with(METADATA_TIMEOUT))
            || detail::check_root(&self.root).is_err()
        {
            return;
        }
        let mut pending: HashSet<_> = self
            .jobs
            .iter()
            .filter(|job| job.pending())
            .map(|job| job.hash.clone())
            .collect();
        let mut changed = Vec::new();
        for (index, job) in self.jobs.iter_mut().enumerate() {
            if job.task.status != Status::Error
                || !job.task.error.starts_with(METADATA_TIMEOUT)
                || !job.task.source.starts_with("magnet:?")
                || job.task.done != 0
                || job.task.total != 0
                || job.folder.is_some()
                || pending.contains(&job.hash)
            {
                continue;
            }
            let Ok((_, meta)) = archived::checked(&cache(&self.root, &job.task.gid), &job.hash)
            else {
                continue;
            };
            if !matches!(crate::model::magnet_key(&job.task.source),
                Some((hash, files)) if hash.as_string() == job.hash && files == job.files)
            {
                continue;
            }
            let Ok(total) = job.verified_size(&meta) else {
                continue;
            };
            changed.push((index, job.task.clone(), job.restrict_trackers));
            pending.insert(job.hash.clone());
            job.restrict_trackers |= meta.restrict_trackers;
            job.task.total = total;
            job.task.path = job.directory.join(&meta.name);
            job.task.name = meta.name;
            job.task.error.clear();
            job.set_status(Status::Paused);
        }
        if !changed.is_empty() && self.save().is_err() {
            for (index, task, restricted) in changed {
                self.jobs[index].task = task;
                self.jobs[index].restrict_trackers = restricted;
            }
        }
    }

    fn save(&self) -> Result<()> {
        persist(
            &self.root.join("queue.json"),
            &serde_json::to_vec(&Saved {
                version: FORMAT,
                jobs: &self.jobs,
            })?,
        )
    }

    fn snapshot(&self, events: &Sender<Event>) -> Result<()> {
        events.send(Event::Snapshot(
            self.jobs.iter().map(|j| j.task.clone()).collect(),
        ))?;
        Ok(())
    }

    fn apply_limits(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        let scheduled = self
            .settings
            .extra
            .schedule
            .limit_now(self.settings.download_limit);
        let download = limit(scheduled);
        let upload = limit(self.settings.upload_limit);
        // Each setter replaces its token bucket with a full one. Only touch
        // the direction whose effective quota changed, including at midnight.
        if self.applied_limits.download_bps != download {
            session.ratelimits.set_download_bps(download);
            self.applied_limits.download_bps = download;
        }
        if self.applied_limits.upload_bps != upload {
            session.ratelimits.set_upload_bps(upload);
            self.applied_limits.upload_bps = upload;
        }
    }

    async fn configure(&mut self, settings: Settings) -> Result<()> {
        // Keep the earliest active jobs. A metadata lookup occupies a slot
        // exactly like a torrent whose payload is already downloading.
        self.capacity.resize(settings.concurrent);
        let mut changed = false;
        for job in self
            .jobs
            .iter_mut()
            .filter(|job| job.live.is_some() && !job.slot.as_ref().is_some_and(Slot::retained))
        {
            job.stop(self.session.as_ref()).await?;
            job.set_status(Status::Waiting);
            changed = true;
        }
        if changed {
            self.save()?;
        }
        for job in &mut self.jobs {
            job.public_trackers = settings.extra.network.public_trackers;
        }
        self.settings = settings;
        self.apply_limits();
        Ok(())
    }

    // An unresolved job may predate cross-job cache reuse. On restart or
    // retry, check for a matching manifest before opening the network session.
    fn recover_manifest(&mut self, index: usize) -> Result<()> {
        let job = &self.jobs[index];
        if job.checked_history || !job.task.source.starts_with("magnet:") {
            return Ok(());
        }
        let path = cache(&self.root, &job.task.gid);
        if !path.try_exists()?
            && let Some((bytes, meta)) = archived::find(&self.root, &job.hash, &self.jobs)
                .or_else(|| preview::known(&self.root, &job.hash))
        {
            let (hash, _, files) = metadata::magnet(&job.task.source)?;
            ensure!(job.hash == hash && job.files == files, "磁力链接无效");
            job.verified_size(&meta)?;
            persist(&path, &bytes)?;
            self.jobs[index].restrict_trackers |= meta.restrict_trackers;
        }
        self.jobs[index].checked_history = true;
        Ok(())
    }

    async fn tick(&mut self) -> Result<()> {
        self.apply_limits();
        let mut dirty = false;
        let mut release = Vec::new();
        if let Some(session) = &self.session {
            for (index, job) in self.jobs.iter_mut().enumerate() {
                if job.live.is_none() {
                    continue;
                }
                match job.poll(&self.root, session).await {
                    Ok(changed) => dirty |= changed,
                    Err(error) => {
                        job.stop(Some(session)).await?;
                        job.set_status(Status::Error);
                        job.task.error = format!("{error:#}");
                        dirty = true;
                    }
                }
                if job.task.status == Status::Complete {
                    release.push(index);
                }
            }
        }
        let mut blocked = false;
        for index in 0..self.jobs.len() {
            if self.jobs[index].task.status != Status::Waiting {
                continue;
            }
            // Claim before starting peer discovery, not after the first piece.
            let Some(slot) = self.capacity.acquire(Protocol::Bt) else {
                blocked = true;
                break;
            };
            dirty = true;
            if let Err(error) = self.recover_manifest(index) {
                let job = &mut self.jobs[index];
                job.set_status(Status::Error);
                job.task.error = format!("{error:#}");
                continue;
            }
            if self.session.is_none() {
                let options = session_options(!cfg!(test));
                match Session::new_with_opts(self.root.clone(), options).await {
                    Ok(session) => {
                        dht_cache::restore(&self.root, &session);
                        self.session = Some(session);
                    }
                    Err(error) => {
                        // A machine without a usable UDP socket can still
                        // download HTTP files. Keep the router alive.
                        for job in self
                            .jobs
                            .iter_mut()
                            .filter(|j| j.task.status == Status::Waiting)
                        {
                            job.set_status(Status::Error);
                            job.task.error = format!("无法启动 BT 下载：{error:#}");
                        }
                        break;
                    }
                }
                self.apply_limits();
            }
            let session = self.session.as_ref().context("缺少 BT 会话")?;
            let job = &mut self.jobs[index];
            // A failed start drops this slot immediately. Keep looking for
            // another eligible job instead of stranding the rest of the queue.
            match job
                .begin(
                    &self.root,
                    session,
                    self.settings.extra.network.magnet_timeout_s,
                    self.settings.extra.network.public_trackers,
                )
                .await
            {
                Ok(()) => job.slot = Some(slot),
                Err(error) => {
                    job.set_status(Status::Error);
                    job.task.error = format!("{error:#}");
                }
            }
        }
        if !blocked {
            self.capacity.idle(Protocol::Bt);
        }
        if self.jobs.iter().all(|j| j.live.is_none())
            && let Some(session) = self.take_session()
        {
            session.cancellation_token().cancel();
        }
        if dirty {
            self.save()?;
            // A crash between completion and committing the queue must never
            // remove the ownership proof needed for safe recovery.
            for index in release {
                self.jobs[index].release_marker();
            }
        }
        Ok(())
    }

    async fn apply(&mut self, command: Command, events: &Sender<Event>) -> Result<()> {
        match command {
            Command::Add(batch) => {
                let mut added = vec![];
                for request in batch {
                    match Job::new(&self.root, request, &self.jobs) {
                        Ok(job) => {
                            added.push(job.task.gid.clone());
                            self.jobs.push(job);
                        }
                        Err(error) => events.send(Event::Error(format!("{error:#}")))?,
                    }
                }
                self.save()?;
                events.send(Event::Added(added))?;
            }
            Command::Remove(gids) => {
                let mut removed = vec![];
                for gid in gids {
                    if let Some(index) = self.jobs.iter().position(|j| j.task.gid == gid) {
                        self.jobs[index].stop(self.session.as_ref()).await?;
                        removed.push(self.jobs.remove(index));
                    }
                }
                self.save()?;
                for job in &removed {
                    let _ = archived::retain(&self.root, job);
                    job.release_marker();
                    let _ = fs::remove_file(cache(&self.root, &job.task.gid));
                }
                events.send(Event::Removed(
                    removed.into_iter().map(|j| j.task.gid).collect(),
                ))?;
            }
            Command::Pause(gids) => {
                for job in &mut self.jobs {
                    if gids.contains(&job.task.gid) && job.task.status.is_running() {
                        job.stop(self.session.as_ref()).await?;
                        job.set_status(Status::Paused);
                    }
                }
                self.save()?;
            }
            Command::Resume(gids) => {
                let requested: HashSet<_> = gids.into_iter().collect();
                let mut reserved: HashSet<_> = self
                    .jobs
                    .iter()
                    .filter(|job| job.pending())
                    .map(|job| job.hash.clone())
                    .collect();
                let mut changed = Vec::new();
                for (index, job) in self.jobs.iter_mut().enumerate() {
                    if !requested.contains(&job.task.gid)
                        || !matches!(job.task.status, Status::Paused | Status::Error)
                    {
                        continue;
                    }
                    if job.task.status == Status::Error {
                        if reserved.contains(&job.hash) {
                            events.send(Event::Error("已有相同内容的 BT 任务".into()))?;
                            continue;
                        }
                        if let Err(error) = job.validate_retry(&self.root) {
                            events.send(Event::Error(format!("无法重试：{error:#}")))?;
                            continue;
                        }
                        reserved.insert(job.hash.clone());
                    }
                    changed.push((index, job.task.clone()));
                    job.task.error.clear();
                    job.set_status(Status::Waiting);
                }
                if !changed.is_empty()
                    && let Err(error) = self.save()
                {
                    for (index, task) in changed {
                        self.jobs[index].task = task;
                    }
                    events.send(Event::Error(format!("无法保存 BT 任务：{error:#}")))?;
                }
            }
            Command::SetHttpLimit { .. } => {
                events.send(Event::Error("BT 任务不支持 HTTP 连接上限".into()))?;
            }
            Command::SelectFiles { gid, files } => {
                if let Err(error) = self.select_files(&gid, files).await {
                    events.send(Event::Error(format!("无法更改 BT 文件选择：{error:#}")))?;
                }
            }
            Command::Configure(settings) => {
                let event = match self.configure(settings.clone()).await {
                    Ok(()) => Event::Configured(settings),
                    Err(error) => Event::ConfigureFailed(format!("{error:#}")),
                };
                events.send(event)?;
            }
            Command::ChangeSource { gid, .. } => events.send(Event::SourceChangeFailed {
                gid,
                error: "BT 任务不支持换源".into(),
            })?,
            Command::Shutdown | Command::Restart => {}
        }
        Ok(())
    }

    // Idle, shutdown and worker failure all take the same final snapshot
    // before cancelling the DHT. The optional cache must never block a job.
    fn take_session(&mut self) -> Option<Arc<Session>> {
        let session = self.session.take()?;
        self.applied_limits = LimitsConfig::default();
        dht_cache::save(&self.root, &session);
        Some(session)
    }

    fn wait_for_command(&self, commands: &Receiver<Command>) -> Result<Command, RecvTimeoutError> {
        if self.session.is_none()
            && !self
                .jobs
                .iter()
                .any(|job| job.task.status == Status::Waiting)
        {
            return commands.recv().map_err(|_| RecvTimeoutError::Disconnected);
        }
        // Only poll the pending join handles at the shorter interval. Keep
        // stats, full snapshots and scheduling at the regular cadence.
        let pending: Vec<_> = self
            .jobs
            .iter()
            .filter_map(|job| match &job.live {
                Some(Live::Resolving(handle)) => Some(handle),
                _ => None,
            })
            .collect();
        if pending.is_empty() {
            return commands.recv_timeout(PROGRESS_INTERVAL);
        }
        let deadline = Instant::now() + PROGRESS_INTERVAL;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || pending.iter().any(|handle| handle.is_finished()) {
                return commands.recv_timeout(Duration::ZERO);
            }
            match commands.recv_timeout(left.min(RESOLVER_INTERVAL)) {
                Err(RecvTimeoutError::Timeout) => {}
                other => return other,
            }
        }
    }

    async fn process(
        &mut self,
        commands: &Receiver<Command>,
        events: &Sender<Event>,
    ) -> Result<()> {
        events.send(Event::Ready(format!("BT {}", librqbit::version())))?;
        self.snapshot(events)?;
        loop {
            self.tick().await?;
            self.snapshot(events)?;
            match self.wait_for_command(commands) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Command::Restart) => {
                    events.send(Event::Ready(format!("BT {}", librqbit::version())))?;
                }
                Ok(command) => self.apply(command, events).await?,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        // Do not trust an interrupted writer after a crash. On a clean exit,
        // close and snapshot it just like a pause before resuming next time.
        let mut changed = false;
        for job in &mut self.jobs {
            if matches!(job.live, Some(Live::Downloading(_))) {
                job.stop(self.session.as_ref()).await?;
                job.set_status(Status::Waiting);
                changed = true;
            }
        }
        if changed {
            self.save()?;
        }
        Ok(())
    }
}

pub(super) fn run(
    data_dir: PathBuf,
    launch: impl Into<Launch>,
    commands: Receiver<Command>,
    events: Sender<Event>,
) {
    let run = || -> Result<()> {
        let mut queue = Queue::load(data_dir, launch)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let result = queue.process(&commands, &events).await;
            if let Some(session) = queue.take_session() {
                session.stop().await;
            }
            result
        })
    };
    if let Err(error) = run() {
        let _ = events.send(Event::Offline(format!("BT 引擎异常：{error:#}")));
    }
}
