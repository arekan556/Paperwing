//! The desktop is the only writer. A native host can read a small projection
//! of accepted captures without opening the journal or taking either lock.
use super::{check_dir, now_ms, read_limited, receipts};
use crate::{model::Status, storage::Store};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

const BATCH: usize = 12;
const TRACKED: usize = 2 * BATCH; // Recent captures from Chrome and Edge.
const SNAPSHOT_BYTES: usize = 4096;
const SAMPLE_MS: u64 = 1_000;
const REFRESH_MS: u64 = 10_000;
const STALE_MS: u64 = 3 * REFRESH_MS;
const JS_MAX: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl State {
    fn live(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    receipt: String,
    state: State,
    done: u64,
    total: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    updated: u64,
    items: Vec<Item>,
}

pub(super) fn query(profile: &Path, ids: &[String]) -> Result<Value> {
    ensure!(
        (1..=BATCH).contains(&ids.len()) && ids.iter().all(|id| receipts::valid(id)),
        "接管回执无效"
    );
    let now = now_ms()?;
    let mut allowed = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        if !ids[..index].contains(id)
            && let Some(since) = receipts::accepted_at(profile, id, now)
        {
            allowed.push((id, since));
        }
    }
    let empty = json!({"ok":true,"items":[]});
    if allowed.is_empty() {
        return Ok(empty);
    }
    let path = profile.join("bridge").join("progress.json");
    let Ok(data) = read_limited(&path, SNAPSHOT_BYTES) else {
        return Ok(empty);
    };
    let snapshot: Snapshot = serde_json::from_slice(&data)?;
    let Some(age) = now.checked_sub(snapshot.updated) else {
        return Ok(empty);
    };
    let items: Vec<_> = allowed
        .into_iter()
        .filter(|(_, since)| *since <= snapshot.updated)
        .filter_map(|(id, _)| snapshot.items.iter().find(|item| item.receipt == *id))
        .filter(|item| {
            (!item.state.live() || age < STALE_MS)
                && item.done <= JS_MAX
                && item
                    .total
                    .is_none_or(|v| v > 0 && v >= item.done && v <= JS_MAX)
        })
        .collect();
    Ok(json!({"ok":true, "items":items}))
}

// Bindings belong to this desktop session. Never reconstruct them from a
// URL, row index or a previous run's snapshot.
struct Binding {
    gid: String,
    created: i64,
    receipt: String,
    since: u64,
}

#[derive(Default)]
pub(crate) struct Progress {
    profile: Option<PathBuf>,
    bindings: Vec<Binding>,
    last: Option<Snapshot>,
    next: Option<u64>,
    retry_after: u64,
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.last.is_some()
            && let Some(profile) = &self.profile
        {
            discard(profile);
        }
    }
}

impl Progress {
    pub(crate) fn track(&mut self, gid: &str, created: i64, receipt: String) {
        if !gid.starts_with("http-")
            || !receipts::valid(&receipt)
            || self.bindings.iter().any(|entry| entry.receipt == receipt)
        {
            return;
        }
        let Ok(since) = now_ms() else { return };
        if self.bindings.len() == TRACKED {
            self.bindings.remove(0);
        }
        self.bindings.push(Binding {
            gid: gid.to_owned(),
            created,
            receipt,
            since,
        });
    }

    // The router coalesces unchanged snapshots. Flush a trailing byte sample
    // and renew the live lease even when the queue is idle.
    pub(crate) fn tick(&mut self, profile: &Path, store: &Store) {
        if let Some(next) = self.next
            && let Ok(now) = now_ms()
            && now >= next
        {
            self.publish(profile, store, now);
        }
    }

    pub(crate) fn refresh(&mut self, profile: &Path, store: &Store) {
        if self.profile.is_none() {
            // Only the desktop owning this profile cleans up after a crash.
            discard(profile);
            self.profile = Some(profile.to_owned());
        }
        if !self.bindings.is_empty()
            && let Ok(now) = now_ms()
        {
            self.publish(profile, store, now);
        }
    }

