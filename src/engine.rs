//! Own both native transfer queues. Storage consumes complete snapshots, so
//! publishing just one worker's view would falsely retire the other queue.
pub(crate) mod bt;
mod capacity;
pub(crate) mod disk;
pub(crate) mod http;
mod magnet_sources;
#[cfg(test)]
mod tests;

use crate::model::{Settings, Status, Submission, Task, has_ed2k_scheme};
use anyhow::{Context, Result, bail};
use capacity::{Capacity, Launch};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub enum Command {
    Add(Vec<Submission>),
    Pause(Vec<String>),
    Resume(Vec<String>),
    Remove(Vec<String>),
    ChangeSource {
        gid: String,
        source: String,
        restart: bool,
    },
    SelectFiles {
        gid: String,
        files: Option<Vec<usize>>,
    },
    SetHttpLimit {
        gid: String,
        limit: Option<u32>,
    },
    Configure(Settings),
    Restart,
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    Snapshot(Vec<Task>),
    Ready(String),
    Error(String),
    Offline(String),
    /// Only successful GIDs are acknowledged, including partial batches.
    Added(Vec<String>),
    Removed(Vec<String>),
    Configured(Settings),
    /// Only a response to Configure. Transfer errors may arrive while workers
    /// are acknowledging settings and must never settle that transaction.
    ConfigureFailed(String),
    SourceChanged {
        gid: String,
        retained: bool,
    },
    SourceConflict {
        gid: String,
        source: String,
        reason: String,
        done: u64,
        total: Option<u64>,
    },
    SourceChangeFailed {
        gid: String,
        error: String,
    },
}

type Runner = fn(PathBuf, Launch, Receiver<Command>, Sender<Event>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protocol {
    // HTTP, HLS, DASH and eD2k share one file queue and one side of the slot pool.
    Http,
    Bt,
}

impl Protocol {
    fn source(item: &Submission) -> Option<Self> {
        let source = &item.source;
        if source.starts_with("http://")
            || source.starts_with("https://")
            || has_ed2k_scheme(source)
        {
            Some(Self::Http)
        } else if source.starts_with("magnet:")
            || (Path::new(source).is_absolute()
                && source.to_ascii_lowercase().ends_with(".torrent"))
        {
            Some(Self::Bt)
        } else {
            None
        }
    }

    fn gid(gid: &str) -> Option<Self> {
        if gid.starts_with("http-") || gid.starts_with("ed2k-") {
            Some(Self::Http)
        } else if gid.starts_with("bt-") {
            Some(Self::Bt)
        } else {
            None
        }
    }
}

struct Worker {
    commands: Sender<Command>,
    events: Receiver<Event>,
    thread: Option<JoinHandle<()>>,
    tasks: Vec<Task>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Restart may only reopen a profile once its owner has saved and exited.
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

impl Worker {
    fn spawn(
        run: Runner,
        root: &Path,
        name: &str,
        settings: &Settings,
        capacity: &Capacity,
    ) -> Result<Self> {
        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        let launch = Launch {
            settings: settings.clone(),
            capacity: capacity.clone(),
        };
        let profile = root.join(name);
        let thread = thread::Builder::new()
            .name(format!("paperwing-{name}"))
            .spawn(move || run(profile, launch, input, output))?;
        Ok(Self {
            commands,
            events,
            thread: Some(thread),
            tasks: vec![],
        })
    }

    fn receive(&self, deadline: Instant) -> Result<Event> {
        let event = self
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .context("下载引擎响应超时或已退出")?;
        match event {
            Event::Offline(message) => bail!("{message}"),
            event => Ok(event),
        }
    }

    fn ready(&mut self) -> Result<()> {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let mut started = false;
        loop {
            match self.receive(deadline)? {
                Event::Ready(_) => started = true,
                Event::Snapshot(tasks) if started => {
                    self.tasks = tasks;
                    return Ok(());
                }
                Event::Error(error) => bail!("{error}"),
                _ => bail!("下载引擎启动顺序异常"),
            }
        }
    }

    /// Commands for the same worker are serialized. Consume the snapshot
    /// after a mutation before publishing the merged view of both queues.
    fn apply(
        &mut self,
        command: Command,
        output: &Sender<Event>,
        ids: &mut Vec<String>,
    ) -> Result<()> {
        let adding = matches!(command, Command::Add(_));
        let needs_ack = adding || matches!(command, Command::Remove(_));
        self.commands
            .send(command)
            .map_err(|_| anyhow::anyhow!("下载引擎已退出"))?;
        if !needs_ack {
            return Ok(());
        }
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let mut acknowledged = false;
        loop {
            match self.receive(deadline)? {
                Event::Snapshot(tasks) => {
                    self.tasks = tasks;
                    if acknowledged {
                        return Ok(());
                    }
                }
                Event::Added(accepted) if adding && !acknowledged => {
                    ids.extend(accepted);
                    acknowledged = true;
                }
                Event::Removed(accepted) if !adding && !acknowledged => {
                    ids.extend(accepted);
                    acknowledged = true;
                }
                event @ (Event::Error(_)
                | Event::SourceChanged { .. }
                | Event::SourceConflict { .. }
                | Event::SourceChangeFailed { .. }) => output.send(event)?,
                _ => bail!("任务操作确认顺序异常"),
            }
        }
    }

    fn configure(&mut self, settings: &Settings, output: &Sender<Event>) -> Result<()> {
        self.commands
            .send(Command::Configure(settings.clone()))
            .map_err(|_| anyhow::anyhow!("下载引擎已退出"))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let mut configured = false;
        loop {
            match self.receive(deadline)? {
                Event::Snapshot(tasks) => {
                    self.tasks = tasks;
                    if configured {
                        return Ok(());
                    }
                }
                Event::Configured(actual) if actual == *settings => configured = true,
                event @ (Event::Error(_)
                | Event::SourceChanged { .. }
                | Event::SourceConflict { .. }
                | Event::SourceChangeFailed { .. }) => output.send(event)?,
                Event::ConfigureFailed(message) => bail!("{message}"),
                _ => bail!("下载设置确认异常"),
            }
        }
    }

    fn poll(&mut self, output: &Sender<Event>) -> Result<bool> {
        let mut changed = false;
        // Coalesce pending progress updates into one complete snapshot.
        for _ in 0..64 {
            match self.events.try_recv() {
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => bail!("下载引擎意外退出"),
                Ok(Event::Snapshot(tasks)) => {
                    changed |= self.tasks != tasks;
                    self.tasks = tasks;
                }
                Ok(
                    event @ (Event::Error(_)
                    | Event::SourceChanged { .. }
                    | Event::SourceConflict { .. }
                    | Event::SourceChangeFailed { .. }),
                ) => output.send(event)?,
                Ok(Event::Offline(message)) => bail!("{message}"),
                Ok(_) => bail!("收到意外的下载引擎响应"),
            }
        }
        Ok(changed)
    }
}

struct Router<'a> {
    capacity: Capacity,
    http: Worker,
    bt: Worker,
    output: &'a Sender<Event>,
}

impl Drop for Router<'_> {
    fn drop(&mut self) {
        // The first queue to stop must not wake new transfers in the
        // second one while workers are saving their sessions and exiting.
        self.capacity.freeze(true);
    }
}

