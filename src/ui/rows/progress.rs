//! One bounded interpolation between two confirmed byte counts. No projection
//! from the network rate: a stalled transfer always stops at the last sample.
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(190);

pub(super) struct Progress {
    from: f32,
    target: f32,
    total: u64,
    since: Instant,
}

impl Progress {
    pub(super) fn new(fraction: f32, total: u64, now: Instant) -> Self {
        Self {
            from: fraction,
            target: fraction,
            total,
            since: now,
        }
    }

    pub(super) fn advance(&mut self, target: f32, total: u64, width: f32, now: Instant) -> f32 {
        if total != self.total || target < self.target {
            // A different resource or a restart can invalidate older bytes.
            *self = Self::new(target, total, now);
        } else if target > self.target {
            let current = self.sample(now);
            *self = Self::new(target, total, now);
            // Large files can advance by fractions of a pixel per update.
            if (target - current) * width >= 0.5 {
                self.from = current;
            }
        }
        self.sample(now)
    }

    fn sample(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed >= INTERVAL || self.from == self.target {
            return self.target;
        }
        // Near-linear at cruising speed, with a soft landing on stalls.
        let t = elapsed.as_secs_f32() / INTERVAL.as_secs_f32();
        let eased = t + 0.25 * t * (1. - t);
        (self.from + (self.target - self.from) * eased).min(self.target)
    }
}

pub(in crate::ui) fn percentage(fraction: f32, done: u64, total: u64) -> String {
    // Rounding the last few KiB of a large transfer must not imply completion.
    let value = if done < total {
        (fraction * 100.).min(99.9)
    } else {
        100.
    };
    format!("{value:.1}%")
}

#[cfg(test)]
mod tests {
    use super::{Duration, INTERVAL, Instant, Progress, percentage};

    #[test]
    fn one_sample_settles_without_restarting_on_redraw() {
        let start = Instant::now();
        let mut bar = Progress::new(0.25, 100, start);
        assert_eq!(bar.advance(0.5, 100, 640., start), 0.25);
        let middle = bar.advance(0.5, 100, 640., start + INTERVAL / 2);
        assert!((0.25..0.5).contains(&middle));
        assert_eq!(bar.advance(0.5, 100, 640., start + INTERVAL), 0.5);
        assert_eq!(bar.advance(0.5, 100, 640., start + INTERVAL * 3), 0.5);
    }

    #[test]
    fn rapid_updates_retarget_from_the_visible_position() {
        let start = Instant::now();
        let mut bar = Progress::new(0., 100, start);
        bar.advance(0.5, 100, 640., start);
        let next = start + Duration::from_millis(60);
        let before = bar.advance(0.5, 100, 640., next);
        assert_eq!(bar.advance(0.75, 100, 640., next), before);
        let mut last = before;
        for step in 1..=20 {
            let fraction = bar.advance(0.75, 100, 640., next + Duration::from_millis(step * 10));
            assert!((last..=0.75).contains(&fraction));
            last = fraction;
        }
        assert_eq!(last, 0.75);
    }

    #[test]
    fn changed_resource_reset_and_subpixel_changes_do_not_need_frames() {
        let now = Instant::now();
        let mut bar = Progress::new(0.5, 100, now);
        assert_eq!(bar.advance(0.75, 200, 640., now), 0.75);
        assert_eq!(bar.advance(0., 200, 640., now), 0.);
        assert_eq!(bar.advance(0.0001, 200, 640., now), 0.0001);
    }

    #[test]
    fn final_fraction_does_not_round_an_incomplete_file_to_one_hundred() {
        assert_eq!(percentage(0.99998, 99_998, 100_000), "99.9%");
        assert_eq!(percentage(1., u64::MAX - 1, u64::MAX), "99.9%");
        assert_eq!(percentage(1., 200, 200), "100.0%");
    }
}
