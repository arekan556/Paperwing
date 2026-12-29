//! The router emits exactly one Added per Add in command order, including
//! rejections. A merged snapshot can be delayed while a transfer changes slots.
//! Keep those two stages separate so overlapping requests cannot swap receipts.
use super::{
    Command, Incoming, IncomingTask, Journal, Result, Sender, Status, Submission, Update, bridge,
    durable,
};
use crate::file_rules;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

#[derive(Default)]
pub(super) struct Additions {
    pub(super) progress: bridge::Progress,
    delivered: VecDeque<String>,
    sent: VecDeque<Admission>,
    acknowledged: Vec<Confirmation>,
}

enum Admission {
    New(Option<PathBuf>),
    Incoming(IncomingBatch),
    Retry(String),
    Cancelled,
}

// Claims have already been matched against the exact original browser
// address. Key the commit confirmation by the selected magnet the engine
// will save. Collisions cannot transfer one row's receipt to another.
fn bind_choices(batch: &mut [Submission], admission: &mut Admission) -> Result<()> {
    if !batch
        .iter()
        .any(|item| item.files.is_some() && item.source.starts_with("magnet:"))
    {
        return Ok(());
    }
    let mut confirmations = HashMap::new();
    for item in batch {
        let original = item.source.clone();
        if item.source.starts_with("magnet:")
            && let Some(indices) = &item.files
        {
            item.source = crate::engine::bt::selected_source(&original, indices)?;
        }
        if let Admission::Incoming(incoming) = admission {
            let claims = incoming
                .sources
                .remove(&original)
                .ok_or_else(|| anyhow::anyhow!("未找到对应的下载请求"))?;
            anyhow::ensure!(
                confirmations.insert(item.source.clone(), claims).is_none(),
                "重复的磁力文件选择，请保留一项"
            );
        }
    }
    if let Admission::Incoming(incoming) = admission {
        incoming.sources = confirmations;
    }
    Ok(())
}

enum Confirmation {
    Retry(String, String),
    Incoming(Vec<String>, IncomingBatch),
}

struct IncomingBatch {
    // An empty list represents a manual submission. An automatic row with
    // no valid claims is removed before it reaches the transfer queue.
    sources: HashMap<String, Vec<Claim>>,
    remember: Option<PathBuf>,
}

struct Claim {
    profile: PathBuf,
    receipt: String,
    accepted: bool,
}

impl Claim {
    fn accept(mut self) -> Result<String> {
        bridge::finish(&self.profile, &self.receipt, true)?;
        self.accepted = true;
        Ok(std::mem::take(&mut self.receipt))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        // Also release on failed sends, failed commits and missing final
        // snapshots. The extension keeps the browser transfer in these cases.
        if !self.accepted {
            let _ = bridge::finish(&self.profile, &self.receipt, false);
        }
    }
}

impl Journal {
    pub(super) fn cancel_additions(&mut self) {
        let mut rejected = 0;
        for entry in self.additions.acknowledged.drain(..) {
            if matches!(entry, Confirmation::Incoming(..)) {
                rejected += 1;
            }
        }
        // Offline workers still send an empty Added for commands in their
        // channel. Keep their places and settle each incoming batch once.
        for entry in &mut self.additions.sent {
            match entry {
                Admission::Incoming(_) => {
                    *entry = Admission::Cancelled;
                    rejected += 1;
                }
                Admission::Cancelled => {}
                _ => *entry = Admission::New(None),
            }
        }
        for _ in 0..rejected {
            self.reject_add("未能保存下载任务，浏览器将继续下载");
        }
    }

    fn prepare_add(&self, batch: &mut [Submission]) -> Result<Option<PathBuf>> {
        let settings = self.store.settings();
        // Remember the chosen base directory, before type-specific folders.
        let remember = batch
            .first()
            .filter(|_| settings.extra.files.remember)
            .map(|item| item.directory.clone());
        file_rules::apply(batch, settings, self.store.tasks())?;
        Ok(remember)
    }