impl Router<'_> {
    fn snapshot(&self) -> Result<()> {
        let tasks = self.http.tasks.iter().chain(&self.bt.tasks);
        // A newly started task can report its progress before the old
        // slot owner's stop snapshot arrives on the other channel.
        if tasks
            .clone()
            .filter(|task| task.status == Status::Active)
            .count()
            <= self.capacity.limit()
        {
            self.output
                .send(Event::Snapshot(tasks.cloned().collect()))?;
        }
        Ok(())
    }

    /// Group adjacent commands, preserving the original order of successful
    /// IDs even when a batch interleaves protocols and some items fail.
    fn dispatch<T: Clone>(
        &mut self,
        items: &[T],
        protocol: impl Fn(&T) -> Option<Protocol>,
        command: fn(Vec<T>) -> Command,
        ack: Option<fn(Vec<String>) -> Event>,
    ) -> Result<()> {
        let mut ids = Vec::new();
        let result = items
            .chunk_by(|a, b| protocol(a) == protocol(b))
            .try_for_each(|group| {
                let worker = match protocol(&group[0]) {
                    Some(Protocol::Http) => &mut self.http,
                    Some(Protocol::Bt) => &mut self.bt,
                    None => {
                        self.output.send(Event::Error(
                            "仅支持 HTTP、HTTPS、电驴文件链接、磁力链接和种子文件".into(),
                        ))?;
                        return Ok(());
                    }
                };
                worker.apply(command(group.to_vec()), self.output, &mut ids)
            });
        if let Some(ack) = ack {
            self.output.send(ack(ids))?;
        }
        result?;
        if ack.is_some() {
            self.snapshot()?;
        }
        Ok(())
    }

    fn drive(mut self, settings: &mut Settings, commands: &Receiver<Command>) -> Result<bool> {
        self.http.ready().context("HTTP / eD2k 引擎启动失败")?;
        self.bt.ready().context("BT 引擎启动失败")?;
        self.output
            .send(Event::Ready("Rust HTTP + eD2k + BT".into()))?;
        self.snapshot()?;
        loop {
            let http_changed = self.http.poll(self.output)?;
            let bt_changed = self.bt.poll(self.output)?;
            if http_changed || bt_changed {
                self.snapshot()?;
            }
            match commands.recv_timeout(Duration::from_millis(40)) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) | Ok(Command::Shutdown) => return Ok(false),
                Ok(Command::Restart) => return Ok(true),
                Ok(Command::SetHttpLimit { gid, limit }) => {
                    if gid.starts_with("http-") {
                        self.http
                            .commands
                            .send(Command::SetHttpLimit { gid, limit })?;
                    } else {
                        self.output
                            .send(Event::Error("只能调整普通 HTTP 任务的连接上限".into()))?;
                    }
                }
                Ok(Command::SelectFiles { gid, files }) => {
                    if gid.starts_with("bt-") {
                        self.bt.commands.send(Command::SelectFiles { gid, files })?;
                    } else {
                        self.output
                            .send(Event::Error("只能修改 BT 任务的文件选择".into()))?;
                    }
                }
                Ok(Command::ChangeSource {
                    gid,
                    source,
                    restart,
                }) => {
                    if !gid.starts_with("http-") {
                        self.output.send(Event::SourceChangeFailed {
                            gid,
                            error: "只能更换 HTTP 任务的下载链接".into(),
                        })?;
                    } else {
                        self.http.commands.send(Command::ChangeSource {
                            gid,
                            source,
                            restart,
                        })?;
                    }
                }
                Ok(Command::Add(batch)) => {
                    self.dispatch(&batch, Protocol::source, Command::Add, Some(Event::Added))?
                }
                Ok(Command::Remove(ids)) => self.dispatch(
                    &ids,
                    |id| Protocol::gid(id),
                    Command::Remove,
                    Some(Event::Removed),
                )?,
                Ok(Command::Pause(ids)) => {
                    self.dispatch(&ids, |id| Protocol::gid(id), Command::Pause, None)?
                }
                Ok(Command::Resume(ids)) => {
                    self.dispatch(&ids, |id| Protocol::gid(id), Command::Resume, None)?
                }
                Ok(Command::Configure(next)) => {
                    if let Err(error) = crate::storage::validate(&next).and_then(|()| {
                        fs::create_dir_all(&next.directory).context("无法创建下载目录")
                    }) {
                        self.output
                            .send(Event::ConfigureFailed(format!("{error:#}")))?;
                        continue;
                    }
                    // On a partial failure both workers close and restart with
                    // the previous settings. Never commit a half-applied change.
                    self.capacity.freeze(true);
                    if let Err(error) = self
                        .http
                        .configure(&next, self.output)
                        .and_then(|()| self.bt.configure(&next, self.output))
                    {
                        self.output
                            .send(Event::ConfigureFailed(format!("{error:#}")))?;
                        return Ok(true);
                    }
                    self.capacity.freeze(false);
                    *settings = next.clone();
                    self.output.send(Event::Configured(next))?;
                    self.snapshot()?;
                }
            }
        }
    }
}

