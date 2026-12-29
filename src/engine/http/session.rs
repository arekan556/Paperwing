//! A private queue owns pending work; SQLite is the UI's durable task history.
//! Only the transfer's validated checkpoints can authorize a range resume.
use super::{ed2k, files, media, transfer};
use crate::{
    ed2k::FileLink,
    model::{Status, Submission, Task, has_ed2k_scheme, parse_submissions, validate_filename},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    version: u32,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub task: Task,
    // Derive identity and size from the canonical link on every load. The
    // JSON counters and the length of a sparse staging file are not evidence
    // that any eD2k parts have passed verification.
    #[serde(skip)]
    pub ed2k: Option<FileLink>,
    filename: Option<String>,
    directory: PathBuf,
}

impl Session {
    pub fn load(path: &Path) -> Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    version: FORMAT,
                    entries: vec![],
                });
            }
            Err(e) => return Err(e.into()),
        };
        let mut queue: Self = serde_json::from_reader(BufReader::new(file))
            .context("无法读取下载队列，已保留原文件")?;
        ensure!(queue.version == FORMAT, "不支持的下载队列版本");
        let mut ids = HashSet::new();
        for entry in &mut queue.entries {
            entry.restore()?;
            // GIDs are part of the staging filename. Two spellings of the same
            // hex ID must never open competing writers on Windows.
            ensure!(
                ids.insert(entry.task.gid.to_ascii_lowercase()),
                "下载任务编号重复"
            );
        }
        Ok(queue)
    }

    // Replace the queue as a unit. Never truncate the previous known-good file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut file = NamedTempFile::new_in(path.parent().context("缺少队列目录")?)?;
        {
            let mut out = BufWriter::new(&mut file);
            serde_json::to_writer(&mut out, self)?;
            out.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist(path).context("保存下载队列失败")?;
        Ok(())
    }

    pub fn reserved(&self, except: &str) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|e| e.task.gid != except && e.pending())
            .map(|e| e.task.path.clone())
            .collect()
    }

    fn check_destination(&self, request: &Submission, except: &str) -> Result<()> {
        fs::create_dir_all(&request.directory).context("无法创建下载目录")?;
        let canonical = fs::canonicalize(&request.directory)?;
        ensure!(
            !self.entries.iter().any(|e| {
                e.task.gid != except
                    && e.pending()
                    && e.task.source == request.source
                    && (e.directory == request.directory
                        || fs::canonicalize(&e.directory).is_ok_and(|p| p == canonical))
            }),
            "相同来源的任务已在此目录中下载"
        );
        Ok(())
    }

    pub fn admit(&mut self, request: Submission) -> Result<()> {
        let (request, ed2k) = validate_request(request)?;
        self.check_destination(&request, "")?;
        let gid = format!("{}{}", gid_prefix(ed2k.as_ref()), Uuid::new_v4().simple());
        let path = files::destination(&request, &gid, None, &self.reserved(""));
        let part = files::part(&request.directory, &gid);
        ensure!(
            !transfer::checkpoint(&part).try_exists()?,
            "下载临时文件冲突"
        );
        File::create_new(part).context("无法创建下载临时文件")?;
        let mut entry = Entry {
            task: Task {
                gid,
                source: request.source,
                total: ed2k.as_ref().map_or(0, |link| link.size),
                status: if request.paused {
                    Status::Paused
                } else {
                    Status::Waiting
                },
                created: chrono::Utc::now().timestamp(),
                ..Task::default()
            },
            ed2k,
            directory: request.directory,
            filename: request.filename,
        };
        entry.set_path(path);
        self.entries.push(entry);
        Ok(())
    }

    /// Prepare the change off to the side. Neither the live queue nor the
    /// original task should change while its new address is being checked.
    pub fn replacement(&self, gid: &str, source: String) -> Result<(usize, Entry)> {
        let index = self
            .entries
            .iter()
            .position(|e| e.task.gid == gid)
            .context("找不到要更换地址的任务")?;
        let mut updated = self.entries[index].clone();
        ensure!(
            matches!(updated.task.status, Status::Paused | Status::Error),
            "请先暂停下载，再更换地址"
        );
        ensure!(
            !source.trim().contains(['\r', '\n']),
            "请只填写一个下载地址"
        );
        let retry_current = source == updated.task.source
            && (updated.task.done > 0
                || updated.check_part().is_ok_and(|len| len > 0)
                || transfer::checkpoint(&updated.part()).try_exists()?);
        let (request, ed2k) = validate_request(Submission {
            source,
            ..updated.request()
        })?;
        ensure!(
            updated.ed2k.is_none() && ed2k.is_none(),
            "电驴文件链接不支持更换下载地址"
        );
        ensure!(
            !media::matches(&updated.task.source) && !media::matches(&request.source),
            "暂不支持更换 HLS 或 DASH 下载地址"
        );
        ensure!(
            request.source != updated.task.source || retry_current,
            "新地址与当前地址相同"
        );
        self.check_destination(&request, gid)?;
        // Pin the current name. Neither the replacement URL's last component
        // nor its Content-Disposition may rename an existing download.
        updated.filename = Some(updated.task.name.clone());
        updated.task.source = request.source;
        updated.set_unpublished(Status::Paused);
        updated.task.error.clear();
        updated.task.speed = 0;
        updated.task.connections = 0;
        updated.task.upload = 0;
        Ok((index, updated))
    }

    pub fn commit_replacement(
        &mut self,
        path: &Path,
        index: usize,
        mut updated: Entry,
        retained: bool,
    ) -> Result<()> {
        if retained {
            updated.refresh_checkpoint();
            if let Some(&(_, _, end)) = updated.task.segments.last() {
                updated.task.total = end;
            }
        } else {
            updated.task.done = 0;
            updated.task.total = 0;
            updated.task.segments.clear();
        }
        let original = std::mem::replace(&mut self.entries[index], updated);
        if let Err(error) = self.save(path) {
            self.entries[index] = original;
            return Err(error);
        }
        Ok(())
    }

    /// A failed task no longer reserves its name or source. Check both again
    /// before reusing its own staging file and validated range checkpoint.
    pub fn resume(&mut self, index: usize) -> Result<()> {
        let entry = &self.entries[index];
        ensure!(
            matches!(entry.task.status, Status::Paused | Status::Error),
            "当前任务无法继续"
        );
        if entry.task.status == Status::Error {
            let (mut request, _) = validate_request(entry.request())?;
            self.check_destination(&request, &entry.task.gid)?;
            if let Some(mut created) = entry.prepare_staging()? {
                created.disable_cleanup(true);
            }
            request.filename = Some(entry.task.name.clone());
            let reserved = self.reserved(&entry.task.gid);
            let path = files::destination(&request, &entry.task.gid, None, &reserved);
            let entry = &mut self.entries[index];
            entry.set_path(path);
            entry.refresh_checkpoint();
            entry.task.error.clear();
        }
        self.entries[index].set_unpublished(Status::Waiting);
        Ok(())
    }
}

