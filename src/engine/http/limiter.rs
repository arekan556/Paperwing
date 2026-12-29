//! A shared HTTP budget and optional per-site budgets. A transfer waits its
//! turn at its own site first, so a throttled site cannot block the others.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex as Queue, Notify, watch},
    time::{Instant, sleep},
};

// Fixed-point units retain fractional bytes, even for very low rates.
const BYTE: u128 = 1_000_000_000;
const QUANTUM: Duration = Duration::from_millis(25);

pub struct Limiter {
    pub(super) origins: Arc<super::transfer::Origins>,
    pub(super) connections: watch::Sender<Option<super::limits::Connections>>,
    global: Arc<Bucket>,
    site: watch::Sender<Option<Arc<Bucket>>>,
}

pub(super) struct Bucket {
    budget: Mutex<Budget>,
    turn: Queue<()>,
    changed: Notify,
}

struct Budget {
    rate: u64,
    credit: u128,
    updated: Instant,
}

impl Budget {
    fn new(rate: u64) -> Self {
        Self {
            rate,
            credit: 0,
            updated: Instant::now(),
        }
    }

    fn slice(&self, remaining: u128) -> u128 {
        match self.rate {
            0 => remaining,
            rate => remaining.min(QUANTUM.as_nanos() * u128::from(rate)),
        }
    }

    fn wait_for(&mut self, requested: u128) -> Option<Duration> {
        if self.rate == 0 {
            return None;
        }
        let now = Instant::now();
        let rate = u128::from(self.rate);
        // Retain an extra quantum for scheduler jitter, but cap idle bursts.
        let elapsed = now.duration_since(self.updated).min(2 * QUANTUM);
        self.updated = now;
        self.credit = (self.credit + elapsed.as_nanos() * rate).min(2 * QUANTUM.as_nanos() * rate);
        (self.credit < requested)
            .then(|| Duration::from_nanos((requested - self.credit).div_ceil(rate) as u64))
    }

    fn debit(&mut self, amount: u128) {
        if self.rate != 0 {
            self.credit -= amount;
        }
    }
}

enum Charge {
    Paid(u128),
    SiteWait,
    GlobalWait(Duration),
}

impl Bucket {
    pub(super) fn new(rate: u64) -> Self {
        Self {
            budget: Mutex::new(Budget::new(rate)),
            turn: Queue::new(()),
            changed: Notify::new(),
        }
    }

    pub(super) fn set_limit(&self, rate: u64) {
        let mut budget = self.budget.lock().expect("HTTP limiter");
        if budget.rate != rate {
            *budget = Budget::new(rate);
            // Only the head of the FIFO sleeps. notify_one also stores a permit
            // if the change happens between checking the budget and sleeping.
            self.changed.notify_one();
        }
    }

    fn quantum(&self) -> usize {
        match self.budget.lock().expect("HTTP limiter").rate {
            0 => 64 * 1024,
            rate => (rate / 8).clamp(1, 64 * 1024) as usize,
        }
    }

    async fn wait(&self, delay: Duration) {
        tokio::select! {
            _ = sleep(delay) => {},
            _ = self.changed.notified() => {},
        }
    }

    // Both budgets accrue credit simultaneously. Lock in a fixed order and
    // charge exactly the same amount only when both can afford the slice.
    fn charge(&self, site: Option<&Self>, remaining: u128) -> Charge {
        let mut global = self.budget.lock().expect("HTTP limiter");
        let mut local = site.map(|s| s.budget.lock().expect("site limiter"));
        let mut amount = global.slice(remaining);
        if let Some(site) = &mut local {
            amount = site.slice(amount);
            if site.wait_for(amount).is_some() {
                return Charge::SiteWait;
            }
        }
        if let Some(delay) = global.wait_for(amount) {
            return Charge::GlobalWait(delay);
        }
        global.debit(amount);
        if let Some(site) = &mut local {
            site.debit(amount);
        }
        Charge::Paid(amount)
    }