pub fn run(
    data_dir: PathBuf,
    settings: Settings,
    commands: Receiver<Command>,
    events: Sender<Event>,
) {
    supervise(data_dir, settings, commands, events, http::run, bt::run)
}

fn supervise(
    root: PathBuf,
    mut settings: Settings,
    commands: Receiver<Command>,
    events: Sender<Event>,
    http_run: Runner,
    bt_run: Runner,
) {
    loop {
        let result = (|| {
            let capacity = Capacity::new(settings.concurrent);
            let router = Router {
                http: Worker::spawn(http_run, &root, "http", &settings, &capacity)?,
                bt: Worker::spawn(bt_run, &root, "bt", &settings, &capacity)?,
                capacity,
                output: &events,
            };
            router.drive(&mut settings, &commands)
        })();
        match result {
            Ok(true) => continue,
            Ok(false) => return,
            Err(error) => {
                if events.send(Event::Offline(format!("{error:#}"))).is_err() {
                    return;
                }
            }
        }
        loop {
            match commands.recv() {
                Ok(Command::Restart) => break,
                Ok(Command::Configure(_)) => {
                    let _ = events.send(Event::ConfigureFailed("请先重启下载引擎".into()));
                }
                Ok(Command::ChangeSource { gid, .. }) => {
                    let _ = events.send(Event::SourceChangeFailed {
                        gid,
                        error: "下载引擎未就绪".into(),
                    });
                }
                Err(_) | Ok(Command::Shutdown) => return,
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
