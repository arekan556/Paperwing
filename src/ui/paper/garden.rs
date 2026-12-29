//! Flowers never own hitboxes. The unused tail of a list and the margins
//! of the empty state are eligible, independently of the number of rows.
use super::*;
use flower::Flower;

const OPEN: f32 = 0.92;
const REST: f32 = 5.2;
const FADE: f32 = 1.;
const CAP: usize = 10;

struct Bloom {
    flower: Flower,
    born: Instant,
    sway: f32,
}
#[derive(Default)]
pub(super) struct Garden {
    flowers: Vec<Bloom>,
    wind: [f32; 2],
    struck: [Option<Instant>; 5],
}

fn delta(a: XY, b: XY) -> XY {
    [a[0] - b[0], a[1] - b[1]]
}
fn distance(p: XY) -> f32 {
    p[0].hypot(p[1])
}
fn segment(a: XY, b: XY, p: XY) -> f32 {
    let v = delta(b, a);
    let w = delta(p, a);
    let dot = |a: XY, b: XY| a[0] * b[0] + a[1] * b[1];
    let u = (dot(w, v) / dot(v, v).max(0.001)).clamp(0., 1.);
    distance([w[0] - u * v[0], w[1] - u * v[1]])
}

fn bud(b: Rect, index: usize) -> XY {
    let (frame, p) = if index == 4 {
        ([176., 148.], [103., 55.])
    } else {
        (
            [270., 555.],
            [[131., 109.], [148., 184.], [178., 298.], [71., 342.]][index],
        )
    };
    let scale = (b.size.width / px(frame[0])).min(b.size.height / px(frame[1]));
    let c = xy(b.center());
    [
        c[0] + (p[0] - 0.5 * frame[0]) * scale,
        c[1] + (p[1] - 0.5 * frame[1]) * scale,
    ]
}

impl Garden {
    pub(super) fn reset(&mut self) {
        self.flowers.clear();
        self.wind = [0.; 2];
        self.struck = [None; 5];
    }

    fn plant(&mut self, center: Point<Pixels>, now: Instant) {
        let r = *uuid::Uuid::new_v4().as_bytes();
        let unit = |i: usize| f32::from(r[i]) / 255.;
        // A random step on the color wheel keeps neighbors visibly distinct.
        let hue = self.flowers.last().map_or(360. * unit(0), |last| {
            (last.flower.hue + 67. + 226. * unit(0)) % 360.
        });
        let flower = Flower {
            center,
            hue,
            kind: r[1] % 3,
            diameter: 61. + 30. * unit(2),
            orientation: unit(3) * std::f32::consts::TAU,
            tilt: 0.08 + 0.48 * unit(4),
        };
        self.flowers
            .retain(|old| distance(delta(xy(old.flower.center), xy(center))) > 26.);
        if self.flowers.len() >= CAP {
            self.flowers.remove(0);
        }
        self.flowers.push(Bloom {
            flower,
            born: now,
            sway: 0.,
        });
    }

    pub(super) fn advance(&mut self, dt: f32, now: Instant) -> bool {
        self.flowers
            .retain(|f| (now - f.born).as_secs_f32() < REST + FADE);
        let mut again = false;
        let mut relax = |v: &mut f32| {
            *v *= (-dt * 6.).exp();
            if v.abs() < 0.004 {
                *v = 0.;
            } else {
                again = true;
            }
        };
        for v in &mut self.wind {
            relax(v);
        }
        for b in &mut self.flowers {
            relax(&mut b.sway);
        }
        again
            || self.flowers.iter().any(|b| {
                let age = (now - b.born).as_secs_f32();
                !(OPEN..REST).contains(&age)
            })
    }
}