impl Entry {
    /// Only a successful publish may attach an identity to this task.
    pub fn set_unpublished(&mut self, status: Status) {
        debug_assert_ne!(status, Status::Complete);
        self.task.status = status;
        self.task.output_stamp = None;
    }

    fn pending(&self) -> bool {
        matches!(
            self.task.status,
            Status::Waiting | Status::Active | Status::Paused
        )
    }

    pub fn request(&self) -> Submission {
        Submission {
            source: self.task.source.clone(),
            directory: self.directory.clone(),
            filename: self.filename.clone(),
            paused: self.task.status == Status::Paused,
            files: None,
        }
    }

    pub fn set_path(&mut self, path: PathBuf) {
        self.task.name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.task.path = path;
    }

    pub fn part(&self) -> PathBuf {
        files::part(&self.directory, &self.task.gid)
    }

    /// Only an explicit retry or confirmed source change may recreate a lost
    /// staging file. The caller must opt in to keeping the new file on success.
    pub fn prepare_staging(&self) -> Result<Option<tempfile::TempPath>> {
        let part = self.part();
        match fs::symlink_metadata(&part) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                File::create_new(&part).context("无法重建下载临时文件")?;
                Ok(Some(tempfile::TempPath::try_from_path(part)?))
            }
            _ => {
                self.check_part()?;
                Ok(None)
            }
        }
    }

    pub fn refresh_checkpoint(&mut self) {
        let part = self.part();
        if let Some(link) = &self.ed2k {
            self.task.total = link.size;
            self.task.done = ed2k::progress(&part, link).min(link.size);
            // A byte count says nothing about the locations of sparse parts.
            self.task.segments.clear();
        } else if media::matches(&self.task.source) {
            self.task.done = media::progress(&part);
        } else {
            self.task.done = transfer::progress(&part);
            self.task.segments = transfer::saved_segments(&part);
        }
    }

    pub fn check_part(&self) -> Result<u64> {
        let metadata = fs::symlink_metadata(self.part()).context("临时文件丢失，请重新下载")?;
        ensure!(metadata.is_file(), "临时文件已被替换");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(metadata.nlink() == 1, "临时文件已被链接");
        }
        Ok(metadata.len())
    }

    fn restore(&mut self) -> Result<()> {
        let (verified, ed2k) = validate_request(self.request())?;
        ensure!(verified.source == self.task.source, "下载来源无效");
        ensure!(
            self.task
                .gid
                .strip_prefix(gid_prefix(ed2k.as_ref()))
                .is_some_and(|id| { id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) }),
            "下载任务编号无效"
        );
        self.ed2k = ed2k;
        if !super::HTTP_LIMITS.contains(&self.task.http_limit) {
            self.task.http_limit = None;
        }
        validate_filename(&self.task.name)?;
        ensure!(
            self.task.path == self.directory.join(&self.task.name)
                && !self
                    .task
                    .name
                    .to_ascii_lowercase()
                    .starts_with(".peregrine-falcon-"),
            "下载路径无效"
        );
        ensure!(
            matches!(self.task.status, Status::Complete | Status::Error) || self.pending(),
            "下载状态无效"
        );
        self.task.speed = 0;
        self.task.connections = 0;
        self.task.upload = 0;
        // Never reconstruct a missing identity from a name that may have
        // been reused since the last run, even for a completed legacy task.
        if let Some(stamp) = &self.task.output_stamp
            && (self.task.status != Status::Complete
                || self.task.done != self.task.total
                || stamp.len() != self.task.done)
        {
            self.task.output_stamp = None;
        }
        if let Some(link) = &self.ed2k {
            self.task.total = link.size;
            if self.task.status == Status::Complete {
                ensure!(self.task.done == link.size, "已完成的电驴文件长度不符");
            } else if self.task.status == Status::Error {
                self.refresh_checkpoint();
            }
        }
        if self.pending() {
            // A crash may have happened between publication and saving Complete.
            // A missing part is never a reason to repeat a network operation.
            if let Err(e) = self.check_part() {
                self.fail(e);
            } else {
                self.refresh_checkpoint();
                if self.task.status == Status::Active {
                    self.set_unpublished(Status::Waiting);
                }
            }
        }
        Ok(())
    }

    pub fn fail(&mut self, err: anyhow::Error) {
        if self.ed2k.is_some() {
            self.refresh_checkpoint();
            self.task.error = super::ed2k::failure_message(&err);
        } else {
            self.task.error = format!("{err:#}");
        }
        self.set_unpublished(Status::Error);
        self.task.speed = 0;
        self.task.connections = 0;
    }

    /// Forget only engine-owned staging data. The published path is never removed.
    pub fn discard_partial(&self) -> Result<()> {
        if self.task.status != Status::Complete {
            let part = self.part();
            for path in [transfer::checkpoint(&part), part] {
                match fs::remove_file(path) {
                    Ok(()) => (),
                    Err(e) if e.kind() == ErrorKind::NotFound => (),
                    Err(e) => return Err(e).context("无法清理下载临时文件"),
                }
            }
        }
        Ok(())
    }
}