    pub(super) fn submit_incoming(
        &mut self,
        items: Vec<IncomingTask>,
        commands: &Sender<Command>,
    ) -> Result<()> {
        let mut batch = Vec::with_capacity(items.len());
        #[derive(Default)]
        struct Origins {
            independent: bool,
            receipts: Vec<String>,
        }
        let mut origins = HashMap::<String, Origins>::new();
        let mut skipped = false;
        for IncomingTask {
            item,
            receipts,
            independent,
        } in items
        {
            // A cancelled row must not reserve the same filename as a valid one.
            if !independent && !receipts.iter().any(|id| bridge::pending(&self.profile, id)) {
                skipped = true;
                continue;
            }
            let origin = origins.entry(item.source.clone()).or_insert_with(|| {
                batch.push(item);
                Origins::default()
            });
            origin.independent |= independent;
            origin.receipts.extend(receipts);
        }
        let remember = match self.prepare_add(&mut batch) {
            Ok(remember) => remember,
            Err(error) => {
                for id in origins.into_values().flat_map(|row| row.receipts) {
                    if bridge::pending(&self.profile, &id) {
                        let _ = bridge::finish(&self.profile, &id, false);
                    }
                }
                self.reject_add(error);
                return Ok(());
            }
        };
        let mut sources = HashMap::with_capacity(batch.len());
        batch.retain(|item| {
            // The browser may have cancelled while a remote path was checked.
            // Only automatic-only rows require a live source-bound claim.
            let origin = origins.remove(&item.source).expect("incoming source");
            let mut claims = Vec::new();
            for receipt in origin.receipts {
                let origin = crate::model::variant_origin(&item.source);
                if bridge::claim_for(&self.profile, &receipt, origin).is_ok() {
                    claims.push(Claim {
                        profile: self.profile.clone(),
                        receipt,
                        accepted: false,
                    });
                }
            }
            if !origin.independent && claims.is_empty() {
                skipped = true;
                return false;
            }
            sources.insert(item.source.clone(), claims);
            true
        });
        if batch.is_empty() {
            self.reject_add("没有可加入的下载任务，接管请求可能已取消或过期");
            return Ok(());
        }
        if skipped {
            self.notify(Update::Error("已跳过失效或已取消的接管请求".into()));
        }
        let incoming = IncomingBatch { sources, remember };
        self.dispatch_add(batch, Admission::Incoming(incoming), commands)
    }

    pub(super) fn deliver_draft(&mut self, draft: Incoming) {
        let receipt = draft.receipt.clone();
        let sent = self.out.send(Update::Browser(draft)).is_ok();
        if let Some(id) = receipt {
            if !sent {
                let _ = bridge::finish(&self.profile, &id, false);
                return;
            }
            // Prune in arrival order. Even an ignored draft has a bounded
            // lease, so tracking a busy browser does not grow indefinitely.
            let delivered = &mut self.additions.delivered;
            while delivered
                .front()
                .is_some_and(|old| !bridge::pending(&self.profile, old))
            {
                delivered.pop_front();
            }
            delivered.push_back(id);
        }
    }

    pub(super) fn close_drafts(&mut self) {
        // A window can disappear after send() but before it reads the draft.
        // Claimed requests already belong to the engine acknowledgment drain.
        for id in self.additions.delivered.drain(..) {
            if bridge::pending(&self.profile, &id) {
                let _ = bridge::finish(&self.profile, &id, false);
            }
        }
    }

    fn reject_add(&self, error: impl std::fmt::Display) {
        self.notify(Update::Error(format!("{error:#}")));
        self.notify(Update::Added(0));
    }

    pub(super) fn submit(
        &mut self,
        mut batch: Vec<Submission>,
        commands: &Sender<Command>,
    ) -> Result<()> {
        let remember = match self.prepare_add(&mut batch) {
            Ok(remember) => remember,
            Err(error) => {
                self.reject_add(error);
                return Ok(());
            }
        };
        self.dispatch_add(batch, Admission::New(remember), commands)
    }

    pub(super) fn resubmit(
        &mut self,
        old: String,
        batch: Vec<Submission>,
        commands: &Sender<Command>,
    ) -> Result<()> {
        self.dispatch_add(batch, Admission::Retry(old), commands)
    }

