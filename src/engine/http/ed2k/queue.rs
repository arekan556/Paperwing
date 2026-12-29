//! Per-job eD2k scheduling. A rank is an observation, never a grant.
//! Untried sources, delayed requests and live sockets have separate limits.
use super::{Failures, Network, Source, Stage, interruption, network, peer, servers};
use crate::model::{Ed2kDiagnostics, KadState};
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    net::SocketAddrV4,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::Instant,
};

// Do not repeatedly ask the same uploader for a position. A directory
// refresh is a separate operation, even if it returns the same address.
pub(super) const REASK: Duration = Duration::from_secs(30 * 60);
const RANK_GRACE: Duration = Duration::from_secs(2);
const REFRESH: Duration = Duration::from_secs(60);
const DISCOVERY_HEAD_START: Duration = Duration::from_secs(2);
pub(super) const MAX_EXCHANGES: usize = 8;
const EXCHANGES_PER_ROUND: usize = 4;

#[derive(Clone, Copy)]
struct Position {
    rank: u32,
    since: Instant,
}

#[derive(Default, Clone, Copy)]
enum Status {
    #[default]
    Initial,
    Revoked(Instant),
    Ranked(Position),
}

// One object per in-flight operation. A late wake-up from a released peer
// cannot change a new connection's rank or overwrite a later grant.
#[derive(Clone)]
pub(super) struct Monitor {
    status: Arc<Mutex<Status>>,
    changed: Arc<Notify>,
    pub(super) maintain: bool,
}

impl Monitor {
    pub(super) fn update(&self, rank: Option<u32>) {
        if let Ok(mut current) = self.status.lock() {
            *current = match rank {
                Some(rank) => Status::Ranked(Position {
                    rank,
                    since: match *current {
                        Status::Ranked(p) => p.since,
                        _ => Instant::now(),
                    },
                }),
                None => Status::Initial,
            };
            self.changed.notify_one();
        }
    }

    pub(super) fn revoked(&self) {
        if let Ok(mut current) = self.status.lock() {
            *current = Status::Revoked(Instant::now());
            self.changed.notify_one();
        }
    }

    fn status(&self) -> Status {
        self.status.lock().map_or(Status::Initial, |v| *v)
    }

    fn position(&self) -> Option<Position> {
        match self.status() {
            Status::Ranked(position) => Some(position),
            _ => None,
        }
    }
}

struct Active {
    monitor: Monitor,
    release: Option<oneshot::Sender<Option<u32>>>,
    part: Option<usize>,
}

#[derive(Debug, thiserror::Error)]
#[error("电驴来源已收回上传位置")]
struct Revoked;

pub(super) struct Permit(oneshot::Receiver<Option<u32>>);

impl Permit {
    pub(super) async fn run<T>(self, operation: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            Ok(rank) = self.0 => match rank {
                Some(rank) => Err(peer::Queued { rank }.into()),
                None => Err(Revoked.into()),
            },
            result = operation => result,
        }
    }
}

struct Deferred {
    source: Source,
    until: Instant,
    rank: Option<u32>,
    slow_reask: bool,
}