fn gid_prefix(link: Option<&FileLink>) -> &'static str {
    if link.is_some() { "ed2k-" } else { "http-" }
}

fn validate_request(request: Submission) -> Result<(Submission, Option<FileLink>)> {
    ensure!(request.files.is_none(), "仅 BT 任务支持选择文件");
    ensure!(
        !request.source.contains(['\r', '\n']),
        "每个任务仅支持一个来源"
    );
    let mut parsed = parse_submissions(
        &request.source,
        &request.directory,
        request.filename.as_deref().unwrap_or_default(),
        request.paused,
    )?;
    ensure!(parsed.len() == 1, "每个任务仅支持一个来源");
    let item = parsed.remove(0);
    if has_ed2k_scheme(&item.source) {
        let link = FileLink::parse(&item.source)?;
        return Ok((item, Some(link)));
    }
    ensure!(
        item.source.starts_with("https://") || item.source.starts_with("http://"),
        "此队列仅支持 HTTP、HTTPS 和电驴文件链接"
    );
    // parse_submissions already strips web anchors. A remaining fragment
    // identifies a rendition and is rechecked against the fetched manifest.
    Ok((item, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(dir: &Path) -> Submission {
        Submission {
            source: "https://example.org/archive.tar?version=1#anchor".into(),
            directory: dir.join("下载"),
            filename: None,
            paused: true,
            files: None,
        }
    }

    const ED2K: &str =
        "ed2k://|file|%E4%B8%AD%20A.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";

    fn ed2k_request(dir: &Path) -> Submission {
        Submission {
            source: ED2K.into(),
            ..request(dir)
        }
    }

    #[test]
    fn legacy_completion_does_not_claim_the_current_file_at_its_path() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(request(root.path()))?;
        let entry = &mut queue.entries[0];
        fs::remove_file(entry.part())?;
        fs::write(&entry.task.path, b"new")?;
        entry.task.status = Status::Complete;
        entry.task.done = 3;
        entry.task.total = 3;
        queue.save(&path)?;
        let data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert!(data["entries"][0]["task"].get("output_stamp").is_none());
        let restored = Session::load(&path)?;
        assert!(restored.entries[0].task.output_stamp.is_none());
        assert_eq!(restored.entries[0].task.status, Status::Complete);
        Ok(())
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn unpublished_tasks_discard_stale_output_stamps_on_restore_and_retry() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(request(root.path()))?;
        let old = root.path().join("old");
        fs::write(&old, b"old")?;
        let stamp = crate::storage::output::capture(&old)?;
        assert!(stamp.is_some());
        for status in [
            Status::Active,
            Status::Waiting,
            Status::Paused,
            Status::Error,
        ] {
            queue.entries[0].task.status = status;
            queue.entries[0].task.total = 3;
            queue.entries[0].task.done = 3;
            queue.entries[0].task.output_stamp = stamp.clone();
            queue.save(&path)?;
            let restored = Session::load(&path)?;
            assert!(restored.entries[0].task.output_stamp.is_none());
            if matches!(status, Status::Paused | Status::Error) {
                queue.resume(0)?;
                assert!(queue.entries[0].task.output_stamp.is_none());
            }
        }
        let task = &mut queue.entries[0].task;
        task.status = Status::Complete;
        task.output_stamp = stamp;
        task.total = 9;
        task.done = 9;
        queue.save(&path)?;
        assert!(Session::load(&path)?.entries[0].task.output_stamp.is_none());
        Ok(())
    }

    #[test]
    fn ed2k_restores_declared_size_and_only_verified_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        let mut input = ed2k_request(root.path());
        input.source = ED2K.replace("ed2k", "ED2K").replace("%E4%B8%AD", "中");
        queue.admit(input)?;
        assert!(queue.admit(ed2k_request(root.path())).is_err());
        let entry = &mut queue.entries[0];
        assert!(entry.task.gid.starts_with("ed2k-"));
        assert_eq!(entry.task.source, ED2K);
        assert_eq!(entry.task.name, "中 A.iso");
        assert_eq!((entry.task.total, entry.task.done), (5_829_044_224, 0));
        let part = entry.part();
        let map = transfer::checkpoint(&part);
        fs::write(&part, b"unverified")?;
        fs::write(&map, b"invalid")?;
        entry.task.total = 0;
        entry.task.done = u64::MAX;
        entry.task.connections = 5;
        entry.task.speed = 999;
        queue.save(&path)?;
        let mut restored = Session::load(&path)?;
        let task = &restored.entries[0].task;
        assert_eq!(task.status, Status::Paused);
        assert_eq!((task.total, task.done), (5_829_044_224, 0));
        assert_eq!((task.speed, task.connections), (0, 0));
        restored.resume(0)?;
        let entry = &mut restored.entries[0];
        entry.task.status = Status::Active;
        entry.task.done = 100;
        restored.save(&path)?;
        let mut restored = Session::load(&path)?;
        let entry = &mut restored.entries[0];
        assert_eq!(entry.task.status, Status::Waiting);
        assert_eq!(entry.task.done, 0);
        entry.task.done = 123;
        entry.task.segments.push((0, 123, 999));
        entry.fail(anyhow::anyhow!("找不到可用的来源"));
        assert_eq!(entry.task.done, 0);
        assert!(entry.task.segments.is_empty());
        let original = entry.task.path.clone();
        fs::write(&original, b"keep")?;
        restored.save(&path)?;
        let mut restored = Session::load(&path)?;
        assert_eq!(restored.entries[0].task.status, Status::Error);
        restored.resume(0)?;
        let retry = &restored.entries[0];
        assert_eq!(retry.task.name, "中 A (1).iso");
        assert_eq!(retry.task.total, 5_829_044_224);
        assert_eq!(retry.task.status, Status::Waiting);
        assert!(retry.task.error.is_empty());
        assert_eq!(fs::read(&part)?, b"unverified");
        retry.discard_partial()?;
        assert!(!part.exists() && !map.exists());
        assert_eq!(fs::read(original)?, b"keep");
        Ok(())
    }

    #[test]
    fn ed2k_rejects_protocol_swaps_and_unsafe_serialized_sources() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(ed2k_request(root.path()))?;
        queue.admit(request(root.path()))?;
        let donkey = &queue.entries[0].task;
        let http = &queue.entries[1].task;
        assert!(queue.replacement(&donkey.gid, http.source.clone()).is_err());
        assert!(
            queue
                .replacement(&donkey.gid, ED2K.replace("A.iso", "B.iso"))
                .is_err()
        );
        assert!(queue.replacement(&http.gid, donkey.source.clone()).is_err());
        let bad_prefix = donkey.gid.replacen("ed2k-", "http-", 1);
        let bad_source = ED2K.replace("A.iso", "%2Fescape");
        let noncanonical = ED2K.to_lowercase();
        for (field, value) in [
            ("gid", bad_prefix.as_str()),
            ("gid", "ed2k-../escape"),
            ("source", http.source.as_str()),
            ("source", &bad_source),
            ("source", &noncanonical),
        ] {
            let mut data = serde_json::to_value(&queue)?;
            data["entries"][0]["task"][field] = value.into();
            let bytes = serde_json::to_vec(&data)?;
            fs::write(&path, &bytes)?;
            assert!(Session::load(&path).is_err(), "{field}");
            assert_eq!(fs::read(&path)?, bytes);
        }
        assert!(queue.entries.iter().all(|entry| entry.part().exists()));
        let mut alias = queue.entries[0].clone();
        queue.entries[0].task.gid = format!("ed2k-{}", "ab".repeat(16));
        alias.task.gid = format!("ed2k-{}", "AB".repeat(16));
        queue.entries.push(alias);
        queue.save(&path)?;
        assert!(Session::load(&path).is_err());
        Ok(())
    }

    #[test]
    fn ed2k_rejects_unsupported_fields_before_creating_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut queue = Session::load(&root.path().join("queue.json"))?;
        let request = ed2k_request(root.path());
        for invalid in [
            Submission {
                source: "ed2k://|server|example.org|1|/".into(),
                ..request.clone()
            },
            Submission {
                source: format!("{ED2K}\n{ED2K}"),
                ..request.clone()
            },
            Submission {
                source: ED2K.replace("5829044224", "0"),
                ..request.clone()
            },
            Submission {
                filename: Some("renamed.exe".into()),
                ..request.clone()
            },
            Submission {
                files: Some(vec![0]),
                ..request.clone()
            },
        ] {
            assert!(queue.admit(invalid).is_err());
        }
        assert!(queue.entries.is_empty());
        assert!(!request.directory.exists());
        Ok(())
    }

    #[test]
    fn malformed_future_or_traversing_queue_is_never_overwritten() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(request(root.path()))?;
        let mut unsafe_job = serde_json::to_value(&queue)?;
        unsafe_job["entries"][0]["task"]["gid"] = "http-../../victim".into();
        let mut unsafe_path = serde_json::to_value(&queue)?;
        unsafe_path["entries"][0]["task"]["path"] = root
            .path()
            .join("victim")
            .to_string_lossy()
            .into_owned()
            .into();
        for data in [
            b"{".to_vec(),
            br#"{"version":4294967295,"entries":[]}"#.to_vec(),
            serde_json::to_vec(&unsafe_job)?,
            serde_json::to_vec(&unsafe_path)?,
        ] {
            fs::write(&path, &data)?;
            assert!(Session::load(&path).is_err());
            assert_eq!(fs::read(&path)?, data);
        }
        Ok(())
    }

    #[test]
    fn recovery_keeps_paused_jobs_and_never_replays_a_published_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        let first = request(root.path());
        queue.admit(first.clone())?;
        queue.admit(Submission {
            source: first.source.replace("version=1", "version=2"),
            paused: false,
            ..first
        })?;
        assert_ne!(queue.entries[0].task.path, queue.entries[1].task.path);
        let last = &mut queue.entries[1];
        last.task.status = Status::Active;
        last.task.speed = 12;
        last.task.connections = 2;
        queue.save(&path)?;
        let restored = Session::load(&path)?;
        assert_eq!(restored.entries[0].task.status, Status::Paused);
        let pending = &restored.entries[1];
        assert_eq!(pending.task.status, Status::Waiting);
        assert_eq!(pending.task.speed, 0);
        assert_eq!(pending.task.connections, 0);
        // Simulate publication followed by a crash before the final queue write.
        fs::write(pending.part(), b"complete")?;
        fs::rename(pending.part(), &pending.task.path)?;
        let mut restored = Session::load(&path)?;
        let interrupted = &restored.entries[1];
        assert_eq!(interrupted.task.status, Status::Error);
        assert!(!interrupted.part().exists());
        restored.resume(1)?;
        let retry = &restored.entries[1];
        assert_eq!(retry.task.status, Status::Waiting);
        assert_eq!(retry.task.gid, pending.task.gid);
        assert_ne!(retry.task.path, pending.task.path);
        assert_eq!(fs::metadata(retry.part())?.len(), 0);
        retry.discard_partial()?;
        assert_eq!(fs::read(&pending.task.path)?, b"complete");
        Ok(())
    }

    #[test]
    fn retry_rechecks_pending_duplicates_and_preserves_its_staging_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut queue = Session::load(&root.path().join("queue.json"))?;
        let first = request(root.path());
        queue.admit(first.clone())?;
        let entry = &mut queue.entries[0];
        let id = entry.task.gid.clone();
        let part = entry.part();
        fs::write(&part, b"partial")?;
        entry.fail(anyhow::anyhow!("HTTP 403"));
        queue.admit(Submission {
            source: first.source.replace("#anchor", "#other"),
            directory: first.directory.join("."),
            ..first
        })?;
        assert!(queue.resume(0).is_err());
        assert_eq!(queue.entries[0].task.status, Status::Error);
        assert_eq!(queue.entries[0].task.error, "HTTP 403");
        let taken = queue.entries[1].task.path.clone();
        fs::write(&taken, b"other file")?;
        queue.entries[1].task.status = Status::Complete;
        queue.resume(0)?;
        let retry = &queue.entries[0];
        assert_eq!(retry.task.gid, id);
        assert_eq!(retry.task.status, Status::Waiting);
        assert!(retry.task.error.is_empty());
        assert_ne!(retry.task.path, taken);
        assert_eq!(fs::read(taken)?, b"other file");
        assert_eq!(fs::read(part)?, b"partial");
        Ok(())
    }

    #[test]
    fn queue_revalidates_non_form_input_before_creating_parts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut queue = Session::load(&root.path().join("queue.json"))?;
        let first = request(root.path());
        for invalid in [
            Submission {
                filename: Some("../outside.bin".into()),
                ..first.clone()
            },
            Submission {
                source: "https://example.org/a\nhttps://example.org/b".into(),
                ..first.clone()
            },
            Submission {
                source: "magnet:?xt=urn:btih:0123456789012345678901234567890123456789".into(),
                ..first.clone()
            },
        ] {
            assert!(queue.admit(invalid).is_err());
        }
        assert!(!first.directory.exists());
        queue.admit(first.clone())?;
        assert!(
            queue
                .admit(Submission {
                    directory: first.directory.join("."),
                    source: first.source.replace("#anchor", "#other"),
                    ..first.clone()
                })
                .is_err()
        );
        assert_eq!(fs::read_dir(first.directory)?.count(), 1);
        Ok(())
    }
}
