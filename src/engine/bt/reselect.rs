//! Change a job's selection without creating a second job or deleting payload.
use super::*;

impl Job {
    fn selection_manifest(
        &self,
        root: &Path,
        reported: u64,
    ) -> Result<(Metadata, Option<Vec<u8>>)> {
        ensure!(self.task.status != Status::Removed, "BT 任务已移除");
        let magnet = self.task.source.starts_with("magnet:");
        if magnet {
            let (hash, _, selected) = metadata::magnet(&self.task.source)?;
            ensure!(
                hash == self.hash && selected == self.files,
                "磁力链接与 BT 队列不一致"
            );
        }
        let path = cache(root, &self.task.gid);
        let (bytes, rebuild) = match fs::symlink_metadata(&path) {
            Ok(_) => (detail::read(&path, metadata::MAX_META)?, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ensure!(!magnet, "尚未取得种子信息，请先解析磁力链接");
                let source = Path::new(&self.task.source);
                ensure!(
                    source.is_absolute()
                        && self.task.source.to_ascii_lowercase().ends_with(".torrent"),
                    "种子路径无效"
                );
                detail::check_root(source.parent().context("种子路径无效")?)?;
                (
                    detail::read(source, metadata::MAX_META).context("无法读取原种子文件")?,
                    true,
                )
            }
            Err(e) => return Err(e.into()),
        };
        let meta = Metadata::parse(&bytes)?;
        detail::verify_totals(self, &meta, reported)?;
        Ok((meta, rebuild.then_some(bytes)))
    }

    pub(super) fn check_folder(&self, folder: &Path) -> Result<()> {
        if let Some(outputs) = &self.outputs {
            outputs.check_folder(folder)
        } else {
            metadata::check_owner(folder, &self.task.gid)
                .context("无法确认原下载目录归属，已保留原文件")
        }
    }

    pub(super) fn resume_outputs(
        &self,
        meta: &Metadata,
        folder: &Path,
        files: Option<&[usize]>,
    ) -> Result<(metadata::Existing, metadata::Outputs)> {
        self.check_folder(folder)?;
        let outputs = if let Some(outputs) = &self.outputs {
            outputs.clone()
        } else {
            // Legacy jobs have a marker and a list of previously opened files.
            // Freeze exactly that set before accepting a new selection.
            let mut outputs = metadata::Outputs::new(folder)?;
            meta.check_existing(folder, self.files.as_deref(), |id, path| {
                outputs
                    .files
                    .insert(id, metadata::open_regular(path, false)?.2);
                Ok(())
            })?;
            outputs
        };
        let existing = meta.check_existing(folder, files, |id, path| {
            outputs.verify(id, metadata::open_regular(path, false)?.2)
        })?;
        Ok((existing, outputs))
    }
}

pub(crate) fn selection_for_task(
    profile: &Path,
    task: &Task,
) -> Result<Vec<(usize, String, u64, bool)>> {
    let root = profile.join("bt");
    let job = detail::saved_job(&root, task)?;
    let (meta, _) = job.selection_manifest(&root, task.total)?;
    meta.picker_rows(job.files.as_deref())
}

impl Queue {
    pub(super) async fn select_files(
        &mut self,
        gid: &str,
        files: Option<Vec<usize>>,
    ) -> Result<()> {
        let index = self
            .jobs
            .iter()
            .position(|job| job.task.gid == gid)
            .context("未找到 BT 任务")?;
        let job = &self.jobs[index];
        if job.files == files {
            return Ok(());
        }
        ensure!(
            !self
                .jobs
                .iter()
                .any(|other| other.task.gid != gid && other.hash == job.hash && other.pending()),
            "已有相同内容的 BT 任务"
        );
        detail::check_root(&self.root)?;
        let (meta, rebuild) = job.selection_manifest(&self.root, job.task.total)?;
        let total = meta.selected_size(files.as_deref())?;
        ensure!(total > 0, "请至少选择一个非空文件");
        // The local Add dialog can spell "all" as an explicit list. Compare
        // validated rows, so just confirming the picker never drops peers.
        if meta
            .selected_entries(job.files.as_deref())
            .eq(meta.selected_entries(files.as_deref()))
        {
            return Ok(());
        }
        let mut next = job.task.clone();
        if next.source.starts_with("magnet:") {
            next.source = source_with_selection(&next.source, files.as_deref())?;
        }
        let (existing, outputs) = if let Some(folder) = &job.folder {
            ensure!(
                folder.parent() == Some(&job.directory) && meta.output(folder) == next.path,
                "BT 保存路径与原任务不一致"
            );
            let (existing, outputs) = job.resume_outputs(&meta, folder, files.as_deref())?;
            (existing, Some(outputs))
        } else {
            ensure!(
                !next.status.is_finished() && job.outputs.is_none(),
                "无法确认原下载目录归属，已保留原文件"
            );
            next.path = job.directory.join(&meta.name);
            (metadata::Existing::default(), None)
        };
        if let Some(bytes) = rebuild {
            // Do not replace a cache that appeared while reading the original.
            let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
            temp.write_all(&bytes)?;
            temp.as_file().sync_all()?;
            temp.persist_noclobber(cache(&self.root, gid))?;
        }
        // During the next verification show only progress definitely retained
        // by the new selection. Allocated length alone is not verified data.
        let dropped = meta.dropped_bytes(job.files.as_deref(), files.as_deref());
        next.done = next
            .done
            .min(meta.selected_size(job.files.as_deref())?)
            .saturating_sub(dropped)
            .min(existing.length);
        next.total = total;
        next.name = meta.name;
        next.error.clear();
        let status = match next.status {
            Status::Paused | Status::Error => Status::Paused,
            // A completed subset already has verified data, including pieces
            // crossing into files that the new selection no longer opens.
            Status::Complete if next.done == total && !existing.missing => Status::Complete,
            _ => Status::Waiting,
        };

        // Commit before stopping the live handle. A failed write leaves the
        // previous selection, slot and network transfer exactly as they were.
        let job = &mut self.jobs[index];
        let old_task = std::mem::replace(&mut job.task, next);
        let old_files = std::mem::replace(&mut job.files, files);
        let old_outputs = std::mem::replace(&mut job.outputs, outputs);
        let old_restricted = job.restrict_trackers;
        let old_checked = job.checked_history;
        job.restrict_trackers |= meta.restrict_trackers;
        job.set_status(status);
        if let Err(error) = self.save() {
            let job = &mut self.jobs[index];
            job.task = old_task;
            job.files = old_files;
            job.outputs = old_outputs;
            job.restrict_trackers = old_restricted;
            job.checked_history = old_checked;
            return Err(error.context("无法保存 BT 任务"));
        }
        let job = &mut self.jobs[index];
        let closing_files = matches!(job.live, Some(Live::Downloading(_)));
        if let Err(error) = job.stop(self.session.as_ref()).await {
            job.slot = None;
            job.set_status(Status::Error);
            job.task.error = format!("无法停止原 BT 下载：{error:#}");
            self.save()?;
            return Err(error);
        }
        if closing_files {
            // The first commit precedes closing the previous selection. Its
            // final file stamps must survive a restart before the next tick.
            self.save()?;
        }
        Ok(())
    }
}
