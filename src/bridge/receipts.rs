//! Receipts never contain a URL or browser download identifier. All mutations
//! use the same per-profile lock across the GUI and short-lived native hosts.
use super::{check_dir, directory, lock_file, now_ms, read_limited, store};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LEASE_MS: u64 = 180_000;
pub(super) const HISTORY_MS: u64 = 3_600_000;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Pending,
    Claimed,
    Accepted,
    Cancelled,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    state: State,
    changed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<[u8; 32]>,
}

// Bind pending drafts to one canonical URL even if files are interchanged
// or a desktop field is edited. Discard the digest as soon as we claim it.
fn fingerprint(id: &str, source: &str) -> Result<[u8; 32]> {
    let canonical = url::Url::parse(source)?;
    Ok(Sha256::new()
        .chain_update(id.as_bytes())
        .chain_update(canonical.as_str().as_bytes())
        .finalize()
        .into())
}

impl Record {
    fn matches(&self, id: &str, source: &str) -> bool {
        super::allowed_link(source, true)
            && fingerprint(id, source).is_ok_and(|digest| self.source == Some(digest))
    }

    fn current(&self, now: u64) -> State {
        match self.state {
            State::Pending | State::Claimed
                if now
                    .checked_sub(self.changed)
                    .is_none_or(|age| age >= LEASE_MS) =>
            {
                State::Cancelled
            }
            state => state,
        }
    }
}

pub(super) fn valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && Uuid::try_parse(id).is_ok_and(|uuid| {
            uuid.get_version_num() == 4 && uuid.get_variant() == uuid::Variant::RFC4122
        })
}

fn location(profile: &Path, id: &str) -> Result<PathBuf> {
    ensure!(profile.is_absolute() && valid(id), "接管回执无效");
    check_dir(profile)?;
    let dir = profile.join("bridge");
    check_dir(&dir)?;
    Ok(dir.join(format!("receipt-{id}.json")))
}

fn lock(dir: &Path) -> Result<File> {
    let guard = lock_file(&dir.join("receipts.lock"))?;
    guard.lock()?;
    Ok(guard)
}

fn load(path: &Path) -> Result<Record> {
    Ok(serde_json::from_slice(&read_limited(path, 256)?)?)
}

fn discard_draft(profile: &Path, id: &str) {
    let inbox = profile.join("inbox");
    if check_dir(&inbox).is_ok() {
        let _ = fs::remove_file(inbox.join(format!("capture-{id}.json")));
    }
}

pub(super) fn begin(profile: &Path, id: &str, source: &str) -> Result<()> {
    let dir = directory(profile, "bridge")?;
    cleanup(profile, &dir);
    let path = location(profile, id)?;
    let _guard = lock(&dir)?;
    store(
        &path,
        &Record {
            state: State::Pending,
            changed: now_ms()?,
            source: Some(fingerprint(id, source)?),
        },
        true,
    )
}

/// This read-only check is for hiding stale desktop drafts. Only claim_for()
/// may authorize an actual transfer.
pub fn pending(profile: &Path, receipt: &str) -> bool {
    location(profile, receipt)
        .and_then(|path| Ok(load(&path)?.current(now_ms()?) == State::Pending))
        .unwrap_or(false)
}

// Unlike a poll, a progress read never resolves an expired claim or waits
// for a writer. Accepted receipts are immutable and atomically published.
pub(super) fn accepted_at(profile: &Path, id: &str, now: u64) -> Option<u64> {
    let record = load(&location(profile, id).ok()?).ok()?;
    (record.state == State::Accepted
        && record.source.is_none()
        && now.checked_sub(record.changed)? < HISTORY_MS)
        .then_some(record.changed)
}