    async fn take(&self, site: Option<&Self>, remaining: u128) -> u128 {
        // Retaining the site turn through global admission prevents a burst
        // of accumulated reservations if a slow global limit is removed.
        let _site_turn = match site {
            Some(site) => Some(site.turn.lock().await),
            None => None,
        };
        loop {
            if let Some(site) = site {
                let amount = self.budget.lock().expect("HTTP limiter").slice(remaining);
                let delay = {
                    let mut local = site.budget.lock().expect("site limiter");
                    let amount = local.slice(amount);
                    local.wait_for(amount)
                };
                if let Some(delay) = delay {
                    site.wait(delay).await;
                    continue;
                }
            }
            let _turn = self.turn.lock().await;
            loop {
                match self.charge(site, remaining) {
                    Charge::Paid(amount) => return amount,
                    // A live rule edit changed our rate while in line. Yield
                    // the global FIFO immediately before waiting at the site.
                    Charge::SiteWait => break,
                    Charge::GlobalWait(delay) => self.wait(delay).await,
                }
            }
        }
    }
}

impl Limiter {
    pub fn new(bytes_per_second: u64) -> Self {
        Self {
            global: Arc::new(Bucket::new(bytes_per_second)),
            site: watch::Sender::new(None),
            origins: Arc::default(),
            connections: watch::Sender::new(None),
        }
    }

    pub(super) fn for_job(&self, site: Option<Arc<Bucket>>) -> Arc<Self> {
        Arc::new(Self {
            global: self.global.clone(),
            site: watch::Sender::new(site),
            origins: self.origins.clone(),
            connections: watch::Sender::new(None),
        })
    }

