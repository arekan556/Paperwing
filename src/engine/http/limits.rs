//! Persist the user's requested ceiling separately from the live number of
//! active connections. The queue remains authoritative after a restart.
use super::{Scheduler, Settings, Status, media};
use crate::model::Task;
use anyhow::{Context, Result, ensure};

pub(crate) const HTTP_LIMITS: [Option<u32>; 6] =
    [None, Some(1), Some(2), Some(4), Some(8), Some(16)];

pub(crate) fn can_set_http_limit(task: &Task) -> bool {
    task.gid.starts_with("http-")
        && (task.source.starts_with("http://") || task.source.starts_with("https://"))
        && !media::matches(&task.source)
        && matches!(
            task.status,
            Status::Waiting | Status::Active | Status::Paused | Status::Error
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Connections {
    pub site: u32,
    pub task: u32,
}

impl Connections {
    pub fn current(rx: &mut tokio::sync::watch::Receiver<Option<Self>>, initial: u32) -> Self {
        rx.borrow_and_update()
            .unwrap_or_else(|| Self::new(initial, None))
    }

    pub fn new(site: u32, task: Option<u32>) -> Self {
        let site = site.clamp(1, super::transfer::MAX_LANES);
        let task = task
            .filter(|n| HTTP_LIMITS.contains(&Some(*n)))
            .unwrap_or(site)
            .min(site);
        Self { site, task }
    }
}

pub(super) fn ceiling(settings: &Settings, site: Option<usize>) -> u32 {
    site.map_or(settings.connections, |index| {
        settings
            .connections
            .min(settings.extra.sites[index].connections)
    })
}

impl Scheduler {
    pub(super) fn set_http_limit(&mut self, gid: &str, limit: Option<u32>) -> Result<()> {
        ensure!(
            HTTP_LIMITS.contains(&limit),
            "连接上限仅支持自动、1、2、4、8 或 16"
        );
        let index = self
            .queue
            .entries
            .iter()
            .position(|entry| entry.task.gid == gid)
            .context("找不到要修改连接数的下载任务")?;
        let task = &mut self.queue.entries[index].task;
        ensure!(can_set_http_limit(task), "只能调整未完成的普通 HTTP 任务");
        if task.http_limit == limit {
            return Ok(());
        }
        let previous = std::mem::replace(&mut task.http_limit, limit);
        if let Err(error) = self.queue.save(&self.path) {
            self.queue.entries[index].task.http_limit = previous;
            return Err(error.context("无法保存任务连接上限"));
        }
        // A failed queue write must never change a live transfer.
        if let Some(running) = self.active.get(gid) {
            running
                .limiter
                .bind_connections(ceiling(&self.settings, running.site), limit);
        }
        Ok(())
    }
}
