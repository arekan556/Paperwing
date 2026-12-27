//! Smooth discrete wheel steps only. Precise deltas keep GPUI's native path.
use super::motion::Tween;
use super::*;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Wheel(Option<Glide>);

struct Glide {
    curve: Tween,
    shown: f32,
    target: f32,
    compact: bool,
}

impl Wheel {
    fn step(&mut self, y: f32, max: f32, delta: f32, compact: bool, now: Instant) {
        // Accumulate consecutive detents. On reversal or a scrollbar drag,
        // start at the displayed offset rather than a stale destination.
        let prior = self
            .0
            .take()
            .filter(|g| g.compact == compact && g.shown == y && (g.target - y) * delta > 0.);
        let (base, mut curve) = if let Some(g) = prior {
            (g.target, g.curve)
        } else {
            let mut curve = Tween::default();
            curve.jump(y);
            (y, curve)
        };
        let target = (base + delta).clamp(-max, 0.);
        curve.move_to(target, 136., now);
        self.0 = (target != y).then_some(Glide {
            curve,
            shown: y,
            target,
            compact,
        });
    }

    fn advance(&mut self, y: f32, max: f32, compact: bool, now: Instant) -> Option<f32> {
        let mut glide = self.0.take()?;
        if glide.compact != compact || glide.shown != y {
            return None;
        }
        let next = glide.curve.sample(now).clamp(-max, 0.);
        if next != glide.target.clamp(-max, 0.) {
            glide.shown = next;
            self.0 = Some(glide);
        }
        Some(next)
    }
}

fn wheel_step(delta: ScrollDelta, line: Pixels, page: Pixels) -> Option<f32> {
    let ScrollDelta::Lines(lines) = delta else {
        return None;
    };
    if lines.x != 0. || lines.y == 0. || lines.y.fract() != 0. {
        return None;
    }
    // Windows already multiplies wheel delta by the user-selected line
    // count. WHEEL_PAGESCROLL (UINT_MAX) represents one viewport per step.
    if cfg!(windows) && lines.y.abs() >= u32::MAX as f32 {
        Some(f32::from(page) * (lines.y / u32::MAX as f32))
    } else {
        Some(f32::from(line) * lines.y)
    }
}

impl Desktop {
    // Insert after uniform_list, before the scrollbar. GPUI bubbles events
    // in reverse paint order. This normal hitbox never occludes row clicks.
    pub(super) fn wheel_input(cx: &Context<Self>) -> Div {
        div().absolute().inset_0().on_scroll_wheel(cx.listener(
            |this, event: &ScrollWheelEvent, window, cx| {
                let state = this.scroll.0.borrow();
                let handle = &state.base_handle;
                let max = f32::from(handle.max_offset().height);
                let delta = wheel_step(
                    event.delta,
                    window.line_height(),
                    handle.bounds().size.height,
                );
                if let Some(delta) = delta
                    && max > 0.
                    && this.motion_enabled(window)
                    && !this.modal()
                    && !this.sorting
                    && !event.modifiers.modified()
                    && state.deferred_scroll_to_item.is_none()
                {
                    this.wheel.step(
                        handle.offset().y.into(),
                        max,
                        delta,
                        this.compact,
                        Instant::now(),
                    );
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    this.wheel.0 = None;
                }
            },
        ))
    }

    pub(super) fn advance_wheel(&mut self, window: &Window, empty: bool) {
        if self.wheel.0.is_none() {
            return;
        }
        let state = self.scroll.0.borrow();
        if empty
            || self.modal()
            || self.sorting
            || !self.motion_enabled(window)
            || state.deferred_scroll_to_item.is_some()
        {
            self.wheel.0 = None;
            return;
        }
        let handle = &state.base_handle;
        let offset = handle.offset();
        if let Some(next) = self.wheel.advance(
            offset.y.into(),
            handle.max_offset().height.into(),
            self.compact,
            Instant::now(),
        ) {
            handle.set_offset(point(offset.x, px(next)));
            if self.wheel.0.is_some() {
                self.clock.request(window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, ScrollDelta, Wheel, point, px, wheel_step};

    #[test]
    fn precise_input_does_not_get_a_second_inertia_curve() {
        let step = |d| wheel_step(d, px(20.), px(300.));
        assert_eq!(step(ScrollDelta::Pixels(point(px(0.), px(5.)))), None);
        assert_eq!(step(ScrollDelta::Lines(point(0., -0.25))), None);
        assert_eq!(step(ScrollDelta::Lines(point(0., -3.))), Some(-60.));
        #[cfg(windows)]
        assert_eq!(
            step(ScrollDelta::Lines(point(0., -(u32::MAX as f32)))),
            Some(-300.)
        );
    }

    #[test]
    fn repeated_steps_accumulate_reverse_and_stop_at_bounds() {
        let mut wheel = Wheel::default();
        let start = Instant::now();
        let end = start + Duration::from_millis(150);
        wheel.step(0., 150., -60., false, start);
        wheel.step(0., 150., -60., false, start);
        assert_eq!(wheel.advance(0., 150., false, end), Some(-120.));
        assert!(wheel.0.is_none());
        wheel.step(-120., 150., -60., false, start);
        wheel.step(-120., 150., 60., false, start);
        assert_eq!(wheel.advance(-120., 150., false, end), Some(-60.));
        wheel.step(-60., 150., -180., false, start);
        assert_eq!(wheel.advance(-60., 105., false, end), Some(-105.));
        assert!(wheel.0.is_none());
    }

    #[test]
    fn repeated_input_between_refreshes_still_advances_at_165hz() {
        let mut wheel = Wheel::default();
        let start = Instant::now();
        let mut y = 0.;
        wheel.step(y, 1000., -60., false, start);
        for i in 1..=10 {
            let now = start + Duration::from_secs_f32(i as f32 / 165.);
            wheel.step(y, 1000., -60., false, now);
            let shown = wheel.advance(y, 1000., false, now).unwrap();
            assert!(shown < y);
            y = shown;
        }
        let end = start + Duration::from_millis(210);
        assert_eq!(wheel.advance(y, 1000., false, end), Some(-660.));
        assert!(wheel.0.is_none());
    }

    #[test]
    fn scrollbar_and_density_changes_cancel_the_pending_step() {
        let mut wheel = Wheel::default();
        let now = Instant::now();
        wheel.step(0., 200., -60., false, now);
        assert!(wheel.advance(-40., 200., false, now).is_none());
        wheel.step(-40., 200., -60., false, now);
        assert!(wheel.advance(-40., 200., true, now).is_none());
        assert!(wheel.0.is_none());
    }
}
