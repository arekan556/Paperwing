//! Connection admission is local to one queue. All ordinary HTTP jobs in
//! that queue share a controller per origin, without retaining signed URLs.
use super::{MAX_LANES, network};
use anyhow::{Result, bail};
use reqwest::Url;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex as Queue, Notify, watch},
    time::{Instant, sleep},
};

const SAMPLE: Duration = Duration::from_millis(500);
const RECOVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(in crate::engine::http) struct Origins(Mutex<HashMap<url::Origin, Arc<Site>>>);

impl Origins {
    pub(super) fn site(&self, url: &Url) -> Arc<Site> {
        let mut sites = self.0.lock().expect("HTTP origins");
        // Keep cooldowns even if the job that received a 429 was removed.
        // Other unused entries can be discarded on the next lookup.
        let now = Instant::now();
        sites.retain(|_, site| {
            if Arc::strong_count(site) > 1 {
                return true;
            }
            let state = site.state.lock().expect("HTTP site");
            state.retry_growth > now || state.embargo(now).is_some()
        });
        sites.entry(url.origin()).or_default().clone()
    }
}

pub(super) struct Site {
    state: Mutex<Admission>,
    turn: Queue<()>,
    changed: Notify,
    // Admission has one FIFO head. Status changes must reach every job,
    // including those still queued behind that head.
    pub(super) updates: watch::Sender<()>,
}

impl Default for Site {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            turn: Queue::default(),
            changed: Notify::new(),
            updates: watch::Sender::new(()),
        }
    }
}

struct Admission {
    active: u32,
    limit: u32,
    // Store the interval, not an unchecked deadline supplied by a server.
    busy: Option<(Instant, u16, Duration)>,
    sampled: Instant,
    bytes: u64,
    previous: Option<f64>,
    trial: Option<f64>,
    retry_growth: Instant,
}

impl Default for Admission {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            active: 0,
            limit: 2,
            busy: None,
            sampled: now,
            bytes: 0,
            previous: None,
            trial: None,
            retry_growth: now,
        }
    }
}

impl Admission {
    fn embargo(&self, now: Instant) -> Option<(u16, Duration)> {
        let (since, status, duration) = self.busy?;
        let remaining = duration.saturating_sub(now.duration_since(since));
        (!remaining.is_zero()).then_some((status, remaining))
    }

    fn restart_sample(&mut self, now: Instant) {
        self.sampled = now;
        self.bytes = 0;
        self.previous = None;
    }

    fn congested(&mut self, now: Instant, status: u16, delay: Duration) {
        let previous = self.embargo(now);
        if previous.is_none() {
            // If the additional request was refused, restore the last
            // successful width. Outside a trial, back off more aggressively.
            if self.trial.is_some() {
                self.limit -= 1;
                self.retry_growth = now + Duration::from_secs(30);
            } else {
                self.limit = self.limit.div_ceil(2);
                self.retry_growth = now + RECOVERY;
            }
        }
        if previous.is_none_or(|(_, remaining)| delay > remaining) {
            self.busy = Some((now, status, delay));
        }
        self.trial = None;
        self.restart_sample(now);
    }

    // Measure aggregate useful bytes on the wire independently of the UI
    // counters. Probe one additional connection after two comparable windows.
    // Keep it only when the throughput gain justifies the extra connection.
    fn sample(&mut self, now: Instant, bytes: u64, ceiling: u32) -> bool {
        if self.active != self.limit || self.embargo(now).is_some() || now < self.retry_growth {
            self.restart_sample(now);
            return false;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        let elapsed = now.duration_since(self.sampled);
        if elapsed < SAMPLE {
            return false;
        }
        let rate = self.bytes as f64 / elapsed.as_secs_f64();
        self.bytes = 0;
        self.sampled = now;
        let Some(previous) = self.previous.replace(rate) else {
            return false;
        };
        let average = (previous + rate) / 2.;
        if let Some(baseline) = self.trial.take() {
            let gain = 0.4 / f64::from(self.limit - 1);
            if average < baseline * (1. + gain) {
                self.limit -= 1;
                self.retry_growth = now + RECOVERY;
                self.previous = None;
                return false;
            }
        }
        if self.limit < ceiling && rate > 0. && (previous - rate).abs() <= 0.20 * average {
            self.limit += 1;
            self.trial = Some(average);
            self.previous = None;
            return true;
        }
        false
    }
}

pub(super) struct Permit {
    site: Arc<Site>,
    ceiling: u32,
}

impl Site {
    pub(super) fn status(&self) -> (u32, bool) {
        let state = self.state.lock().expect("HTTP site");
        (state.limit, state.embargo(Instant::now()).is_some())
    }

    pub(super) async fn acquire(self: &Arc<Self>, ceiling: u32) -> Result<Permit> {
        // Only the FIFO head waits for a deadline or capacity change.
        let _turn = self.turn.lock().await;
        let ceiling = ceiling.clamp(1, MAX_LANES);
        loop {
            let wait = {
                let mut state = self.state.lock().expect("HTTP site");
                let now = Instant::now();
                let embargo = state.embargo(now);
                if embargo.is_none() && state.busy.take().is_some() {
                    self.updates.send_replace(());
                }
                if let Some((status, delay)) = embargo {
                    if delay > network::MAX_DELAY {
                        bail!(
                            "HTTP {status}，服务器要求等待 {} 秒后重试",
                            delay.as_secs_f64().ceil() as u64
                        );
                    }
                    Some(delay)
                } else if state.active < state.limit.min(ceiling) {
                    if state.active == 0 {
                        state.restart_sample(now);
                    }
                    state.active += 1;
                    return Ok(Permit {
                        site: self.clone(),
                        ceiling,
                    });
                } else {
                    None
                }
            };
            match wait {
                Some(delay) => tokio::select! {
                    _ = sleep(delay) => (),
                    _ = self.changed.notified() => (),
                },
                None => self.changed.notified().await,
            }
        }
    }

    pub(super) fn observe_error(&self, error: &anyhow::Error, local_delay: Duration) {
        if let Some((status, server_delay)) = network::congestion(error) {
            let delay = server_delay.max(local_delay);
            self.state
                .lock()
                .expect("HTTP site")
                .congested(Instant::now(), status, delay);
            self.changed.notify_one();
            self.updates.send_replace(());
        }
    }
}

impl Permit {
    pub(super) fn sample(&self, bytes: u64) {
        let mut state = self.site.state.lock().expect("HTTP site");
        let previous = state.limit;
        if state.sample(Instant::now(), bytes, self.ceiling) {
            self.site.changed.notify_one();
        }
        if previous != state.limit {
            self.site.updates.send_replace(());
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.site.state.lock().expect("HTTP site").active -= 1;
        self.site.changed.notify_one();
    }
}