    fn dispatch_add(
        &mut self,
        mut batch: Vec<Submission>,
        mut admission: Admission,
        commands: &Sender<Command>,
    ) -> Result<()> {
        if let Err(error) = bind_choices(&mut batch, &mut admission) {
            drop(admission);
            self.reject_add(error);
            return Ok(());
        }
        if commands.send(Command::Add(batch)).is_err() {
            if matches!(admission, Admission::Incoming(_)) {
                drop(admission);
                self.reject_add("引擎已退出，无法加入下载任务");
            }
            anyhow::bail!("引擎已退出");
        }
        self.additions.sent.push_back(admission);
        Ok(())
    }

    fn remember(&self, directory: Option<PathBuf>) {
        if let Some(directory) = directory
            && let Err(error) = file_rules::remember(&self.profile, &directory)
        {
            self.notify(Update::Error(format!(
                "任务已加入，未能记住保存目录：{error:#}"
            )));
        }
    }

    pub(super) fn added(&mut self, gids: Vec<String>) {
        let Some(entry) = self.additions.sent.pop_front() else {
            // Never use an unsolicited acknowledgment to resolve a capture.
            return;
        };
        match entry {
            Admission::Cancelled => {}
            Admission::Incoming(batch) => {
                if gids.is_empty() || gids.len() > batch.sources.len() {
                    drop(batch);
                    self.reject_add("未能确认下载任务，浏览器将继续下载");
                    return;
                }
                self.additions
                    .acknowledged
                    .push(Confirmation::Incoming(gids, batch));
            }
            _ if gids.is_empty() => self.notify(Update::Added(0)),
            Admission::New(remember) => {
                self.notify(Update::Added(gids.len()));
                self.remember(remember);
            }
            Admission::Retry(old) => {
                self.additions
                    .acknowledged
                    .push(Confirmation::Retry(gids[0].clone(), old));
                self.notify(Update::Added(gids.len()));
            }
        }
    }

    fn confirmed_task(&self, gid: &str) -> Option<&super::Task> {
        self.store
            .task(gid)
            .filter(|task| task.status != Status::Error && self.store.live(gid))
    }

    fn confirm_incoming(&mut self, gids: Vec<String>, mut batch: IncomingBatch) {
        // Added contains only successful IDs. Resolve each ID against the
        // committed snapshot, never against the position of an input row.
        let mut count = 0;
        let mut failed = None;
        for gid in gids {
            let Some(task) = self.confirmed_task(&gid) else {
                continue;
            };
            let Some(claims) = batch.sources.remove(&task.source) else {
                continue;
            };
            if !claims.is_empty() && !gid.starts_with("http-") {
                batch.sources.insert(task.source.clone(), claims);
                continue;
            }
            count += 1;
            let created = task.created;
            for claim in claims {
                match claim.accept() {
                    Ok(receipt) => self.additions.progress.track(&gid, created, receipt),
                    Err(error) => {
                        failed.get_or_insert(error);
                    }
                }
            }
        }
        if !batch.sources.is_empty() {
            let missing = batch.sources.len();
            drop(batch.sources);
            self.notify(Update::Error(format!(
                "有 {missing} 个下载任务未能确认加入"
            )));
        }
        // Finish the dialog first so a post-admission warning stays visible.
        self.notify(Update::Added(count));
        if count > 0 {
            self.remember(batch.remember);
        }
        if let Some(error) = failed {
            self.notify(Update::Error(format!(
                "任务已加入，浏览器可能仍在下载：{error:#}"
            )));
        }
    }

    pub(super) fn confirm_additions(&mut self) -> Result<()> {
        for entry in std::mem::take(&mut self.additions.acknowledged) {
            match entry {
                Confirmation::Retry(gid, old) if self.confirmed_task(&gid).is_some() => {
                    durable(|| self.store.forget(std::slice::from_ref(&old)))?;
                }
                Confirmation::Retry(..) => {}
                Confirmation::Incoming(gids, batch) => self.confirm_incoming(gids, batch),
            }
        }
        Ok(())
    }
}
