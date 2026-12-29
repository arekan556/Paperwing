//! Human-readable transfer rates. Engine counters and progress keep their original cadence.
use crate::model::{PeerPhase, Status, Task};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Reading {
    pub download: u64,
    pub upload: u64,
    pub seconds: Option<u64>,
}

struct Meter {
    start: Instant,
    last: Instant,
    total: u64,
    done: u64,
    seeding: bool,
    received: f64,
    sent: f64,
    eta_rate: u64,
    shown: Reading,
    history: VecDeque<u64>,
}

impl Meter {
    fn new(task: &Task, now: Instant) -> Self {
        Self {
            start: now,
            last: now,
            total: task.total,
            done: task.done,
            seeding: task.status == Status::Seeding,
            received: 0.,
            sent: 0.,
            eta_rate: 0,
            shown: Reading::default(),
            history: VecDeque::new(),
        }
    }

    fn observe(&mut self, task: &Task, now: Instant, publish: bool) {
        if task.done < self.done
            || task.total != self.total
            || self.seeding != (task.status == Status::Seeding)
        {
            *self = Self::new(task, now);
        }
        self.done = task.done;
        if task.done >= task.total {
            self.shown.seconds = None;
        }
        // A snapshot can also be triggered by another task. Weight by elapsed
        // time, not event count. eD2k's verified bytes can lag actual traffic.
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        if !self.seeding {
            self.received += task.speed as f64 * dt;
        }
        self.sent += task.upload as f64 * dt;

        let span = now.saturating_duration_since(self.start).as_secs_f64();
        if !publish || span == 0. {
            return;
        }
        let down = self.received / span;
        let up = self.sent / span;
        self.start = now;
        self.received = 0.;
        self.sent = 0.;
        // A completely quiet interval ends the estimate. Otherwise the ETA
        // absorbs short bursts more slowly than the current speed display.
        let smooth = |previous: u64, sample: f64, seconds: f64| {
            if previous == 0 || sample == 0. {
                sample.round() as u64
            } else {
                (sample + (previous as f64 - sample) * (-span / seconds).exp()).round() as u64
            }
        };
        self.shown.download = smooth(self.shown.download, down, 1.5);
        self.shown.upload = smooth(self.shown.upload, up, 1.5);
        self.eta_rate = smooth(self.eta_rate, down, 5.);
        self.shown.seconds = task.remaining_seconds(self.eta_rate);
        if !self.seeding {
            push(&mut self.history, self.shown.download, 60);
        }
    }
}

fn push(series: &mut VecDeque<u64>, sample: u64, limit: usize) {
    if series.len() >= limit {
        series.pop_front();
    }
    series.push_back(sample);
}

#[derive(Default)]
pub(super) struct Rates {
    meters: HashMap<String, Meter>,
    published: Option<Instant>,
    pub throughput: VecDeque<u64>,
}

impl Rates {
    pub fn due(&self, now: Instant) -> bool {
        self.published
            .is_some_and(|last| now.saturating_duration_since(last) >= PERIOD)
    }

