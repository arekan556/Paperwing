//! Only an explicit recycle-bin request can remove published files. In
//! particular, replacing a failed task on retry uses Store::forget instead.
use super::{Details, Store, output};
use crate::{
    engine::bt,
    file_rules::key,
    model::{Status, Task},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

impl Store {
    pub(crate) fn delete_recycled(
        &mut self,
        profile: &Path,
        gids: &[String],
        with_files: bool,
    ) -> Result<usize> {
        let mut selected = HashSet::new();
        let mut ids = Vec::new();
        for gid in gids {
            let Some(task) = self.task(gid) else {
                continue; // A repeated confirmation is harmless.
            };
            ensure!(
                task.status == Status::Removed && !self.live(gid),
                "任务已不在回收站，请重新选择"
            );
            if selected.insert(gid.as_str()) {
                ids.push(gid.clone());
            }
        }
        if ids.is_empty() {
            return Ok(0);
        }
        let count = if with_files {
            self.purge(profile, &ids, &selected)?
        } else {
            self.forget(&ids)?;
            0
        };
        // The manifest is needed for a retry right up to a successful commit.
        bt::forget_archived(profile, &ids);
        Ok(count)
    }

    fn purge(&mut self, profile: &Path, ids: &[String], selected: &HashSet<&str>) -> Result<usize> {
        // A torrent's path may be its whole output tree. Protect every other
        // task, even while the engine is disconnected or the task is paused.
        let mut reserved: HashSet<_> = self
            .tasks
            .iter()
            .filter(|task| {
                !task.path.as_os_str().is_empty() && !selected.contains(task.gid.as_str())
            })
            .map(|task| key(&task.path))
            .collect();
        let mut ready = Vec::new();
        let tx = self.db.transaction()?;
        for gid in ids {
            let task = &self.tasks[self.index[gid]];
            // Stage every write and preflight the entire batch before the
            // first irreversible operation. A failed write rolls it all back.
            let meta: String = tx
                .query_row(
                    "DELETE FROM download_history WHERE gid=?1 AND status='removed' RETURNING meta",
                    [gid],
                    |row| row.get(0),
                )
                .context("无法更新回收站，请重试")?;
            let details: Details = serde_json::from_str(&meta).context("回收站记录已损坏")?;
            ensure!(
                details.path == task.path
                    && details.output_stamp == task.output_stamp
                    && details.done == task.done,
                "回收站记录已变更，请重新检查"
            );
            tx.execute(
                "INSERT OR IGNORE INTO gpui_dismissed(gid) VALUES(?1)",
                [gid],
            )?;
            let paths = checked_outputs(profile, task, details.was_finished)
                .with_context(|| format!("“{}”", task.name))?;
            if paths.is_empty() {
                continue;
            }
            for path in paths {
                let path = key(&path);
                ensure!(
                    !path.ancestors().any(|parent| reserved.contains(parent)),
                    "“{}”的保存位置与其他任务重叠",
                    task.name
                );
                reserved.insert(path);
            }
            ready.push(task);
        }

        // File systems cannot participate in SQLite rollback. Recheck each
        // identity at deletion time, keep the records on any failure, and
        // allow a retry to skip files which are now missing.
        let mut count = 0;
        for task in ready {
            let removed = if task.gid.starts_with("bt-") {
                bt::purge_outputs(profile, task)
            } else {
                let stamp = task.output_stamp.as_ref().context("无法确认文件身份")?;
                output::remove(&task.path, stamp).map(usize::from)
            };
            count += removed
                .with_context(|| format!("“{}”删除中断，可能已有部分文件被删除", task.name))?;
        }
        tx.commit().context(if count == 0 {
            "无法保存回收站更改，请重试"
        } else {
            "本地文件已删除，未能保存回收站更改，请重试"
        })?;
        self.tasks
            .retain(|task| !selected.contains(task.gid.as_str()));
        self.dismissed.extend(ids.iter().cloned());
        self.reindex();
        Ok(count)
    }
}

fn checked_outputs(profile: &Path, task: &Task, finished: bool) -> Result<Vec<PathBuf>> {
    if task.gid.starts_with("bt-") {
        return bt::verify_outputs(profile, task);
    }
    // An unfinished HTTP or ed2k job owns only staging data. Its suggested
    // final path may have belonged to somebody else from the very beginning.
    if !finished {
        return Ok(Vec::new());
    }
    let Some(stamp) = &task.output_stamp else {
        ensure!(
            output::missing(&task.path)?,
            "没有文件身份记录，无法确认原文件"
        );
        return Ok(Vec::new());
    };
    ensure!(
        task.done == task.total && task.done == stamp.len(),
        "记录的完成大小与原文件不符"
    );
    if output::verify(&task.path, stamp)? {
        Ok(vec![task.path.clone()])
    } else {
        Ok(Vec::new())
    }
}