    fn publish(&mut self, profile: &Path, store: &Store, now: u64) {
        if now < self.retry_after {
            return;
        }
        let mut items = Vec::new();
        self.bindings.retain(|binding| {
            let Some(task) = store.task(&binding.gid) else {
                return false;
            };
            if task.created != binding.created
                || now
                    .checked_sub(binding.since)
                    .is_none_or(|age| age >= receipts::HISTORY_MS)
            {
                return false;
            }
            let state = match task.status {
                Status::Waiting => State::Queued,
                Status::Active => State::Running,
                Status::Paused => State::Paused,
                Status::Complete | Status::Seeding => State::Completed,
                Status::Error => State::Failed,
                Status::Removed => State::Cancelled,
            };
            if state.live() && !store.live(&binding.gid) {
                return false;
            }
            items.push(Item {
                receipt: binding.receipt.clone(),
                state,
                done: task.done,
                total: (task.total > 0 && task.total >= task.done && task.total <= JS_MAX)
                    .then_some(task.total),
            });
            true
        });
        let live = items.iter().any(|item| item.state.live());
        self.next = self
            .bindings
            .first()
            .map(|b| b.since + receipts::HISTORY_MS);
        if let Some(last) = &self.last {
            let interval = if last.items == items {
                if !live {
                    return;
                }
                REFRESH_MS
            } else if last
                .items
                .iter()
                .map(|i| (&i.receipt, i.state))
                .eq(items.iter().map(|i| (&i.receipt, i.state)))
            {
                SAMPLE_MS
            } else {
                0 // Admission, pause, deletion and completion are immediate.
            };
            if now < last.updated + interval {
                self.next = Some(last.updated + interval);
                return;
            }
        }
        let snapshot = Snapshot {
            updated: now,
            items,
        };
        if write(profile, &snapshot).is_ok() {
            self.retry_after = 0;
            if live {
                self.next = Some(now + REFRESH_MS);
            }
            self.last = Some(snapshot);
        } else {
            // A missed sample cannot roll back a durable admission.
            self.retry_after = now + SAMPLE_MS;
            self.next = Some(self.retry_after);
        }
    }
}

fn discard(profile: &Path) {
    let dir = profile.join("bridge");
    let path = dir.join("progress.json");
    if check_dir(profile).is_ok()
        && check_dir(&dir).is_ok()
        && read_limited(&path, SNAPSHOT_BYTES)
            .is_ok_and(|data| serde_json::from_slice::<Snapshot>(&data).is_ok())
    {
        let _ = std::fs::remove_file(path);
    }
}