impl Deferred {
    fn ready_at(&self, searching: bool) -> Instant {
        if searching && !self.slow_reask {
            self.until + DISCOVERY_HEAD_START
        } else {
            self.until
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    remaining: usize,
    pub(super) seen: HashSet<SocketAddrV4>,
    pub(super) changed: Arc<Notify>,
    pending: VecDeque<Source>,
    active: HashMap<SocketAddrV4, Active>,
    attempts: HashMap<SocketAddrV4, u32>,
    deferred: HashMap<SocketAddrV4, Deferred>,
    pub(super) failures: Failures,
    admitted: usize,
    can_exchange: HashSet<SocketAddrV4>,
    exchanges: usize,
    round_exchanges: usize,
    pub(super) missing_parts: bool,
}

impl Queue {
    pub(super) fn new(network: &Network) -> Self {
        // The old scheduler could attempt at most one list of peers per
        // round. Independent retries must fit inside that same job budget.
        Self {
            remaining: servers::MAX_SOURCES
                .saturating_mul(network.retries.saturating_add(1) as usize),
            ..Default::default()
        }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.remaining == 0
    }

    pub(super) fn new_round(&mut self) {
        self.admitted = 0;
        self.round_exchanges = 0;
        self.missing_parts = false;
    }

    // Server, Kad and exchange results share a single admission budget.
    // Only directly discovered peers can be queried. Never follow a chain
    // of referrals or reissue an exchange request on a later queue reask.
    pub(super) fn add(&mut self, source: Source, direct: bool) {
        if !self.exhausted()
            && self.admitted < servers::MAX_SOURCES
            && self.seen.insert(source.peer)
        {
            self.admitted += 1;
            if direct {
                self.can_exchange.insert(source.peer);
            }
            self.pending.push_back(source);
        }
    }

    pub(super) fn exchange(
        &mut self,
        source: Source,
        peer: &mut peer::Peer,
        replies: &mpsc::Sender<Vec<Source>>,
    ) {
        if !self.exhausted()
            && self.admitted < servers::MAX_SOURCES
            && self.exchanges < MAX_EXCHANGES
            && self.round_exchanges < EXCHANGES_PER_ROUND
            && self.can_exchange.remove(&source.peer)
            && peer.request_sources(source, replies)
        {
            self.exchanges += 1;
            self.round_exchanges += 1;
        }
    }

    pub(super) fn watch(
        &mut self,
        source: Source,
        peer: &mut peer::Peer,
        part: Option<usize>,
        network: &Network,
    ) -> Permit {
        let (release, rx) = oneshot::channel();
        let monitor = Monitor {
            status: Arc::default(),
            changed: self.changed.clone(),
            maintain: !self.exhausted()
                && self.attempts.get(&source.peer).copied().unwrap_or(0) < network.retries,
        };
        peer.observe(monitor.clone());
        self.active.insert(
            source.peer,
            Active {
                monitor,
                release: Some(release),
                part,
            },
        );
        Permit(rx)
    }

    pub(super) fn finish(&mut self, source: Source) {
        self.active.remove(&source.peer);
    }

    pub(super) fn failed(
        &mut self,
        source: Source,
        stage: Stage,
        error: anyhow::Error,
        network: &Network,
    ) {
        let now = Instant::now();
        let status = self
            .active
            .get(&source.peer)
            .map(|slot| slot.monitor.status());
        // A part's outer deadline can fire while waiting for a replacement
        // grant. Preserve a real rank, but never turn invalid data into one.
        let error = match status {
            Some(Status::Ranked(position)) if error.is::<tokio::time::error::Elapsed>() => {
                peer::Queued {
                    rank: position.rank,
                }
                .into()
            }
            Some(Status::Revoked(_)) if interruption(stage, &error).is_some() => Revoked.into(),
            _ => error,
        };
        self.finish(source);
        let pass = *self.attempts.entry(source.peer).or_default();
        let rank = error.downcast_ref::<peer::Queued>().map(|q| q.rank);
        let slow_reask = rank.is_some() || error.is::<peer::QueueFull>() || error.is::<Revoked>();
        let until = if self.exhausted() || pass >= network.retries {
            None
        } else if slow_reask {
            let since = match status {
                Some(Status::Ranked(p)) if rank.is_some() => p.since,
                Some(Status::Revoked(at)) => at,
                _ => now,
            };
            Some(since + REASK)
        } else {
            interruption(stage, &error)
                .map(network::interrupted)
                .and_then(|e| {
                    network::retry_delay(&e, pass, network.retries, network.retry_delay_ms)
                })
                .map(|delay| now + delay)
        };
        if let Some(until) = until {
            self.deferred.insert(
                source.peer,
                Deferred {
                    source,
                    until,
                    rank,
                    slow_reask,
                },
            );
        } else {
            self.failures
                .record(stage, source.peer, error, &mut self.seen);
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn deferred_at(&self, searching: bool) -> Option<Instant> {
        self.deferred.values().map(|d| d.ready_at(searching)).min()
    }

    pub(super) fn next(&mut self, searching: bool) -> Option<Source> {
        let source = self
            .pending
            .pop_front()
            .or_else(|| self.next_retry(searching))?;
        self.remaining -= 1;
        if self.exhausted() {
            self.pending.clear();
            self.deferred.clear();
        }
        Some(source)
    }

    fn next_retry(&mut self, searching: bool) -> Option<Source> {
        let now = Instant::now();
        let entry = self
            .deferred
            .values()
            .filter(|d| d.ready_at(searching) <= now)
            .min_by_key(|d| (d.until, d.rank))?;
        let source = entry.source;
        self.deferred.remove(&source.peer);
        *self.attempts.entry(source.peer).or_default() += 1;
        Some(source)
    }

    pub(super) fn all_ranked(&self) -> bool {
        self.active
            .values()
            .all(|slot| slot.monitor.position().is_some())
    }

    pub(super) fn sample(
        &self,
        connecting: usize,
        idle: usize,
        retry: Option<Instant>,
        kad: KadState,
    ) -> Ed2kDiagnostics {
        let mut sample = Ed2kDiagnostics {
            candidates: self.seen.len() as u32,
            connecting: connecting as u32,
            confirmed: (self.active.len() + idle) as u32,
            next_retry: retry.map(Instant::into_std),
            kad,
            ..Default::default()
        };
        for rank in self.deferred.values().filter_map(|state| state.rank) {
            sample.queued += 1;
            sample.confirmed += 1;
            sample.best_rank = Some(sample.best_rank.map_or(rank, |v| v.min(rank)));
        }
        sample.cooling = self.deferred.len() as u32 - sample.queued;
        for slot in self.active.values() {
            let status = slot.monitor.status();
            if let Status::Ranked(position) = status {
                sample.queued += 1;
                sample.best_rank = Some(
                    sample
                        .best_rank
                        .map_or(position.rank, |v| v.min(position.rank)),
                );
                if slot.monitor.maintain && !self.exhausted() {
                    let at = (position.since + REASK).into_std();
                    sample.next_retry = Some(sample.next_retry.map_or(at, |v| v.min(at)));
                }
            } else if slot.part.is_some() && matches!(status, Status::Initial) {
                sample.transferring += 1;
            }
        }
        sample
    }

    pub(super) fn refresh_delay(&self, pass: u32, network: &Network) -> Option<Duration> {
        if self.active.is_empty() && self.deferred.is_empty() && !self.missing_parts {
            return None;
        }
        let delay = network::retry_delay(
            &network::interrupted("等待新的电驴来源"),
            pass,
            network.retries,
            network.retry_delay_ms,
        )?;
        let ranked = !self.active.is_empty() || self.deferred.values().any(|d| d.slow_reask);
        Some(if ranked {
            delay.max(REFRESH.saturating_mul(1 << pass.min(4)))
        } else {
            delay
        })
    }

    // Give the worst rank a short chance to turn into a grant first. Release
    // exactly one socket, and only when another source can use its place.
    pub(super) fn yield_slot(
        &mut self,
        full: bool,
        replacement: impl Fn(usize) -> bool,
    ) -> Option<Instant> {
        if self.active.values().any(|slot| slot.release.is_none()) {
            return None;
        }
        let (slot, rank, since) = self
            .active
            .values_mut()
            .filter(|slot| full || slot.part.is_some_and(&replacement))
            .filter_map(|slot| match slot.monitor.status() {
                Status::Initial => None,
                Status::Revoked(since) => Some((slot, None, since)),
                Status::Ranked(p) => Some((slot, Some(p.rank), p.since)),
            })
            .max_by_key(|(_, rank, _)| rank.unwrap_or(u32::MAX))?;
        let due = since + RANK_GRACE;
        if due > Instant::now() {
            return Some(due);
        }
        if let Some(release) = slot.release.take() {
            let _ = release.send(rank);
        }
        None
    }
}