    /// This channel belongs to one job, unlike the shared origin pool.
    pub(super) fn bind_connections(&self, site: u32, task: Option<u32>) {
        let next = Some(super::limits::Connections::new(site, task));
        self.connections.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    /// Reclassify a running job without restarting its network requests.
    pub(super) fn bind(&self, site: Option<Arc<Bucket>>) {
        self.site.send_if_modified(|current| {
            match (current.as_ref(), site.as_ref()) {
                (None, None) => return false,
                (Some(a), Some(b)) if Arc::ptr_eq(a, b) => return false,
                _ => (),
            }
            *current = site;
            true
        });
    }

    pub fn set_limit(&self, bytes_per_second: u64) {
        self.global.set_limit(bytes_per_second);
    }

    /// Bound a single progress write to roughly 125 ms at the lower limit.
    pub fn quantum(&self) -> usize {
        let global = self.global.quantum();
        self.site
            .borrow()
            .as_ref()
            .map_or(global, |site| global.min(site.quantum()))
    }

    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0
            || (self.site.borrow().is_none()
                && self.global.budget.lock().expect("HTTP limiter").rate == 0)
        {
            return;
        }
        let mut remaining = bytes as u128 * BYTE;
        let mut binding = self.site.subscribe();
        while remaining > 0 {
            let site = binding.borrow_and_update().clone();
            // Dropping a waiter releases both FIFO positions without debiting
            // an unfinished slice. This applies equally to pause and rule edits.
            tokio::select! {
                biased;
                _ = binding.changed() => {},
                paid = self.global.take(site.as_deref(), remaining) => remaining -= paid,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, timeout};

    #[test]
    fn progress_writes_follow_the_limit() {
        let limiter = Limiter::new(0);
        assert_eq!(limiter.quantum(), 65_536);
        limiter.set_limit(1);
        assert_eq!(limiter.quantum(), 1);
        limiter.set_limit(1_024);
        assert_eq!(limiter.quantum(), 128);
        limiter.set_limit(u64::MAX);
        assert_eq!(limiter.quantum(), 65_536);
    }

    #[tokio::test(start_paused = true)]
    async fn site_and_global_budget_are_charged_together_without_additive_delay() {
        for (global, local) in [(1_000, 1_000), (1_000, 2_500), (2_500, 1_000), (0, 1_000)] {
            let root = Limiter::new(global);
            let limiter = root.for_job(Some(Arc::new(Bucket::new(local))));
            assert_eq!(limiter.quantum(), 125);
            let start = Instant::now();
            limiter.acquire(1_000).await;
            assert!(
                (1_000..=1_010).contains(&start.elapsed().as_millis()),
                "{global}/{local}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn jobs_share_a_site_rate_without_slowing_other_sites() {
        let root = Limiter::new(4_000);
        let group = Arc::new(Bucket::new(1_000));
        let first = root.for_job(Some(group.clone()));
        let second = root.for_job(Some(group));
        let third = root.for_job(Some(Arc::new(Bucket::new(2_000))));
        let unrelated = root.for_job(None);
        let start = Instant::now();
        tokio::join!(
            first.acquire(500),
            second.acquire(500),
            async {
                third.acquire(400).await;
                assert!(start.elapsed() < Duration::from_millis(400));
            },
            async {
                unrelated.acquire(100).await;
                assert!(start.elapsed() < Duration::from_millis(100));
            }
        );
        assert!((1_000..=1_100).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_very_slow_site_does_not_reserve_global_capacity() {
        let root = Limiter::new(1_000);
        let capped = root.for_job(Some(Arc::new(Bucket::new(1))));
        let other = root.for_job(None);
        let start = Instant::now();
        tokio::join!(
            biased;
            capped.acquire(1),
            async {
                other.acquire(100).await;
                assert!(start.elapsed() < Duration::from_millis(110));
            }
        );
        assert!((1_000..=1_075).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn reclassification_wakes_waiters_and_does_not_lose_global_limit() {
        let root = Limiter::new(1_000);
        let job = root.for_job(Some(Arc::new(Bucket::new(1))));
        let start = Instant::now();
        tokio::join!(job.acquire(100), async {
            sleep(Duration::from_millis(10)).await;
            job.bind(None);
        });
        assert!((100..=110).contains(&start.elapsed().as_millis()));
        job.bind(Some(Arc::new(Bucket::new(100))));
        let start = Instant::now();
        job.acquire(10).await;
        assert!((100..=110).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn checking_unchanged_schedule_never_consumes_existing_credit() {
        let limiter = Limiter::new(1_000);
        advance(Duration::from_millis(25)).await;
        limiter.set_limit(1_000);
        let start = Instant::now();
        limiter.acquire(25).await;
        assert!(start.elapsed().is_zero());
    }

    #[tokio::test(start_paused = true)]
    async fn peers_share_one_rate_and_large_requests_yield() {
        let limiter = Limiter::new(1_000);
        let start = Instant::now();
        let short = async {
            limiter.acquire(25).await;
            assert!(start.elapsed() <= Duration::from_millis(55));
        };
        tokio::join!(biased; limiter.acquire(975), short);
        assert!((1_000..=1_010).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_requests_do_not_reserve_future_bandwidth() {
        let limiter = Limiter::new(1_000);
        assert!(
            timeout(Duration::from_millis(60), limiter.acquire(1_000_000))
                .await
                .is_err()
        );
        let start = Instant::now();
        limiter.acquire(25).await;
        assert!(start.elapsed() <= Duration::from_millis(26));
    }

    #[tokio::test(start_paused = true)]
    async fn switching_to_unlimited_wakes_all_waiters() {
        let limiter = Limiter::new(1);
        let change = async {
            sleep(Duration::from_millis(2)).await;
            limiter.set_limit(0);
        };
        let start = Instant::now();
        tokio::join!(limiter.acquire(128), limiter.acquire(128), change);
        assert!(start.elapsed() < QUANTUM);
        limiter.acquire(usize::MAX).await;
        limiter.set_limit(1_000);
        let start = Instant::now();
        limiter.acquire(100).await;
        assert!((100..=105).contains(&start.elapsed().as_millis()));
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_idle_credit_and_live_rate_increase() {
        let limiter = Limiter::new(1_000);
        advance(Duration::from_secs(60)).await;
        let start = Instant::now();
        limiter.acquire(100).await;
        assert!((50..=55).contains(&start.elapsed().as_millis()));

        limiter.set_limit(1);
        let start = Instant::now();
        tokio::join!(limiter.acquire(100), async {
            sleep(Duration::from_millis(5)).await;
            limiter.set_limit(1_000);
        });
        assert!((105..=110).contains(&start.elapsed().as_millis()));
    }
}
