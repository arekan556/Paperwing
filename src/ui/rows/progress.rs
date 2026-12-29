//! One bounded interpolation between two confirmed byte counts. No projection
//! from the network rate: a stalled transfer always stops at the last sample.
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(190);

pub(super) struct Progress {
    from: f32,
    target: f32,
    total: u64,
    since: Instant,
    speed: f32,
}

impl Progress {
    pub(super) fn new(fraction: f32, total: u64, now: Instant) -> Self {
        Self {
            from: fraction,
            target: fraction,
            total,
            since: now,
            speed: 0.,
        }
    }

    pub(super) fn advance(&mut self, target: f32, total: u64, width: f32, now: Instant) -> f32 {
        if total != self.total || target < self.target {
            // A different resource or a restart can invalidate older bytes.
            *self = Self::new(target, total, now);
        } else if target > self.target {
            let (current, speed) = self.sample(now);
            *self = Self::new(target, total, now);
            // Large files can advance by fractions of a pixel per update.
            if (target - current) * width >= 0.5 {
                self.from = current;
                self.speed = speed.min(3. * (target - current));
                return current;
            }
        }
        self.sample(now).0
    }

    // Speed is measured in fractions of a file per interpolation interval.
    fn sample(&self, now: Instant) -> (f32, f32) {
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed >= INTERVAL || self.from == self.target {
            return (self.target, 0.);
        }
        // Accelerate from the last painted speed, cruise between reports,
        // then brake to rest. The area under the velocity curve is exactly
        // the confirmed byte delta, even when the next report never comes.
        const RAMP: f32 = 0.2;
        let t = elapsed.as_secs_f32() / INTERVAL.as_secs_f32();
        let cruise = (self.target - self.from - self.speed * RAMP * 0.5) / (1. - RAMP);
        let (position, speed) = if t < RAMP {
            let speed = self.speed + (cruise - self.speed) * (t / RAMP);
            (self.from + (self.speed + speed) * t * 0.5, speed)
        } else if t < 1. - RAMP {
            (
                self.from + self.speed * RAMP * 0.5 + cruise * (t - RAMP * 0.5),
                cruise,
            )
        } else {
            let speed = cruise * ((1. - t) / RAMP);
            (self.target - speed * (1. - t) * 0.5, speed)
        };
        (position.min(self.target), speed)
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
    fn a_new_byte_report_does_not_suddenly_accelerate_the_bar() {
        let start = Instant::now();
        let mut bar = Progress::new(0., 100, start);
        bar.advance(0.25, 100, 640., start);
        let next = start + Duration::from_millis(80);
        let delta = Duration::from_millis(1);
        let before = bar.advance(0.25, 100, 640., next - delta);
        let position = bar.advance(0.5, 100, 640., next);
        let after = bar.advance(0.5, 100, 640., next + delta);
        let incoming = position - before;
        let outgoing = after - position;
        assert!(incoming > 0.);
        assert!((outgoing - incoming).abs() < incoming * 0.05);
    }

    #[test]
    fn a_stall_brakes_before_the_last_confirmed_byte() {
        let start = Instant::now();
        let mut bar = Progress::new(0., 100, start);
        let mut at = |ms| bar.advance(0.5, 100, 640., start + Duration::from_millis(ms));
        assert_eq!(at(0), 0.);
        let before = at(76);
        let cruise = at(92) - before;
        let slowing = at(174);
        assert!(cruise > 0.);
        assert!(slowing < 0.5);
        assert!(0.5 - slowing < cruise * 0.4);
        assert_eq!(at(190), 0.5);
        assert_eq!(at(1000), 0.5);
    }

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
