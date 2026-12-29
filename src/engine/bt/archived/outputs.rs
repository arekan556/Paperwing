//! Preserve only identities acquired by the BT writer. Reconstruct paths
//! from the checked info dictionary, never a directory walk or user input.
use super::{DIRECTORY, Job, Metadata, checked, detail, persist, torrent_name, valid_gid};
use crate::{
    engine::bt::metadata::{Identity, Outputs},
    model::{Status, Task},
    storage::output::{self, Stamp},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) const SUFFIX: &str = ".outputs.json";
const VERSION: u8 = 1;
const UNVERIFIED: &str = "无法核实 BT 下载文件的归属，已保留文件。可仅删除任务记录";

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u8,
    gid: String,
    created: i64,
    path: PathBuf,
    // An explicit empty manifest distinguishes a never-started task from a
    // missing or old manifest. Never infer ownership from a proposed name.
    payload: Contents,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Contents {
    Empty,
    Files(Payload),
}

#[derive(Serialize, Deserialize)]
struct Payload {
    hash: String,
    restricted: bool,
    folder: PathBuf,
    outputs: Outputs,
}

fn missing(err: &anyhow::Error) -> bool {
    err.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == ErrorKind::NotFound)
}

impl Payload {
    fn validate(&self, task: &Task, meta: &Metadata) -> Result<()> {
        ensure!(
            self.hash == meta.hash
                && meta.name == task.name
                && meta.output(&self.folder) == task.path,
            UNVERIFIED
        );
        if task.source.starts_with("magnet:") {
            ensure!(
                crate::model::magnet_key(&task.source)
                    .is_some_and(|(hash, _)| hash.as_string() == self.hash),
                UNVERIFIED
            );
        } else {
            ensure!(
                Path::new(&task.source).is_absolute()
                    && task.source.to_ascii_lowercase().ends_with(".torrent"),
                UNVERIFIED
            );
        }
        ensure!(
            self.outputs
                .stamps
                .keys()
                .all(|id| self.outputs.files.contains_key(id)),
            UNVERIFIED
        );
        // Iterate all previously opened wire indices, including deselected
        // ones. A missing stamp never grants authority over an existing file.
        for &id in self.outputs.files.keys() {
            let (relative, len) = meta.payload(id)?;
            let path = self.folder.join(relative);
            ensure!(
                !path.to_string_lossy().eq_ignore_ascii_case(&task.source),
                "不能删除原种子文件"
            );
            if let Some(stamp) = self.outputs.stamps.get(&id) {
                self.outputs
                    .verify(id, Identity::from(stamp))
                    .context(UNVERIFIED)?;
                ensure!(stamp.len() <= len, UNVERIFIED);
            }
        }
        Ok(())
    }
}

pub(super) fn retain(dir: &Path, job: &Job, verified: Option<(&Metadata, bool)>) -> Result<()> {
    let payload = if let Some((meta, restricted)) = verified {
        let folder = job.folder.as_ref().context(UNVERIFIED)?;
        ensure!(folder.parent() == Some(&job.directory), UNVERIFIED);
        let outputs = job.outputs.as_ref().context(UNVERIFIED)?;
        let payload = Payload {
            hash: meta.hash.clone(),
            restricted,
            folder: folder.clone(),
            outputs: outputs.clone(),
        };
        payload.validate(&job.task, meta)?;
        Contents::Files(payload)
    } else {
        ensure!(
            job.folder.is_none() && job.outputs.is_none() && job.task.done == 0,
            UNVERIFIED
        );
        Contents::Empty
    };
    let manifest = Manifest {
        version: VERSION,
        gid: job.task.gid.clone(),
        created: job.task.created,
        path: job.task.path.clone(),
        payload,
    };
    persist(
        &dir.join(format!("{}{SUFFIX}", manifest.gid)),
        &serde_json::to_vec(&manifest)?,
    )
}

fn checked_outputs(profile: &Path, task: &Task) -> Result<Vec<(PathBuf, Stamp)>> {
    ensure!(
        task.status == Status::Removed && valid_gid(&task.gid),
        "仅可删除回收站中的 BT 任务文件"
    );
    let dir = profile.join("bt").join(DIRECTORY);
    let manifest = dir.join(format!("{}{SUFFIX}", task.gid));
    let bytes = match detail::check_root(&dir)
        .and_then(|()| detail::read(&manifest, 64 * 1024 * 1024))
    {
        Ok(bytes) => bytes,
        // A legacy history row can only be dismissed as already gone if
        // even its original destination is absent on a checked local drive.
        Err(err) if missing(&err) && detail::check_root(&task.path).is_err_and(|e| missing(&e)) => {
            return Ok(Vec::new());
        }
        Err(_) => anyhow::bail!(UNVERIFIED),
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).context(UNVERIFIED)?;
    ensure!(
        manifest.version == VERSION
            && manifest.gid == task.gid
            && manifest.created == task.created
            && manifest.path == task.path,
        UNVERIFIED
    );
    let Contents::Files(payload) = manifest.payload else {
        return Ok(Vec::new());
    };
    ensure!(
        payload.hash.len() == 40 && payload.hash.bytes().all(|b| b.is_ascii_hexdigit()),
        UNVERIFIED
    );
    let torrent = dir.join(torrent_name(&payload.hash, &task.gid, payload.restricted));
    let (_, meta) = checked(&torrent, &payload.hash).context(UNVERIFIED)?;
    payload.validate(task, &meta)?;
    if let Err(err) = detail::check_root(&payload.folder) {
        if missing(&err) {
            return Ok(Vec::new());
        }
        return Err(err).context(UNVERIFIED);
    }
    payload
        .outputs
        .check_folder(&payload.folder)
        .context(UNVERIFIED)?;

    let mut files = Vec::new();
    for &id in payload.outputs.files.keys() {
        let path = payload.folder.join(meta.payload(id)?.0);
        if let Some(stamp) = payload.outputs.stamps.get(&id) {
            if output::verify(&path, stamp)? {
                files.push((path, stamp.clone()));
            }
        } else {
            ensure!(output::missing(&path)?, UNVERIFIED);
        }
    }
    Ok(files)
}

pub(crate) fn verify_outputs(profile: &Path, task: &Task) -> Result<Vec<PathBuf>> {
    Ok(checked_outputs(profile, task)?
        .into_iter()
        .map(|(path, _)| path)
        .collect())
}

pub(crate) fn purge_outputs(profile: &Path, task: &Task) -> Result<usize> {
    // Preflight the entire torrent before deleting any files. The shared
    // remover checks each identity again on the actual deletion handle.
    let mut count = 0;
    for (path, stamp) in checked_outputs(profile, task)? {
        count += usize::from(output::remove(&path, &stamp)?);
    }
    Ok(count)
}
