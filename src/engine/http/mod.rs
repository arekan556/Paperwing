//! The queue has one owner. Network futures run concurrently on Tokio but can
//! only update their own counters. The queue commits state before sending ACKs.
mod ed2k;
pub(crate) mod files;
pub(crate) mod inspect;
mod limiter;
mod limits;
pub(crate) use limits::{HTTP_LIMITS, can_set_http_limit};
mod media;
mod network;
mod session;
mod sites;
#[cfg(test)]
mod source_tests;
mod transfer;

pub(crate) use media::{is_dash, matches as is_media, output_name};

use super::{
    Command, Event, Protocol,
    capacity::{Capacity, Launch, Slot},
    disk,
};
use crate::model::{HttpDiagnostics, PeerPhase, Settings, Status, Submission, TransferDiagnostics};
use crate::preferences::Network;
use anyhow::{Context, Result, ensure};
use limiter::Limiter;
use session::{Entry, Session};
use sites::Sites;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::watch, task::JoinHandle};

struct Job {
    source: String,
    part: PathBuf,
    connections: u32,
    network: Network,
}

impl Job {
    /// Run before opening a writer: a changed validator or full response
    /// may otherwise discard a partial file and its checkpoint.
    async fn check_space(&self, progress: &Progress, total: Option<u64>) -> Result<()> {
        let meta = tokio::fs::symlink_metadata(&self.part).await?;
        ensure!(meta.is_file(), "无效的临时文件");
        progress.total.store(total.unwrap_or(0), Ordering::Relaxed);
        if let Some(total) = total {
            let remaining = total.saturating_sub(disk::allocated(&self.part, &meta));
            disk::check(self.part.parent().context("下载目录无效")?, remaining)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Progress {
    // Includes a user-selected filename even when the URL is an opaque ticket.
    expected_binary: bool,
    expected_html: bool,
    done: AtomicU64,
    // eD2k credits done only after a verified part is durable. Keep its
    // rate sample independent of disk scans, retries and part boundaries.
    received: AtomicU64,
    verifying: AtomicBool,
    ed2k_state: Mutex<Option<PeerPhase>>,
    ed2k_diagnostics: Mutex<Option<crate::model::Ed2kDiagnostics>>,
    http_diagnostics: Mutex<Option<HttpDiagnostics>>,
    total: AtomicU64,
    connections: AtomicU32,
    disposition: Mutex<Option<String>>,
    segments: Mutex<Vec<(u64, u64, u64)>>,
}

impl Progress {
    fn set_http_diagnostics(&self, sample: HttpDiagnostics) {
        if let Ok(mut value) = self.http_diagnostics.lock() {
            *value = Some(sample);
        }
    }

    fn http_diagnostics(&self) -> Option<HttpDiagnostics> {
        self.http_diagnostics.lock().ok().and_then(|v| *v)
    }

    fn set_ed2k_diagnostics(&self, sample: crate::model::Ed2kDiagnostics) {
        if let Ok(mut value) = self.ed2k_diagnostics.lock() {
            *value = Some(sample);
        }
    }

    fn set_ed2k_phase(&self, phase: PeerPhase) {
        if let Ok(mut state) = self.ed2k_state.lock() {
            *state = Some(phase);
        }
    }

    fn ed2k_phase(&self) -> PeerPhase {
        if self.verifying.load(Ordering::Relaxed) {
            PeerPhase::Checking
        } else {
            self.ed2k_state
                .lock()
                .ok()
                .and_then(|v| *v)
                .unwrap_or(PeerPhase::Sharing)
        }
    }
}

struct Control {
    progress: Arc<Progress>,
    cancel: watch::Receiver<bool>,
    limiter: Arc<Limiter>,
}

struct Running {
    slot: Slot,
    site: Option<usize>,
    limiter: Arc<Limiter>,
    future: JoinHandle<Result<bool>>,
    cancel: watch::Sender<bool>,
    progress: Arc<Progress>,
    sampled: Instant,
    previous: u64,
}

struct Scheduler {
    capacity: Capacity,
    queue: Session,
    path: PathBuf,
    runtime: Runtime,
    client: reqwest::Client,
    local_client: reqwest::Client,
    settings: Settings,
    sites: Sites,
    limiter: Arc<Limiter>,
    active: HashMap<String, Running>,
    events: Sender<Event>,
}

pub(super) fn run(
    data_dir: PathBuf,
    launch: impl Into<Launch>,
    commands: Receiver<Command>,
    events: Sender<Event>,
) {
    let mut launch = launch.into();
    loop {
        match Scheduler::open(&data_dir, launch.clone(), events.clone()) {
            Ok(mut worker) => {
                if !worker.drive(&commands) {
                    return;
                }
                launch.settings = worker.settings;
            }
            Err(err) => {
                if events.send(Event::Offline(format!("{err:#}"))).is_err() {
                    return;
                }
                loop {
                    match commands.recv() {
                        Ok(Command::Restart) => break,
                        Ok(Command::Shutdown) | Err(_) => return,
                        Ok(Command::Configure(_)) => {
                            let _ = events.send(Event::ConfigureFailed("请先重启下载引擎".into()));
                        }
                        Ok(Command::ChangeSource { gid, .. }) => {
                            let _ = events.send(Event::SourceChangeFailed {
                                gid,
                                error: "请先重启下载引擎".into(),
                            });
                        }
                        Ok(command) => {
                            let _ = events.send(Event::Error("请先重启下载引擎".into()));
                            match command {
                                Command::Add(_) => {
                                    let _ = events.send(Event::Added(vec![]));
                                }
                                Command::Remove(_) => {
                                    let _ = events.send(Event::Removed(vec![]));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Scheduler {
    fn open(dir: &Path, launch: impl Into<Launch>, events: Sender<Event>) -> Result<Self> {
        let Launch { settings, capacity } = launch.into();
        fs::create_dir_all(dir).context("无法创建下载队列目录")?;
        let path = dir.join("queue.json");
        let queue = Session::load(&path)?;
        queue.save(&path)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (client, local_client) = network::clients(&settings.extra.network)?;
        Ok(Self {
            capacity,
            queue,
            path,
            runtime,
            client,
            local_client,
            events,
            limiter: Arc::new(Limiter::new(
                settings.extra.schedule.limit_now(settings.download_limit),
            )),
            sites: Sites::new(&settings.extra.sites),
            settings,
            active: HashMap::new(),
        })
    }

    fn drive(&mut self, commands: &Receiver<Command>) -> bool {
        if self
            .events
            .send(Event::Ready("Rust HTTP + eD2k".into()))
            .is_err()
        {
            return false;
        }
        let restart = loop {
            // This also observes clock/timezone changes while transfers run.
            // Limiter::set_limit preserves existing credit for unchanged rates.
            self.refresh_limit();
            self.poll();
            self.fill_slots();
            let tasks = self.queue.entries.iter().map(|e| e.task.clone()).collect();
            if self.events.send(Event::Snapshot(tasks)).is_err() {
                break false;
            }
            let interval = if self.active.is_empty()
                && !self
                    .queue
                    .entries
                    .iter()
                    .any(|e| e.task.status == Status::Waiting)
            {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(200)
            };
            match commands.recv_timeout(interval) {
                Err(RecvTimeoutError::Timeout) => (),
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break false,
                Ok(Command::Restart) => break true,
                Ok(Command::Add(batch)) => self.add(batch),
                Ok(Command::Remove(ids)) => self.remove(ids),
                Ok(Command::Pause(ids)) => {
                    self.stop(&ids, Status::Paused);
                    self.save();
                }
                Ok(Command::Resume(ids)) => self.resume(ids),
                Ok(Command::SetHttpLimit { gid, limit }) => {
                    if let Err(error) = self.set_http_limit(&gid, limit) {
                        self.report(error);
                    }
                }
                Ok(Command::SelectFiles { .. }) => {
                    self.report(anyhow::anyhow!("只能修改 BT 任务的文件选择"))
                }
                Ok(Command::ChangeSource {
                    gid,
                    source,
                    restart,
                }) => {
                    let result = if restart {
                        self.apply_source(&gid, source.clone(), true)
                    } else {
                        self.change_source(&gid, source.clone())
                    };
                    match result {
                        Ok(retained) => {
                            let _ = self.events.send(Event::SourceChanged { gid, retained });
                        }
                        Err(error) => {
                            let event = if let Some(conflict) =
                                error.downcast_ref::<transfer::SourceConflict>()
                            {
                                Event::SourceConflict {
                                    gid,
                                    source,
                                    reason: conflict.reason.into(),
                                    done: conflict.done,
                                    total: conflict.total,
                                }
                            } else {
                                Event::SourceChangeFailed {
                                    gid,
                                    error: format!("{error:#}"),
                                }
                            };
                            let _ = self.events.send(event);
                        }
                    }
                }
                Ok(Command::Configure(settings)) => self.configure(settings),
            }
        };
        self.stop(
            &self.active.keys().cloned().collect::<Vec<_>>(),
            Status::Waiting,
        );
        self.save();
        restart
    }

    fn report(&self, error: anyhow::Error) {
        let _ = self.events.send(Event::Error(format!("{error:#}")));
    }

    fn save(&self) -> bool {
        if let Err(err) = self.queue.save(&self.path) {
            self.report(err);
            false
        } else {
            true
        }
    }

    fn add(&mut self, batch: Vec<Submission>) {
        let start = self.queue.entries.len();
        for item in batch {
            if let Err(err) = self.queue.admit(item) {
                self.report(err);
            }
        }
        if self.queue.entries.len() > start && !self.save() {
            let rejected = self.queue.entries.split_off(start);
            self.clean(rejected);
        }
        let added = self.queue.entries[start..]
            .iter()
            .map(|e| e.task.gid.clone())
            .collect();
        let _ = self.events.send(Event::Added(added));
    }

    fn clean(&mut self, entries: Vec<Entry>) {
        for entry in entries {
            self.sites.forget(&entry.task.gid);
            if let Err(err) = entry.discard_partial() {
                self.report(err);
            }
        }
    }

    fn resume(&mut self, ids: Vec<String>) {
        let ids: HashSet<_> = ids.into_iter().collect();
        let mut changed = Vec::new();
        for index in 0..self.queue.entries.len() {
            let task = &self.queue.entries[index].task;
            if !ids.contains(&task.gid) || !matches!(task.status, Status::Paused | Status::Error) {
                continue;
            }
            let previous = task.clone();
            match self.queue.resume(index) {
                Ok(()) => changed.push((index, previous)),
                Err(error) => self.report(error),
            }
        }
        // No transfer starts before its new queue state has been committed.
        if !changed.is_empty() && !self.save() {
            for (index, task) in changed {
                self.queue.entries[index].task = task;
            }
        }
    }

    fn change_source(&mut self, gid: &str, source: String) -> Result<bool> {
        self.apply_source(gid, source, false)
    }

    fn apply_source(&mut self, gid: &str, source: String, restart: bool) -> Result<bool> {
        let (index, updated) = self.queue.replacement(gid, source)?;
        let old = &self.queue.entries[index].task.source;
        let new = &updated.task.source;
        let part = updated.part();
        let created = updated.prepare_staging()?;
        let map = transfer::checkpoint(&part);

        // Rebinding replaces the map before we can persist the queue. Keep a
        // same-volume rollback copy of the small map, never the payload.
        let backup = match fs::symlink_metadata(&map) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
            Ok(meta) => {
                ensure!(
                    meta.is_file() && meta.len() <= transfer::CHECKPOINT_LIMIT,
                    "断点记录无效"
                );
                let mut file =
                    tempfile::NamedTempFile::new_in(map.parent().context("断点目录无效")?)?;
                let mut input =
                    std::io::Read::take(fs::File::open(&map)?, transfer::CHECKPOINT_LIMIT + 1);
                ensure!(
                    std::io::copy(&mut input, &mut file)? == meta.len(),
                    "断点记录已变化"
                );
                file.as_file().sync_all()?;
                Some(file)
            }
        };
        let client = network::for_source(new, &self.client, &self.local_client);
        let check = self.runtime.block_on(transfer::rebind_checkpoint(
            client,
            old,
            new,
            &updated.task.name,
            &part,
        ));
        let retained = match check {
            Err(error) if restart && error.is::<transfer::SourceConflict>() => false,
            other => other?,
        };
        // Only an explicit restart may replace a non-empty payload. Keep
        // a same-volume rollback file until the queue commit succeeds.
        let mut previous = None;
        let mut fresh = None;
        let commit = (|| -> Result<()> {
            if !retained {
                if updated.check_part()? > 0 {
                    ensure!(restart, "需先确认从头下载");
                    let mut saved = tempfile::NamedTempFile::new_in(
                        part.parent().context("临时文件目录无效")?,
                    )?
                    .into_temp_path();
                    fs::rename(&part, &saved)?;
                    saved.disable_cleanup(true);
                    previous = Some(saved);
                    fresh = updated.prepare_staging()?;
                    ensure!(fresh.is_some(), "临时文件已被替换");
                }
                if backup.is_some() {
                    fs::remove_file(&map)?;
                }
            }
            self.queue
                .commit_replacement(&self.path, index, updated, retained)
        })();
        if let Err(error) = commit {
            drop(fresh);
            if let Some(saved) = previous {
                saved
                    .persist_noclobber(&part)
                    .context("恢复原临时文件失败")?;
            }
            if let Some(file) = backup {
                file.persist(&map)
                    .context("保存新地址失败，恢复原断点失败")?;
            }
            return Err(error);
        }
        if let Some(mut created) = created {
            created.disable_cleanup(true);
        }
        if let Some(mut fresh) = fresh {
            fresh.disable_cleanup(true);
        }
        if let Some(mut saved) = previous {
            saved.disable_cleanup(false);
        }
        self.sites.forget(gid);
        Ok(retained)
    }

    fn remove(&mut self, ids: Vec<String>) {
        self.stop(&ids, Status::Paused);
        let ids: HashSet<_> = ids.into_iter().collect();
        let (removed, retained) = std::mem::take(&mut self.queue.entries)
            .into_iter()
            .partition::<Vec<_>, _>(|e| ids.contains(&e.task.gid));
        self.queue.entries = retained;
        let acknowledged = if self.save() {
            let ack = removed.iter().map(|entry| entry.task.gid.clone()).collect();
            self.clean(removed);
            ack
        } else {
            self.queue.entries.extend(removed);
            vec![]
        };
        let _ = self.events.send(Event::Removed(acknowledged));
    }

    fn refresh_limit(&self) {
        let rate = self
            .settings
            .extra
            .schedule
            .limit_now(self.settings.download_limit);
        self.limiter.set_limit(rate);
    }

    fn configure(&mut self, settings: Settings) {
        let event = match self.apply_settings(&settings) {
            Ok(()) => Event::Configured(settings),
            Err(error) => Event::ConfigureFailed(format!("{error:#}")),
        };
        let _ = self.events.send(event);
    }

    fn apply_settings(&mut self, settings: &Settings) -> Result<()> {
        // The common router validates settings for both workers before dispatch.
        let previous = &self.settings.extra.network;
        let next = &settings.extra.network;
        if previous.proxy != next.proxy || previous.connect_timeout_s != next.connect_timeout_s {
            // Construct the new pool before accepting the config. In-flight
            // requests retain their client and policy until paused or finished.
            (self.client, self.local_client) = network::clients(next)?;
        }
        self.capacity.resize(settings.concurrent);
        let excess: Vec<_> = self
            .active
            .iter()
            .filter(|(_, job)| !job.slot.retained())
            .map(|(gid, _)| gid.clone())
            .collect();
        if !excess.is_empty() {
            self.stop(&excess, Status::Waiting);
            self.queue.save(&self.path)?;
        }
        if self.settings.extra.sites != settings.extra.sites {
            self.sites.replace(&settings.extra.sites);
            // Rebind live budgets and count existing transfers against the
            // new limits. A lower admission cap never stops a running writer.
            for entry in &self.queue.entries {
                if let Some(job) = self.active.get_mut(&entry.task.gid) {
                    job.site = self.sites.for_task(&entry.task);
                    job.limiter.bind(self.sites.bucket(job.site));
                }
            }
        }
        if self.settings.connections != settings.connections
            || self.settings.extra.sites != settings.extra.sites
        {
            for entry in &self.queue.entries {
                if let Some(job) = self.active.get(&entry.task.gid) {
                    job.limiter.bind_connections(
                        limits::ceiling(settings, job.site),
                        entry.task.http_limit,
                    );
                }
            }
        }
        self.settings = settings.clone();
        self.refresh_limit();
        Ok(())
    }

    fn fill_slots(&mut self) {
        let rules = &self.settings.extra.sites;
        let mut occupied = vec![0u32; rules.len()];
        for index in self.active.values().filter_map(|job| job.site) {
            occupied[index] += 1;
        }
        for entry in &mut self.queue.entries {
            if entry.task.status != Status::Waiting {
                continue;
            }
            let site = self.sites.for_task(&entry.task);
            // A full site cannot occupy a global slot or block unrelated jobs
            // later in the queue. Jobs for the same rule keep their FIFO order.
            if let Some(index) = site
                && occupied[index] >= rules[index].concurrent
            {
                continue;
            }
            let Some(slot) = self.capacity.acquire(Protocol::Http) else {
                return;
            };
            if let Err(e) = entry.check_part() {
                entry.fail(e);
                continue;
            }
            let (cancel, rx) = watch::channel(false);
            let progress = Arc::new(Progress {
                expected_binary: transfer::binary_name(&entry.task.name),
                expected_html: transfer::html_name(&entry.task.name),
                done: AtomicU64::new(entry.task.done),
                total: AtomicU64::new(entry.task.total),
                ..Progress::default()
            });
            let job = Job {
                source: entry.task.source.clone(),
                part: entry.part(),
                connections: limits::ceiling(&self.settings, site),
                network: self.settings.extra.network.clone(),
            };
            let limiter = self.limiter.for_job(self.sites.bucket(site));
            limiter.bind_connections(job.connections, entry.task.http_limit);
            let control = Control {
                progress: progress.clone(),
                cancel: rx,
                limiter: limiter.clone(),
            };
            let future = if entry.ed2k.is_some() {
                self.runtime.spawn(ed2k::download(job, control))
            } else if media::matches(&job.source) {
                self.runtime.spawn(media::download(job, control))
            } else {
                let client =
                    network::for_source(&job.source, &self.client, &self.local_client).clone();
                self.runtime.spawn(transfer::download(client, job, control))
            };
            let previous = if entry.ed2k.is_some() {
                entry.task.peers = Some(progress.ed2k_phase());
                // received belongs to this run, even after resuming a file.
                0
            } else {
                entry.task.done
            };
            self.active.insert(
                entry.task.gid.clone(),
                Running {
                    slot,
                    site,
                    limiter,
                    future,
                    progress,
                    cancel,
                    sampled: Instant::now(),
                    previous,
                },
            );
            if let Some(index) = site {
                occupied[index] += 1;
            }
            entry.set_unpublished(Status::Active);
        }
        self.capacity.idle(Protocol::Http);
    }

    // Cancel all requested transfers first. Wait for writers to flush and
    // release their staging handles before acknowledging pause or removal.
    fn stop(&mut self, ids: &[String], target: Status) {
        let ids: HashSet<_> = ids.iter().collect();
        for id in &ids {
            if let Some(active) = self.active.get(*id) {
                let _ = active.cancel.send(true);
            }
        }
        for index in 0..self.queue.entries.len() {
            let entry = &mut self.queue.entries[index];
            if ids.contains(&entry.task.gid) {
                match entry.task.status {
                    Status::Active => self.finish(index, target),
                    Status::Waiting => entry.set_unpublished(target),
                    _ => (),
                }
            }
        }
    }

    fn poll(&mut self) {
        let mut changed = false;
        for i in 0..self.queue.entries.len() {
            let entry = &mut self.queue.entries[i];
            let task = &mut entry.task;
            let Some(active) = self.active.get_mut(&task.gid) else {
                continue;
            };
            if active.future.is_finished() {
                self.finish(i, Status::Paused);
                changed = true;
            } else {
                let total = active.progress.total.load(Ordering::Relaxed);
                changed |= task.total != total;
                task.total = total;
                task.done = active.progress.done.load(Ordering::Relaxed);
                task.connections = active.progress.connections.load(Ordering::Relaxed);
                if let Ok(segments) = active.progress.segments.lock() {
                    task.segments.clone_from(&segments);
                }
                let counter = if entry.ed2k.is_some() {
                    task.peers = Some(active.progress.ed2k_phase());
                    task.diagnostics = active
                        .progress
                        .ed2k_diagnostics
                        .lock()
                        .ok()
                        .and_then(|v| *v)
                        .map(TransferDiagnostics::Ed2k);
                    active.progress.received.load(Ordering::Relaxed)
                } else {
                    task.diagnostics = active
                        .progress
                        .http_diagnostics()
                        .map(TransferDiagnostics::Http);
                    task.done
                };
                let checking = task.peers == Some(PeerPhase::Checking);
                let elapsed = active.sampled.elapsed();
                if checking || elapsed >= Duration::from_millis(150) {
                    task.speed = if checking {
                        0
                    } else {
                        (counter.saturating_sub(active.previous) as f64 / elapsed.as_secs_f64())
                            as u64
                    };
                    active.sampled = Instant::now();
                    active.previous = counter;
                }
                let disposition = active
                    .progress
                    .disposition
                    .lock()
                    .ok()
                    .and_then(|mut d| d.take());
                if let Some(header) = disposition {
                    self.set_name(i, &header);
                    changed = true;
                }
            }
        }
        if changed {
            self.save();
        }
    }

    fn set_name(&mut self, index: usize, disposition: &str) {
        let reserved = self.queue.reserved(&self.queue.entries[index].task.gid);
        let entry = &mut self.queue.entries[index];
        let path = files::destination(
            &entry.request(),
            &entry.task.gid,
            Some(disposition),
            &reserved,
        );
        entry.set_path(path);
    }

    fn finish(&mut self, index: usize, stopped: Status) {
        let gid = &self.queue.entries[index].task.gid;
        let Some(active) = self.active.remove(gid) else {
            return;
        };
        let result = self
            .runtime
            .block_on(active.future)
            .context("下载任务意外结束")
            .and_then(|r| r);
        if let Some(header) = active
            .progress
            .disposition
            .lock()
            .ok()
            .and_then(|mut d| d.take())
        {
            self.set_name(index, &header);
        }
        let reserved = self.queue.reserved(&self.queue.entries[index].task.gid);
        let entry = &mut self.queue.entries[index];
        entry.task.speed = 0;
        entry.task.connections = 0;
        entry.task.peers = None;
        entry.task.diagnostics = None;
        entry.task.done = active.progress.done.load(Ordering::Relaxed);
        entry.task.total = active.progress.total.load(Ordering::Relaxed);
        if let Ok(segments) = active.progress.segments.lock() {
            entry.task.segments.clone_from(&segments);
        }
        match result {
            Ok(false) => {
                entry.set_unpublished(stopped);
                entry.refresh_checkpoint();
            }
            Ok(true) => {
                if let Err(error) = publish(entry, &reserved) {
                    entry.fail(error);
                }
            }
            Err(error) => entry.fail(error),
        }
    }
}

fn publish(entry: &mut Entry, reserved: &[PathBuf]) -> Result<()> {
    let size = entry.check_part()?;
    ensure!(
        size == entry.task.done
            && (entry.task.total == 0 || size == entry.task.total)
            && entry.ed2k.as_ref().is_none_or(|link| size == link.size),
        "已下载数据长度不符"
    );
    let part = entry.part();
    // A late name collision can change the destination. Only the validated
    // staging file is ours. If its identity is unavailable, still publish
    // the download without allowing later removal of the local file.
    let stamp = crate::storage::output::capture(&part).ok().flatten();
    ensure!(
        stamp.as_ref().is_none_or(|s| s.len() == size),
        "临时文件长度已变化"
    );
    let path = files::finalize(&part, &entry.task.path, reserved)?;
    let _ = fs::remove_file(transfer::checkpoint(&part));
    entry.set_path(path);
    entry.task.output_stamp = stamp;
    entry.task.total = size;
    entry.task.status = Status::Complete;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn ed2k_item(dir: &Path) -> Submission {
        Submission {
            source: "ed2k://|file|hello.txt|3|A448017AAF21D8525FC10AE87AA6729D|/".into(),
            directory: dir.join("downloads"),
            filename: None,
            paused: true,
            files: None,
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn output_stamp_follows_the_staged_file_through_numbering_and_restart() -> Result<()> {
        use crate::storage::output::capture;
        for source in [
            "https://example.org/hello.txt",
            "https://example.org/hello.m3u8",
            "https://example.org/hello.mpd",
            "ed2k://|file|hello.txt|3|A448017AAF21D8525FC10AE87AA6729D|/",
        ] {
            let root = tempfile::tempdir()?;
            let path = root.path().join("queue.json");
            let mut queue = Session::load(&path)?;
            queue.admit(Submission {
                source: source.into(),
                directory: root.path().join("downloads"),
                filename: (!source.starts_with("ed2k:")).then(|| "hello.txt".into()),
                paused: false,
                files: None,
            })?;
            let entry = &mut queue.entries[0];
            let part = entry.part();
            let taken = entry.task.path.clone();
            fs::write(&part, b"abc")?;
            let stamp = capture(&part)?;
            assert!(stamp.is_some());
            fs::write(&taken, b"old")?;
            entry.task.done = 3;
            publish(entry, &[])?;
            assert_eq!(entry.task.name, "hello (1).txt");
            assert_eq!(entry.task.output_stamp, stamp);
            assert_eq!(capture(&entry.task.path)?, stamp);
            assert_eq!(fs::read(&taken)?, b"old");
            let published = entry.task.path.clone();
            queue.save(&path)?;

            // Keep the original alive to guarantee a distinct file ID,
            // even when the new occupant has exactly the same contents.
            fs::rename(&published, root.path().join("moved"))?;
            fs::write(&published, b"abc")?;
            let restored = Session::load(&path)?;
            let task = &restored.entries[0].task;
            assert_eq!(task.status, Status::Complete);
            assert_eq!(task.path, published);
            assert_eq!(task.output_stamp, stamp);
            assert_ne!(task.output_stamp, capture(&published)?);
        }
        Ok(())
    }

    #[test]
    fn failed_publication_never_commits_an_output_stamp() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut queue = Session::load(&root.path().join("queue.json"))?;
        queue.admit(ed2k_item(root.path()))?;
        let entry = &mut queue.entries[0];
        let part = entry.part();
        fs::write(&part, b"abc")?;
        entry.task.done = 3;
        // Force finalize to reject the target after the length check.
        entry.task.path = part.clone();
        assert!(publish(entry, &[]).is_err());
        assert!(entry.task.output_stamp.is_none());
        assert_ne!(entry.task.status, Status::Complete);
        assert_eq!(fs::read(part)?, b"abc");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unavailable_output_stamp_does_not_block_publication_or_get_backfilled() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(ed2k_item(root.path()))?;
        let entry = &mut queue.entries[0];
        let part = entry.part();
        fs::write(&part, b"abc")?;
        entry.task.done = 3;
        // A shared write handle permits renaming but prevents capture from
        // excluding writers. Closing it later must not grant a new stamp.
        let busy = fs::File::options().write(true).open(&part)?;
        assert!(crate::storage::output::capture(&part).is_err());
        publish(entry, &[])?;
        drop(busy);
        assert_eq!(entry.task.status, Status::Complete);
        assert_eq!(fs::read(&entry.task.path)?, b"abc");
        assert!(entry.task.output_stamp.is_none());
        queue.save(&path)?;
        assert!(Session::load(&path)?.entries[0].task.output_stamp.is_none());
        Ok(())
    }

    #[test]
    fn ed2k_samples_received_bytes_and_excludes_verification_and_resume() -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let root = tempfile::tempdir()?;
        let (events, _replies) = mpsc::channel();
        let mut worker = Scheduler::open(root.path(), Settings::default(), events)?;
        let mut item = ed2k_item(root.path());
        item.source = item.source.replace("|3|", "|5829044224|");
        worker.queue.admit(item)?;
        let entry = &mut worker.queue.entries[0];
        entry.task.status = Status::Active;
        let gid = entry.task.gid.clone();
        let progress = Arc::new(Progress::default());
        progress.total.store(entry.task.total, Relaxed);
        progress.done.store(crate::ed2k::PART_SIZE, Relaxed);
        progress.received.store(4096, Relaxed);
        // Keep the worker alive until the normal stop path signals it.
        let (cancel, mut rx) = watch::channel(false);
        let future = worker.runtime.spawn(async move {
            rx.changed().await?;
            Ok(false)
        });
        worker.active.insert(
            gid.clone(),
            Running {
                slot: worker.capacity.acquire(Protocol::Http).expect("slot"),
                site: None,
                limiter: worker.limiter.clone(),
                future,
                cancel,
                progress: progress.clone(),
                sampled: Instant::now() - Duration::from_secs(1),
                previous: 0,
            },
        );
        worker.poll();
        let task = &worker.queue.entries[0].task;
        assert_eq!(task.peers, Some(PeerPhase::Sharing));
        assert_eq!(task.done, crate::ed2k::PART_SIZE);
        assert!((1..=4096).contains(&task.speed));

        // Local progress changes without new payload must not spike the rate.
        progress.done.store(2 * crate::ed2k::PART_SIZE, Relaxed);
        worker.active.get_mut(&gid).unwrap().sampled -= Duration::from_secs(1);
        worker.poll();
        assert_eq!(worker.queue.entries[0].task.speed, 0);
        progress.received.fetch_add(512, Relaxed);
        worker.active.get_mut(&gid).unwrap().sampled -= Duration::from_secs(1);
        worker.poll();
        assert!((1..=512).contains(&worker.queue.entries[0].task.speed));
        progress.verifying.store(true, Relaxed);
        worker.poll();
        let task = &worker.queue.entries[0].task;
        assert_eq!(task.peers, Some(PeerPhase::Checking));
        assert_eq!(task.speed, 0);
        worker.stop(&[gid], Status::Paused);
        let task = &worker.queue.entries[0].task;
        assert_eq!(task.status, Status::Paused);
        assert_eq!(task.peers, None);
        assert_eq!((task.done, task.speed), (0, 0));
        Ok(())
    }

    #[test]
    fn ed2k_respects_pause_capacity_rate_changes_and_proxy_policy() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut settings = Settings {
            concurrent: 1,
            download_limit: 8192,
            ..Settings::default()
        };
        // Explicit proxy mode must reject direct eD2k sockets before discovery.
        settings.extra.network.proxy = "http://127.0.0.1:9".into();
        let mut worker = Scheduler::open(root.path(), settings.clone(), events)?;
        worker.add(vec![ed2k_item(root.path())]);
        let Event::Added(ids) = replies.try_recv()? else {
            anyhow::bail!("missing job")
        };
        worker.fill_slots();
        assert!(worker.active.is_empty());
        let other = worker.capacity.acquire(Protocol::Bt).expect("free slot");
        worker.resume(ids.clone());
        worker.fill_slots();
        assert_eq!(worker.queue.entries[0].task.status, Status::Waiting);
        worker.stop(&ids, Status::Paused);
        drop(other);
        worker.fill_slots();
        assert_eq!(worker.queue.entries[0].task.status, Status::Paused);
        worker.resume(ids.clone());
        worker.fill_slots();
        let transfer = &worker.active[&ids[0]];
        assert_eq!(transfer.site, None);
        assert_eq!(transfer.limiter.quantum(), 1024);
        settings.download_limit = 32768;
        worker.apply_settings(&settings)?;
        assert_eq!(worker.active[&ids[0]].limiter.quantum(), 4096);
        worker.finish(0, Status::Paused);
        let entry = &worker.queue.entries[0];
        assert_eq!(entry.task.status, Status::Error);
        assert_eq!(entry.task.peers, None);
        assert!(entry.task.error.contains("代理"), "{}", entry.task.error);
        assert_eq!((entry.task.total, entry.task.done), (3, 0));
        assert_eq!(entry.task.connections, 0);
        assert!(!entry.task.path.exists());
        let part = entry.part();
        assert!(part.exists());
        worker.remove(ids.clone());
        assert!(matches!(replies.try_recv()?, Event::Removed(actual) if actual == ids));
        assert!(!part.exists());
        Ok(())
    }

    #[test]
    fn ed2k_publication_requires_link_length_even_if_runtime_length_is_unknown() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Session::load(&path)?;
        queue.admit(ed2k_item(root.path()))?;
        let entry = &mut queue.entries[0];
        let part = entry.part();
        let checkpoint = transfer::checkpoint(&part);
        fs::write(&checkpoint, b"map")?;
        fs::write(&part, b"ab")?;
        entry.task.total = 0;
        entry.task.done = 2;
        assert!(publish(entry, &[]).is_err());
        assert!(entry.task.output_stamp.is_none());
        assert!(!entry.task.path.exists());
        assert!(part.exists() && checkpoint.exists());
        fs::write(&part, b"abc")?;
        entry.task.done = 3;
        publish(entry, &[])?;
        assert!(!part.exists() && !checkpoint.exists());
        queue.save(&path)?;
        let restored = Session::load(&path)?;
        let file = &restored.entries[0];
        assert_eq!(file.task.status, Status::Complete);
        assert_eq!((file.task.total, file.task.done), (3, 3));
        file.discard_partial()?;
        assert_eq!(fs::read(&file.task.path)?, b"abc");
        Ok(())
    }

    #[test]
    fn failed_client_rebuild_reports_a_settings_rejection_not_a_transfer_error() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut worker = Scheduler::open(root.path(), Settings::default(), events)?;
        let previous = worker.settings.clone();
        let mut invalid = previous.clone();
        invalid.extra.network.proxy = "http://[".into();
        worker.configure(invalid);
        assert!(matches!(replies.try_recv()?, Event::ConfigureFailed(_)));
        assert!(replies.try_recv().is_err());
        assert_eq!(worker.settings, previous);
        Ok(())
    }

    #[test]
    fn scheduled_limit_replaces_and_restores_the_normal_shared_budget() -> Result<()> {
        use chrono::Timelike;
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut settings = Settings {
            download_limit: 8192,
            ..Settings::default()
        };
        let mut worker = Scheduler::open(root.path(), settings.clone(), events)?;
        let budget = worker.limiter.clone();
        assert_eq!(budget.quantum(), 1024);

        let now = (chrono::Local::now().num_seconds_from_midnight() / 60) as u16;
        let schedule = &mut settings.extra.schedule;
        schedule.enabled = true;
        schedule.start_minute = (now + 1320) % 1440;
        schedule.end_minute = (now + 120) % 1440;
        schedule.download_limit = 32768;
        worker.configure(settings);
        assert!(matches!(replies.try_recv()?, Event::Configured(_)));
        assert_eq!(budget.quantum(), 4096);

        // Swap the window boundaries to simulate leaving the scheduled period
        // without resetting the worker or building another limiter.
        let schedule = &mut worker.settings.extra.schedule;
        std::mem::swap(&mut schedule.start_minute, &mut schedule.end_minute);
        worker.refresh_limit();
        assert_eq!(budget.quantum(), 1024);
        Ok(())
    }

    #[test]
    fn a_paused_job_uses_the_reconfigured_proxy_on_resume() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut worker = Scheduler::open(root.path(), Settings::default(), events)?;
        worker.add(vec![Submission {
            source: "http://files.invalid/download.zip".into(),
            directory: root.path().join("downloads"),
            filename: None,
            paused: true,
            files: None,
        }]);
        let Event::Added(ids) = replies.try_recv()? else {
            anyhow::bail!("missing job")
        };
        let proxy = worker
            .runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
        let mut settings = worker.settings.clone();
        settings.extra.network.proxy = format!("http://{}", proxy.local_addr()?);
        settings.extra.network.retries = 0;
        worker.runtime.spawn(async move {
            let app = axum::Router::new().fallback(|| async { "local proxy" });
            axum::serve(proxy, app).await.expect("test proxy");
        });
        worker.configure(settings);
        assert!(matches!(replies.try_recv()?, Event::Configured(_)));
        worker.resume(ids);
        worker.fill_slots();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.active.is_empty() {
            worker.poll();
            assert!(Instant::now() < deadline, "resumed job stalled");
            std::thread::sleep(Duration::from_millis(10));
        }
        let task = &worker.queue.entries[0].task;
        assert_eq!(task.status, Status::Complete, "{task:?}");
        assert_eq!(fs::read(&task.path)?, b"local proxy");
        Ok(())
    }

    #[test]
    fn failed_queue_writes_never_acknowledge_changes_or_orphan_new_parts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (events, replies) = mpsc::channel();
        let mut worker = Scheduler::open(root.path(), Settings::default(), events)?;
        let request = Submission {
            source: "https://example.org/no-network".into(),
            directory: root.path().join("downloads"),
            filename: None,
            paused: true,
            files: None,
        };

        // A file occupying the parent of queue.json forces a deterministic
        // write failure, even for administrators or tests running as root.
        let valid = worker.path.clone();
        worker.path = valid.join("queue.json");
        worker.add(vec![request.clone()]);
        assert!(matches!(replies.try_recv()?, Event::Error(_)));
        assert!(matches!(replies.try_recv()?, Event::Added(ids) if ids.is_empty()));
        assert!(worker.queue.entries.is_empty());
        assert_eq!(fs::read_dir(&request.directory)?.count(), 0);

        worker.path = valid.clone();
        worker.add(vec![request]);
        let gid = worker.queue.entries[0].task.gid.clone();
        let part = worker.queue.entries[0].part();
        assert!(matches!(replies.try_recv()?, Event::Added(ids) if ids == [gid.clone()]));
        fs::write(&part, b"pending data")?;
        worker.path = valid.join("queue.json");
        worker.resume(vec![gid.clone()]);
        assert!(matches!(replies.try_recv()?, Event::Error(_)));
        assert_eq!(worker.queue.entries[0].task.status, Status::Paused);
        worker.remove(vec![gid.clone()]);
        assert!(matches!(replies.try_recv()?, Event::Error(_)));
        assert!(matches!(replies.try_recv()?, Event::Removed(ids) if ids.is_empty()));
        assert_eq!(worker.queue.entries[0].task.gid, gid);
        assert_eq!(Session::load(&valid)?.entries[0].task.gid, gid);
        assert_eq!(fs::read(part)?, b"pending data");
        Ok(())
    }
}