    pub fn observe<'a>(&mut self, tasks: impl IntoIterator<Item = &'a Task>, now: Instant) {
        let publish = self.due(now);
        let mut next = HashMap::with_capacity(self.meters.len());
        for task in tasks {
            if !matches!(task.status, Status::Active | Status::Seeding)
                || !matches!(
                    task.peers,
                    None | Some(PeerPhase::Sharing | PeerPhase::Ed2k { .. })
                )
            {
                continue;
            }
            let (id, mut meter) = self
                .meters
                .remove_entry(&task.gid)
                .unwrap_or_else(|| (task.gid.clone(), Meter::new(task, now)));
            meter.observe(task, now, publish);
            next.insert(id, meter);
        }
        self.meters = next;
        if self.meters.is_empty() {
            self.published = None;
        } else if publish || self.published.is_none() {
            self.published = Some(now);
        }
        if self.meters.values().all(|m| m.seeding) {
            self.throughput.clear();
        } else if publish {
            let (down, _) = self.total();
            push(&mut self.throughput, down, 36);
        }
    }

    pub fn reading(&self, gid: &str) -> Reading {
        self.meters.get(gid).map(|m| m.shown).unwrap_or_default()
    }

    pub fn history(&self, gid: &str) -> Option<&VecDeque<u64>> {
        self.meters
            .get(gid)
            .map(|m| &m.history)
            .filter(|v| !v.is_empty())
    }

    pub fn total(&self) -> (u64, u64) {
        self.meters.values().fold((0, 0), |(down, up), m| {
            (
                down.saturating_add(m.shown.download),
                up.saturating_add(m.shown.upload),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(id: &str, speed: u64) -> Task {
        Task {
            gid: id.into(),
            status: Status::Active,
            speed,
            total: 100_000,
            ..Task::default()
        }
    }

    #[test]
    fn repeated_snapshots_do_not_retime_the_chart_or_change_the_display() {
        let start = Instant::now();
        let mut rates = Rates::default();
        let mut t = transfer("http", 1000);
        rates.observe([&t], start);
        // 250 ms at 4,000 B/s and 750 ms at 1,000 B/s, independent of event count.
        t.speed = 4000;
        for _ in 0..30 {
            rates.observe([&t], start + Duration::from_millis(250));
        }
        t.speed = 1000;
        rates.observe([&t], start + Duration::from_secs(1));
        assert_eq!(rates.reading(&t.gid).download, 1750);
        let held = rates.reading(&t.gid);
        assert_eq!(held.seconds, Some(58));
        t.speed = 9000;
        for tick in 1..=4 {
            t.done += 3000;
            rates.observe([&t], start + Duration::from_millis(1000 + tick * 200));
            assert_eq!(rates.reading(&t.gid), held);
        }
        assert_eq!(rates.history(&t.gid).unwrap().len(), 1);
        assert_eq!(rates.throughput.len(), 1);
    }

    #[test]
    fn eta_reacts_more_slowly_than_speed_but_does_not_freeze() {
        let mut rates = Rates::default();
        let mut t = transfer("a", 1000);
        let start = Instant::now();
        rates.observe([&t], start);
        rates.observe([&t], start + Duration::from_secs(1));
        t.speed = 5000;
        rates.observe([&t], start + Duration::from_secs(2));
        let reading = rates.reading("a");
        assert!((1001..5000).contains(&reading.download));
        let seconds = reading.seconds.unwrap();
        assert!(seconds > 100_000u64.div_ceil(reading.download) && seconds < 100);
        for n in 3..=20 {
            rates.observe([&t], start + Duration::from_secs(n));
        }
        assert!(rates.reading("a").seconds.unwrap() <= 21);
        assert!(rates.reading("a").download > 4900);
    }

    #[test]
    fn statuses_reset_immediately_and_resume_never_reuses_the_old_rate() {
        let mut rates = Rates::default();
        let mut t = transfer("a", 7000);
        let start = Instant::now();
        rates.observe([&t], start);
        rates.observe([&t], start + Duration::from_secs(1));
        assert_eq!(rates.total().0, 7000);
        t.status = Status::Paused;
        rates.observe([&t], start + Duration::from_millis(1100));
        assert_eq!(rates.reading("a"), Reading::default());
        assert!(!rates.due(start + Duration::from_secs(9)));
        assert!(rates.throughput.is_empty());
        t.status = Status::Active;
        t.speed = 125;
        rates.observe([&t], start + Duration::from_millis(1200));
        rates.observe([&t], start + Duration::from_millis(2200));
        assert_eq!(rates.reading("a").download, 125);
        t.peers = Some(PeerPhase::Checking);
        rates.observe([&t], start + Duration::from_millis(2300));
        assert_eq!(rates.reading("a"), Reading::default());
    }

    #[test]
    fn idle_zero_unknown_size_and_verified_piece_progress_are_distinct() {
        let mut rates = Rates::default();
        let mut t = transfer("ed2k", 2000);
        t.peers = Some(PeerPhase::Sharing);
        let mut other = transfer("stream", 500);
        other.total = 0;
        other.upload = 125;
        let start = Instant::now();
        rates.observe([&t, &other], start);
        rates.observe([&t, &other], start + Duration::from_secs(1));
        // eD2k is receiving bytes but has not verified its first complete piece.
        assert_eq!(t.done, 0);
        assert_eq!(rates.reading("ed2k").seconds, Some(50));
        assert_eq!(rates.reading("stream").seconds, None);
        assert_eq!(rates.total(), (2500, 125));
        t.speed = 0;
        rates.observe([&t, &other], start + Duration::from_millis(1200));
        assert_eq!(rates.reading("ed2k").download, 2000);
        // No new snapshots are needed for a reported stall to reach the display.
        assert!(rates.due(start + Duration::from_secs(2)));
        rates.observe([&t, &other], start + Duration::from_secs(2));
        assert_eq!(rates.reading("ed2k"), Reading::default());
        assert_eq!(rates.total(), (500, 125));
        assert_eq!(rates.throughput.back(), Some(&500));
        rates.observe([], start + Duration::from_millis(2100));
        assert_eq!(rates.total(), (0, 0));
    }

    #[test]
    fn replacing_a_resource_or_rewinding_progress_drops_stale_estimates() {
        let mut rates = Rates::default();
        let mut t = transfer("http", 250);
        let start = Instant::now();
        t.done = 500;
        rates.observe([&t], start);
        rates.observe([&t], start + Duration::from_secs(1));
        t.done = 0;
        rates.observe([&t], start + Duration::from_millis(1200));
        assert_eq!(rates.reading("http").seconds, None);
        rates.observe([&t], start + Duration::from_millis(2200));
        assert_eq!(rates.reading("http").seconds, Some(400));
        t.total = 5000;
        rates.observe([&t], start + Duration::from_millis(2300));
        assert_eq!(rates.reading("http"), Reading::default());
    }
}
