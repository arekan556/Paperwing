//! Reuse verified info dictionaries across submissions within one profile.
mod outputs;
pub(crate) use outputs::{purge_outputs, verify_outputs};

use super::{Job, Metadata, cache, detail, metadata::MAX_META, persist};
use anyhow::{Context, Result, ensure};
use librqbit::torrent_from_bytes;
use std::{collections::HashSet, fs, path::Path};

const DIRECTORY: &str = "recycled";

fn valid_gid(gid: &str) -> bool {
    gid.strip_prefix("bt-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn filename(name: &str) -> Option<(&str, &str, bool)> {
    let (hash, gid) = name.strip_suffix(".torrent")?.split_once('.')?;
    let restricted = gid.ends_with(".restricted");
    let gid = gid.strip_suffix(".restricted").unwrap_or(gid);
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && valid_gid(gid))
        .then_some((hash, gid, restricted))
}

/// Preserve the exact BEP 9 bytes, including fields unknown to our parser.
/// Outer dictionaries may contain old announce URLs, passkeys and comments.
pub(super) fn info_only(bytes: &[u8], expected: &str) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX_META as usize, "种子超过 10 MB");
    let torrent = torrent_from_bytes(bytes).context("无法解析缓存种子")?;
    ensure!(
        torrent.info_hash.as_string() == expected,
        "缓存种子与磁力链接不匹配"
    );
    Ok([b"d4:info".as_slice(), torrent.info.raw_bytes.as_ref(), b"e"].concat())
}

pub(super) fn checked(path: &Path, hash: &str) -> Result<(Vec<u8>, Metadata)> {
    let bytes = detail::read(path, MAX_META)?;
    let meta = Metadata::parse(&bytes)?;
    ensure!(meta.hash == hash, "缓存种子与磁力链接不匹配");
    Ok((info_only(&bytes, hash)?, meta))
}

/// Never consult another job's original path or payload directory. A missing
/// or unusable optional cache just falls through to normal magnet discovery.
pub(super) fn find(root: &Path, hash: &str, jobs: &[Job]) -> Option<(Vec<u8>, Metadata)> {
    detail::check_root(root).ok()?;
    let live = jobs
        .iter()
        .rev()
        .filter(|j| !j.pending() && j.hash == hash && valid_gid(&j.task.gid));
    for job in live {
        if let Ok((bytes, mut meta)) = checked(&cache(root, &job.task.gid), hash) {
            meta.restrict_trackers |= job.restrict_trackers;
            return Some((bytes, meta));
        }
    }
    let dir = root.join(DIRECTORY);
    detail::check_root(&dir).ok()?;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        if let Some((key, _, restricted)) = name.to_str().and_then(filename)
            && key == hash
            && let Ok((bytes, mut meta)) = checked(&entry.path(), hash)
        {
            meta.restrict_trackers |= restricted;
            return Some((bytes, meta));
        }
    }
    None
}

pub(super) fn retain(root: &Path, job: &Job) -> Result<()> {
    ensure!(valid_gid(&job.task.gid));
    detail::check_root(root)?;
    let dir = root.join(DIRECTORY);
    if !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    detail::check_root(&dir)?;
    let cached = cache(root, &job.task.gid);
    // Unresolved magnets need no metainfo to prove that no writer ran.
    if job.folder.is_none() && job.outputs.is_none() && job.task.done == 0 {
        outputs::retain(&dir, job, None)?;
        if !cached.try_exists()? {
            return Ok(());
        }
    }
    let (bytes, meta) = checked(&cached, &job.hash)?;
    job.verified_size(&meta)?;
    // Retain a privacy veto, never the previous tracker address.
    let restricted = meta.restrict_trackers || job.restrict_trackers;
    let path = dir.join(torrent_name(&meta.hash, &job.task.gid, restricted));
    persist(&path, &bytes)?;
    if job.folder.is_some() {
        outputs::retain(&dir, job, Some((&meta, restricted)))?;
    }
    Ok(())
}

fn torrent_name(hash: &str, gid: &str, restricted: bool) -> String {
    let suffix = if restricted { ".restricted" } else { "" };
    format!("{hash}.{gid}{suffix}.torrent")
}

/// Called only after the history transaction commits. Never use a submitted
/// path or an unchecked id to remove files.
pub(crate) fn forget_archived(profile: &Path, gids: &[String]) {
    let ids: HashSet<_> = gids
        .iter()
        .map(String::as_str)
        .filter(|id| valid_gid(id))
        .collect();
    let dir = profile.join("bt").join(DIRECTORY);
    if ids.is_empty() || detail::check_root(&dir).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(gid) = name.to_str().and_then(|name| {
            name.strip_suffix(outputs::SUFFIX)
                .or_else(|| filename(name).map(|(_, gid, _)| gid))
        }) && ids.contains(gid)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}