enum Action<'a> {
    Poll,
    Cancel,
    Inspect(&'a str),
    Claim(&'a str),
    Finish(bool),
}

fn transition(profile: &Path, id: &str, action: Action<'_>) -> Result<State> {
    ensure!(profile.is_absolute() && valid(id), "接管回执无效");
    let can_be_absent = matches!(action, Action::Poll | Action::Cancel | Action::Inspect(_));
    if can_be_absent && !profile.join("bridge").try_exists()? {
        return Ok(State::Cancelled);
    }
    let path = location(profile, id)?;
    let _guard = lock(&profile.join("bridge"))?;
    if can_be_absent && !path.try_exists()? {
        return Ok(State::Cancelled);
    }
    let record = load(&path)?;
    let now = now_ms()?;
    let state = record.current(now);
    let next = match (action, state) {
        (Action::Poll, _) => state,
        // The desktop is already committing to the journal. Only it can
        // resolve that commit until the bounded claim lease expires.
        (Action::Cancel, State::Pending) => State::Cancelled,
        (Action::Cancel, _) => state,
        (Action::Inspect(source) | Action::Claim(source), State::Pending)
            if !record.matches(id, source) =>
        {
            State::Cancelled
        }
        (Action::Inspect(_), _) => state,
        (Action::Claim(_), State::Pending) => State::Claimed,
        (Action::Finish(true), State::Claimed | State::Accepted) => State::Accepted,
        (Action::Finish(false), State::Pending | State::Claimed | State::Cancelled) => {
            State::Cancelled
        }
        _ => anyhow::bail!("该接管请求已处理或过期"),
    };
    if next != record.state {
        store(
            &path,
            &Record {
                state: next,
                changed: now,
                source: None,
            },
            false,
        )?;
        if matches!(next, State::Accepted | State::Cancelled) {
            discard_draft(profile, id);
        }
    }
    Ok(next)
}

pub(super) fn ready(profile: &Path, id: &str, source: &str) -> Result<bool> {
    Ok(transition(profile, id, Action::Inspect(source))? == State::Pending)
}

/// Acquire the right to submit a matching draft once, before admission.
/// A simultaneous browser cancellation either wins outright or waits for finish.
pub fn claim_for(profile: &Path, receipt: &str, source: &str) -> Result<()> {
    ensure!(
        transition(profile, receipt, Action::Claim(source))? == State::Claimed,
        "接管地址已变更，浏览器将继续下载"
    );
    Ok(())
}

/// A positive response is permitted only after claim and durable admission.
/// Repeating the same completion is safe. Terminal states cannot be reversed.
pub fn finish(profile: &Path, receipt: &str, accepted: bool) -> Result<()> {
    transition(profile, receipt, Action::Finish(accepted)).map(|_| ())
}

pub(super) fn status(profile: &Path, id: &str, cancel: bool) -> Result<&'static str> {
    let action = if cancel { Action::Cancel } else { Action::Poll };
    Ok(match transition(profile, id, action)? {
        State::Pending | State::Claimed => "pending",
        State::Accepted => "accepted",
        State::Cancelled => "cancelled",
    })
}

/// Reclaim only our own canonical receipt names. Expired requests without a
/// poll are cancelled here too, including their unconsumed inbox messages.
pub(super) fn cleanup(profile: &Path, dir: &Path) {
    let (Ok(entries), Ok(now)) = (fs::read_dir(dir), now_ms()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("receipt-"))
            .and_then(|s| s.strip_suffix(".json"))
            .filter(|id| valid(id))
        else {
            continue;
        };
        let path = entry.path();
        let Ok(record) = load(&path) else {
            continue;
        };
        if record.current(now) != record.state {
            let _ = transition(profile, id, Action::Poll);
        } else if matches!(record.state, State::Accepted | State::Cancelled)
            && now.saturating_sub(record.changed) >= HISTORY_MS
        {
            // Terminal states are immutable. Serialize removal with readers
            // so a simultaneous poll sees a terminal or an absent receipt.
            if let Ok(_guard) = lock(dir) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_leases_expire_and_old_terminal_records_are_pruned() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path();
        let inbox = directory(profile, "inbox")?;
        let dir = directory(profile, "bridge")?;
        let keep = dir.join("receipt-not-an-id.json");
        fs::write(&keep, b"unrelated")?;
        for state in [State::Pending, State::Claimed] {
            let id = Uuid::new_v4().simple().to_string();
            let path = location(profile, &id)?;
            let draft = inbox.join(format!("capture-{id}.json"));
            fs::write(&draft, b"expired")?;
            store(
                &path,
                &Record {
                    state,
                    changed: now_ms()? - LEASE_MS,
                    source: None,
                },
                true,
            )?;
            assert!(!pending(profile, &id));
            assert!(claim_for(profile, &id, "https://example.org/file").is_err());
            assert!(finish(profile, &id, true).is_err());
            cleanup(profile, &dir);
            assert_eq!(status(profile, &id, false)?, "cancelled");
            assert!(!draft.exists());
            store(
                &path,
                &Record {
                    state: State::Cancelled,
                    changed: now_ms()? - HISTORY_MS,
                    source: None,
                },
                false,
            )?;
            cleanup(profile, &dir);
            assert!(!path.exists());
            assert_eq!(status(profile, &id, false)?, "cancelled");
        }
        assert_eq!(fs::read(keep)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn exactly_one_of_concurrent_claim_and_cancel_wins() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path();
        let id = Uuid::new_v4().simple().to_string();
        let source = "https://example.org/file";
        begin(profile, &id, source)?;
        let (claimed, observed) = std::thread::scope(|scope| {
            let claim_thread = scope.spawn(|| claim_for(profile, &id, source));
            let cancelled = status(profile, &id, true);
            (claim_thread.join().expect("claim thread"), cancelled)
        });
        if claimed.is_ok() {
            assert_eq!(observed?, "pending");
            finish(profile, &id, true)?;
            assert_eq!(status(profile, &id, true)?, "accepted");
        } else {
            assert_eq!(observed?, "cancelled");
            assert!(finish(profile, &id, true).is_err());
        }
        Ok(())
    }
}