fn write(profile: &Path, snapshot: &Snapshot) -> Result<()> {
    check_dir(profile)?;
    let dir = profile.join("bridge");
    check_dir(&dir)?;
    let data = serde_json::to_vec(snapshot)?;
    ensure!(data.len() <= SNAPSHOT_BYTES, "进度快照过大");
    // Atomic, disposable samples do not need a synchronous disk flush.
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&data)?;
    file.persist(dir.join("progress.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Task;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn progress_does_not_cross_desktop_sessions_or_rebind_a_reused_id() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut store = Store::open(root)?;
        let url = "https://example.org/file";
        let id = crate::bridge::test_capture(root, url)?;
        crate::bridge::claim_for(root, &id, url)?;
        crate::bridge::finish(root, &id, true)?;
        store.ingest(vec![Task {
            gid: "http-first".into(),
            created: 17,
            source: url.into(),
            status: Status::Active,
            done: 12,
            ..Default::default()
        }])?;
        let path = root.join("bridge/progress.json");
        let read = || crate::bridge::test_progress(root, &[&id]);
        let mut tracker = Progress::default();
        tracker.track("http-first", 17, id.clone());
        tracker.refresh(root, &store);
        assert_eq!(read()?["items"][0]["done"], 12);
        let previous = fs::read(&path)?;
        drop(tracker);
        assert_eq!(read()?["items"], json!([]));

        // Simulate an interrupted shutdown that left its projection on disk.
        fs::write(&path, previous)?;
        let mut restarted = Progress::default();
        restarted.refresh(root, &store);
        assert_eq!(read()?["items"], json!([]));
        restarted.track("http-first", 16, id.clone());
        restarted.refresh(root, &store);
        assert_eq!(read()?["items"], json!([]));
        assert_eq!(crate::bridge::test_status(root, &id)?, "accepted");
        Ok(())
    }

    #[test]
    fn progress_caps_recent_bindings_and_never_redirects_duplicates() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut store = Store::open(root)?;
        fs::create_dir(root.join("bridge"))?;
        store.ingest(
            ["http-first", "http-other", "bt-other"]
                .into_iter()
                .enumerate()
                .map(|(i, gid)| Task {
                    gid: gid.into(),
                    created: 17,
                    done: i as u64 + 1,
                    status: Status::Active,
                    ..Default::default()
                })
                .collect(),
        )?;
        let mut tracker = Progress::default();
        let ids: Vec<_> = (0..25)
            .map(|_| Uuid::new_v4().simple().to_string())
            .collect();
        for id in &ids {
            tracker.track("http-first", 17, id.clone());
        }
        tracker.track("http-other", 17, ids[24].clone());
        tracker.track("bt-other", 17, Uuid::new_v4().simple().to_string());
        tracker.refresh(root, &store);
        let snapshot: Snapshot =
            serde_json::from_slice(&fs::read(root.join("bridge/progress.json"))?)?;
        assert_eq!(snapshot.items.len(), 24);
        for (item, id) in snapshot.items.iter().zip(&ids[1..]) {
            assert_eq!(&item.receipt, id);
            assert_eq!(item.done, 1);
        }
        Ok(())
    }

    #[test]
    fn progress_retries_and_coalesces_only_byte_changes_without_persisting_task_details()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut store = Store::open(root)?;
        let path = root.join("bridge/progress.json");
        fs::create_dir_all(&path)?; // First attempt cannot replace a directory.
        let mut tracker = Progress::default();
        let receipt = Uuid::new_v4().simple().to_string();
        tracker.track("http-private", 17, receipt.clone());
        let now = now_ms()?;
        let mut sample = |offset, done, status| -> Result<()> {
            store.ingest(vec![Task {
                gid: "http-private".into(),
                created: 17,
                source: "https://example.org/private".into(),
                path: root.join("private.bin"),
                name: "private.bin".into(),
                error: "sensitive".into(),
                done,
                status,
                total: 100,
                ..Default::default()
            }])?;
            tracker.publish(root, &store, now + offset);
            Ok(())
        };
        sample(0, 1, Status::Active)?;
        fs::remove_dir(&path)?;
        sample(100, 2, Status::Active)?;
        assert!(!path.exists(), "failed samples should back off");
        sample(1_000, 3, Status::Active)?;
        sample(1_200, 4, Status::Active)?;
        let read = || -> Result<Value> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
        assert_eq!(
            read()?,
            json!({"updated":now + 1_000, "items":[
                {"receipt":receipt, "state":"running", "done":3, "total":100}
            ]})
        );
        sample(2_000, 4, Status::Active)?;
        assert_eq!(read()?["items"][0]["done"], 4);
        sample(2_100, 5, Status::Paused)?;
        assert_eq!(read()?["items"][0]["state"], "paused");
        sample(2_200, 5, Status::Paused)?;
        assert_eq!(read()?["updated"], now + 2_100);
        sample(12_100, 5, Status::Paused)?;
        assert_eq!(read()?["updated"], now + 12_100);
        sample(3_600_001, 5, Status::Paused)?;
        assert_eq!(read()?["items"], json!([]));
        Ok(())
    }

    #[test]
    fn progress_must_postdate_admission_even_if_the_older_snapshot_is_recent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dir = root.join("bridge");
        fs::create_dir(&dir)?;
        let receipt = Uuid::new_v4().simple().to_string();
        let now = now_ms()?;
        fs::write(
            dir.join(format!("receipt-{receipt}.json")),
            serde_json::to_vec(&json!({
                "state":"accepted", "changed":now
            }))?,
        )?;
        fs::write(
            dir.join("progress.json"),
            serde_json::to_vec(&json!({
                "updated":now-1, "items":[
                    {"receipt":receipt,"state":"completed","done":500,"total":500}
                ]
            }))?,
        )?;
        assert_eq!(query(root, &[receipt])?, json!({"ok":true,"items":[]}));
        Ok(())
    }
}