impl Scene {
    fn brushed(&mut self, i: usize, now: Instant) -> bool {
        if self.garden.struck[i].is_some_and(|old| (now - old).as_secs_f32() < 0.74) {
            return false;
        }
        self.garden.struck[i] = Some(now);
        true
    }
    pub(super) fn brush(&mut self, from: XY, p: XY, dt: f32, now: Instant, bird: bool) -> bool {
        let v = delta(p, from).map(|n| n / dt.clamp(0.004, 0.08));
        let start = if dt > 0.18 { p } else { from };
        let force = (distance(v) / 720.).clamp(0., 1.);
        if force < 0.015 {
            return false;
        }
        let sign = if v[0] < 0. { -1. } else { 1. };
        let mut redraw = false;
        self.breeze
            .borrow_mut()
            .gust(p, v, if bird { 112. } else { 79. });
        for i in 0..if self.empty { 5 } else { 4 } {
            let b = self.area(if i == 4 { Region::Sprig } else { Region::Vine });
            if b.size.height < px(40.) {
                continue;
            }
            let center = bud(b, i);
            let d = segment(start, p, center);
            if d < 68. {
                let slot = &mut self.garden.wind[usize::from(i == 4)];
                *slot = (*slot + sign * force * (1. - d / 68.) * 0.37).clamp(-1., 1.);
                redraw = true;
            }
            if d < if bird { 49. } else { 25. } && force > 0.09 && self.brushed(i, now) {
                self.breeze
                    .borrow_mut()
                    .burst(center, i, if bird { 5 } else { 3 });
                break;
            }
        }
        for b in &mut self.garden.flowers {
            let d = segment(start, p, xy(b.flower.center));
            if d < 90. {
                b.sway = sign * force * (1. - d / 90.);
                redraw = true;
            }
        }
        redraw
    }
    pub(in crate::ui) fn flowers(&self) -> impl IntoElement + use<> {
        let now = Instant::now();
        let flowers = self
            .garden
            .flowers
            .iter()
            .map(|b| {
                let age = (now - b.born).as_secs_f32();
                let opening = (age / OPEN).min(1.);
                let fade = ((age - REST) / FADE).clamp(0., 1.);
                (
                    b.flower,
                    opening,
                    b.sway,
                    1. - fade * fade * (3. - 2. * fade),
                )
            })
            .collect::<Vec<_>>();
        canvas(
            |_, _, _| (),
            move |_, (), w, _| {
                for (flower, unfold, sway, opacity) in flowers {
                    flower.paint(w, unfold, sway, opacity);
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Desktop {
    pub(in crate::ui) fn blank_click(
        &mut self,
        e: &MouseDownEvent,
        count: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.effects().flowers
            || !self.motion_enabled(w)
            || self.modal()
            || self.sorting
            || e.modifiers.modified()
        {
            return;
        }
        let scene = &mut self.paper;
        let b = scene.area(Region::Surface);
        if !b.contains(&e.position) {
            return;
        }
        let p = xy(e.position);
        if count == 0 {
            if scene.area(Region::Words).contains(&e.position)
                || scene.area(Region::Hero).contains(&e.position)
            {
                return;
            }
            let sprig = scene.area(Region::Sprig);
            if sprig.contains(&e.position) && distance(delta(bud(sprig, 4), p)) < 41. {
                scene.breeze.borrow_mut().burst(bud(sprig, 4), 4, 7);
                scene.garden.wind[1] = -1.;
                self.clock.after_input(w);
                return;
            }
        } else {
            let height = if self.compact { 60. } else { 88. };
            if e.position.y < b.top() + px(count as f32 * height + 2.)
                || e.position.x > b.right() - px(16.)
            {
                return;
            }
        }
        scene.garden.plant(e.position, Instant::now());
        scene.breeze.borrow_mut().ripple(p, 0.50);
        self.clock.after_input(w);
        // Sleep through the still phase. No animation ticks until fade begins.
        cx.spawn(async move |this, cx| {
            Timer::after(Duration::from_secs_f32(REST)).await;
            let _ = this.update(cx, |this, cx| {
                if !this.paper.garden.flowers.is_empty() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(in crate::ui) fn vine(&self, cx: &Context<Self>) -> Div {
        let wind = self.paper.garden.wind[0];
        col()
            .flex_1()
            .min_h(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .justify_end()
            .overflow_hidden()
            .when(self.effects().flowers, |d| {
                d.child(
                    div()
                        .id("paper-vine")
                        .relative()
                        .w_full()
                        .h_full()
                        .max_h(px(348.))
                        .min_h_0()
                        .child(self.paper.marker(Region::Vine))
                        .child(
                            artwork("vine.svg")
                                .absolute()
                                .left_0()
                                .top_0()
                                .subpixel_offset(point(px(4. * wind), px(-wind.abs() * 2.)))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, e: &MouseDownEvent, w, _| {
                                if this.modal() || this.sorting || !this.motion_enabled(w) {
                                    return;
                                }
                                let p = xy(e.position);
                                let b = this.paper.area(Region::Vine);
                                if b.size.height < px(40.) {
                                    return;
                                }
                                let i = (0..4)
                                    .min_by(|&a, &b2| {
                                        distance(delta(bud(b, a), p))
                                            .total_cmp(&distance(delta(bud(b, b2), p)))
                                    })
                                    .unwrap_or(0);
                                this.paper.breeze.borrow_mut().burst(bud(b, i), i, 7);
                                this.paper.garden.wind[0] = if p[0] < 92. { 1. } else { -1. };
                                this.clock.after_input(w);
                            }),
                        ),
                )
            })
    }
    pub(in crate::ui) fn sprig(&self) -> Div {
        let wind = self.paper.garden.wind[1];
        div()
            .absolute()
            .right(px(14.))
            .bottom(px(7.))
            .w(px(117.))
            .h(px(99.))
            .child(self.paper.marker(Region::Sprig))
            .child(
                artwork("sprig.svg")
                    .absolute()
                    .left_0()
                    .top_0()
                    .subpixel_offset(point(px(4. * wind), px(2. * wind)))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{CAP, Duration, Garden, Instant, point, px, segment};
    #[test]
    fn a_fast_brush_hits_even_between_mouse_samples() {
        assert!(segment([0., 10.], [300., 20.], [130., 14.]) < 1.);
        assert!(segment([0., 10.], [30., 20.], [130., 14.]) >= 100.);
    }
    #[test]
    fn growth_is_bounded_quiet_then_reclaimed() {
        let mut g = Garden::default();
        let now = Instant::now();
        for i in 0..60 {
            g.plant(point(px(i as f32 * 30.), px(60.)), now);
        }
        assert_eq!(g.flowers.len(), CAP);
        assert!(
            g.flowers
                .windows(2)
                .all(|v| (v[0].flower.hue - v[1].flower.hue).abs() > 65.)
        );
        assert!(g.advance(0.01, now));
        assert!(!g.advance(0.01, now + Duration::from_secs(1)));
        assert!(g.advance(0.01, now + Duration::from_millis(5500)));
        assert!(!g.advance(0.01, now + Duration::from_secs(7)));
        assert!(g.flowers.is_empty());
    }
}
