//! Explicit, cancellable metadata lookup. Previewing does not create a transfer,
//! start an upload, touch the download directory or persist a magnet.
use super::*;
use std::{collections::VecDeque, sync::Mutex};
use tokio::sync::watch;

type FileRows = Vec<(usize, String, u64, bool)>;
struct Entry {
    root: PathBuf,
    hash: String,
    added: Instant,
    info: Arc<[u8]>,
    restricted: bool,
    peers: Vec<SocketAddr>,
}

// Keep a short, bounded handoff from the picker to the engine. Only the
// verified info dictionary is retained, never tracker URLs or credentials.
static RECENT: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

pub(super) fn known(root: &Path, hash: &str) -> Option<(Vec<u8>, Metadata)> {
    let (bytes, restricted) = {
        let mut entries = RECENT.lock().ok()?;
        entries.retain(|e| e.added.elapsed() < Duration::from_secs(600));
        let entry = entries.iter().find(|e| e.root == root && e.hash == hash)?;
        (entry.info.clone(), entry.restricted)
    };
    let mut meta = Metadata::parse(&bytes).ok()?;
    if meta.hash != hash {
        return None;
    }
    meta.restrict_trackers |= restricted;
    Some((bytes.to_vec(), meta))
}

pub(super) fn recent_peers(root: &Path, hash: &str) -> Vec<SocketAddr> {
    RECENT
        .lock()
        .ok()
        .and_then(|entries| {
            entries
                .iter()
                .find(|e| {
                    e.root == root
                        && e.hash == hash
                        && !e.restricted
                        && e.added.elapsed() < Duration::from_secs(90)
                })
                .map(|e| e.peers.clone())
        })
        .unwrap_or_default()
}

fn profile_info(root: &Path, hash: &str) -> Option<(Vec<u8>, Metadata)> {
    detail::check_root(root).ok()?;
    let saved = detail::read(&root.join("queue.json"), detail::MAX_QUEUE)
        .ok()
        .and_then(|data| serde_json::from_slice::<Saved<Vec<Job>>>(&data).ok());
    if let Some(saved) = saved
        && saved.version == FORMAT
    {
        for job in saved.jobs.iter().rev().filter(|j| j.hash == hash) {
            if job
                .task
                .gid
                .strip_prefix("bt-")
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                && let Ok((bytes, mut meta)) = archived::checked(&cache(root, &job.task.gid), hash)
            {
                meta.restrict_trackers |= job.restrict_trackers;
                return Some((bytes, meta));
            }
        }
    }
    archived::find(root, hash, &[])
}

fn cancelled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow() || cancel.has_changed().is_err()
}

pub(crate) fn inspect_magnet(
    profile: PathBuf,
    source: String,
    network: crate::preferences::Network,
    mut cancel: watch::Receiver<bool>,
) -> Result<FileRows> {
    ensure!(!cancelled(&cancel), "已取消解析");
    let root = profile.join("bt");
    let source = crate::model::normalize_source(&source)?;
    ensure!(source.starts_with("magnet:?"), "请使用磁力链接");
    let (hash, _, selected) = metadata::magnet(&source)?;
    if let Some((_, meta)) = known(&root, &hash) {
        return meta.picker_rows(selected.as_deref());
    }
    let mut peers = Vec::new();
    let (bytes, meta) = if let Some(info) = profile_info(&root, &hash) {
        info
    } else {
        ensure!(!cancelled(&cancel), "已取消解析");
        // A local metadata regression must not announce a test hash to public
        // peers. Only the explicit public benchmark may fall back to discovery.
        #[cfg(test)]
        ensure!(
            std::env::var("PF_QA_PUBLIC_MAGNET")
                .ok()
                .and_then(|value| crate::model::normalize_source(&value).ok())
                .is_some_and(|approved| approved == source),
            "本地测试缺少已验证的种子缓存，已停止公网查询"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("pf-magnet-preview")
            .enable_all()
            .build()?;
        let query = if network.public_trackers {
            super::super::magnet_sources::supplement(&source)
        } else {
            source
        };
        let result = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.changed() => anyhow::bail!("已取消解析"),
                info = async {
                    let mut options = session_options(true);
                    options.disable_upload = true;
                    let session = Session::new_with_opts(root.clone(),options).await?;
                    let _stop=session.cancellation_token().clone().drop_guard();
                    dht_cache::restore(&root,&session);
                    resolve(session,query,Vec::new(),network.magnet_timeout_s).await
                } => info,
            }
        });
        runtime.shutdown_background();
        let info = result?;
        ensure!(info.info_hash.as_string() == hash, "种子信息与磁力不匹配");
        let original = Metadata::parse(&info.torrent_bytes)?;
        let bytes = archived::info_only(&info.torrent_bytes, &hash)?;
        if !original.restrict_trackers && network.public_trackers {
            peers = info
                .seen_peers
                .into_iter()
                .filter(|a| dht_cache::public_endpoint(*a))
                .take(128)
                .collect();
        }
        (bytes, original)
    };
    let rows = meta.picker_rows(selected.as_deref())?;
    ensure!(!cancelled(&cancel), "已取消解析");
    if let Ok(mut cache) = RECENT.lock() {
        cache.retain(|e| {
            (e.root != root || e.hash != hash) && e.added.elapsed() < Duration::from_secs(600)
        });
        cache.push_front(Entry {
            root,
            hash,
            info: bytes.into(),
            added: Instant::now(),
            restricted: meta.restrict_trackers,
            peers,
        });
        cache.truncate(4);
    }
    Ok(rows)
}
