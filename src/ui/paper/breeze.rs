//! Short-lived paper and water effects in window coordinates.
use gpui::{
    Background, Bounds, Path, PathBuilder, Pixels, Point, Rgba, Window, fill, linear_color_stop,
    linear_gradient, point, px, rgb, rgba, size,
};
use std::f32::consts::{PI, TAU};

type Pos = [f32; 2];
const MAX_PETALS: usize = 26;
const MAX_RIPPLES: usize = 5;
const WATER_LIFE: f32 = 0.9;
// A common subdivision for 24, 30, 60 and 120 Hz without scheduling extra frames.
const STEPS_PER_SECOND: f32 = 240.;

#[derive(Default)]
pub(crate) struct Breeze {
    petals: Vec<Petal>,
    water: Vec<Ripple>,
    fresh: Option<Gust>,
    pause: f32,
    seed: u32,
}

#[derive(Clone, Copy)]
struct Gust {
    p: Pos,
    v: Pos,
    speed: f32,
    radius: f32,
}

struct Ripple {
    p: Pos,
    power: f32,
    age: f32,
}

struct Orbit {
    tip: Gust,
    time_left: f32,
    still: f32,
    arc: f32,
}

struct Petal {
    p: Pos,
    v: Pos,
    wind: Pos,
    turn: f32,
    carried: bool,
    orbit: Option<Orbit>,
    age: f32,
    life: f32,
    dir: f32,
    depth: f32,
    len: f32,
    ink: usize,
    phase: f32,
    freq: f32,
    angle: f32,
    spin: f32,
    roll: f32,
    flip: f32,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Breeze {
    pub fn gust(&mut self, p: Pos, mut v: Pos, radius: f32) {
        let speed = v[0].hypot(v[1]);
        if !speed.is_finite() || !p.iter().all(|x| x.is_finite()) || !radius.is_finite() {
            return;
        }
        let k = 1500. / speed.max(1500.);
        v[0] *= k;
        v[1] *= k;
        let gust = Gust {
            p,
            v,
            speed: speed * k,
            radius: radius.max(1.),
        };
        // Flowers brushed during this event release petals into the same wind.
        self.fresh = Some(gust);
        self.blow(gust, 0);
    }

    fn blow(&mut self, gust: Gust, start: usize) {
        let mut free = self.pause <= 0. && !self.petals.iter().any(|p| p.orbit.is_some());
        let [vx, vy] = gust.v;
        for p in &mut self.petals[start..] {
            let dx = p.p[0] - gust.p[0];
            let dy = p.p[1] - gust.p[1];
            let d = dx.hypot(dy);
            if let Some(orbit) = &mut p.orbit
                && d < 1.6 * gust.radius
            {
                orbit.tip = gust;
                orbit.still = 0.;
            }
            if d >= gust.radius {
                continue;
            }
            let weight = ease(1. - d / gust.radius);
            let curl = if vx * dy < vy * dx { 1. } else { -1. } * gust.speed / gust.radius;
            p.wind[0] = weight * (0.85 * vx - 0.85 * curl * dy);
            p.wind[1] = weight * (0.63 * vy + 0.98 * curl * dx - 0.26 * gust.speed);
            p.turn = weight * curl * 0.55;
            if free
                && !p.carried
                && p.life - p.age > 0.68
                && gust.speed > 42.
                && d < (0.48 * gust.radius).min(42.)
            {
                free = false;
                p.carried = true;
                p.orbit = Some(Orbit {
                    tip: gust,
                    time_left: 0.34 + 0.15 * p.depth,
                    still: 0.,
                    arc: 0.,
                });
            }
        }
    }

    pub fn burst(&mut self, p: Pos, kind: usize, count: usize) {
        if count == 0 || !p.iter().all(|x| x.is_finite()) {
            return;
        }
        let count = count.min(MAX_PETALS);
        let excess = (self.petals.len() + count).saturating_sub(MAX_PETALS);
        self.petals.drain(..excess);
        let start = self.petals.len();
        let dir = if kind == 4 { -1. } else { 1. };
        let ink = [1, 0, 1, 2, 2].get(kind).copied().unwrap_or(0);
        let small = matches!(kind, 0 | 4);
        let mut random = || {
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            (self.seed >> 8) as f32 / 16_777_216.
        };
        let seed = random();
        for j in 0..count {
            let angle = dir * (-0.77 + 2.22 * (j as f32 + 0.15 + 0.7 * random()) / count as f32);
            let (sin, cos) = angle.sin_cos();
            let reach = if small { 6. } else { 10. + 5. * random() };
            let depth = (seed + j as f32 * 0.618).fract();
            let spin = if random() < 0.5 { 1. } else { -1. };
            self.petals.push(Petal {
                p: [p[0] + reach * sin, p[1] - reach * cos],
                v: [
                    dir * 61. + (215. + random() * 115.) * sin,
                    -(112. + (170. + random() * 140.) * cos),
                ],
                wind: [0.; 2],
                turn: 0.,
                carried: false,
                orbit: None,
                age: 0.,
                life: 1.56 + random() * 0.98,
                dir,
                depth,
                len: if small {
                    8. + depth * 8.
                } else {
                    9. + depth * 11.
                },
                ink: if j > 0 && random() < 0.19 {
                    if ink == 2 { 1 } else { 3 }
                } else {
                    ink
                },
                phase: random() * TAU,
                freq: 4.2 + 2.6 * random(),
                angle,
                spin: spin * (1.2 + random() * 2.1),
                roll: random() * 1.7 - 0.85,
                flip: spin * (2.85 + 2.95 * random()),
            });
        }
        if let Some(gust) = self.fresh {
            self.blow(gust, start);
        }
    }

    pub fn ripple(&mut self, p: Pos, power: f32) {
        if power <= 0. || !power.is_finite() || !p.iter().all(|x| x.is_finite()) {
            return;
        }
        if self.water.len() == MAX_RIPPLES {
            self.water.remove(0);
        }
        self.water.push(Ripple { p, power, age: 0. });
    }

    pub fn advance(&mut self, dt: f32) -> bool {
        let dt = dt.max(0.);
        self.fresh = None;
        self.pause = (self.pause - dt).max(0.);
        self.water.retain_mut(|r| {
            r.age += dt;
            r.age < WATER_LIFE * 1.06
        });
        if self.petals.is_empty() {
            return !self.water.is_empty();
        }
        // Wind and the pickup delay both decay in simulation time, even on a late frame.
        let steps = (dt * STEPS_PER_SECOND).ceil() as usize;
        let step = dt / steps.max(1) as f32;
        let wind_decay = (-10. * step).exp();
        self.petals.retain_mut(|p| {
            if p.age + dt >= p.life {
                return false;
            }
            for i in 0..steps {
                if p.step(step, wind_decay) {
                    self.pause = (0.22 - (steps - 1 - i) as f32 * step).max(0.);
                }
            }
            true
        });
        !self.petals.is_empty() || !self.water.is_empty()
    }

    pub fn paint(&self, win: &mut Window) {
        let viewport = win.viewport_size();
        let scale = ui_scale(win);
        for ring in self.water.iter().rev() {
            ring.paint(win, scale);
        }
        for petal in self.petals.iter().rev() {
            let [x, y] = petal.p;
            let pad = petal.len * 1.3 * scale;
            if x > -pad
                && y > -pad
                && x < f32::from(viewport.width) + pad
                && y < f32::from(viewport.height) + pad
            {
                petal.paint(win, scale);
            }
        }
    }

    pub fn clear(&mut self) {
        self.petals.clear();
        self.water.clear();
        self.fresh = None;
        self.pause = 0.;
    }
}

impl Petal {
    /// Returns true on release from a short, spring-damped orbit around the pointer.
    fn step(&mut self, dt: f32, wind_decay: f32) -> bool {
        self.age += dt;
        let wave = self.phase.sin();
        self.phase += dt * self.freq;
        self.angle +=
            dt * (self.spin * (0.67 + 1.25 * (-3. * self.age).exp()) + 1.9 * wave + self.turn);
        let flutter = self.flip * (0.83 + 0.53 * (self.phase * 0.73).cos()) + 0.58 * self.turn;
        let mut released = false;
        if let Some(orbit) = &mut self.orbit {
            self.roll += dt * (0.33 * flutter - 2.6 * (2. * self.roll).sin());
            let tip = orbit.tip;
            orbit.arc += dt * (6.5 + tip.speed * 0.004) * self.spin.signum();
            orbit.still += dt;
            orbit.time_left -= dt;
            let r = 14. + 6. * wave;
            let target = [
                tip.p[0] + r * orbit.arc.sin(),
                tip.p[1] - r * orbit.arc.cos() - 7.,
            ];
            let response = 1. - (-dt * 27.).exp();
            let lead = 0.79 * (-24. * orbit.still).exp();
            for (i, to) in target.iter().enumerate() {
                self.v[i] += response * (lead * tip.v[i] + 18. * (to - self.p[i]) - self.v[i]);
            }
            if orbit.time_left <= 0. || orbit.still > 0.135 {
                self.orbit = None;
                released = true;
                self.v[0] *= 0.44;
                self.v[1] = self.v[1] * 0.36 - 64.;
            }
        } else {
            let drag = self.roll.cos().powi(2);
            self.roll += dt * flutter;
            let lift = 234. + 50. * self.depth + 58. * (2. * self.phase).sin();
            self.v[0] +=
                dt * (120. * self.dir + 258. * wave + 3. * self.wind[0] - 2.94 * self.v[0]);
            self.v[1] += dt * (lift + 2.4 * self.wind[1] - (2.31 + 1.14 * drag) * self.v[1]);
        }
        self.wind[0] *= wind_decay;
        self.wind[1] *= wind_decay;
        self.turn *= wind_decay;
        self.p[0] += self.v[0] * dt;
        self.p[1] += self.v[1] * dt;
        released
    }
}

fn ui_scale(win: &Window) -> f32 {
    (f32::from(win.viewport_size().width) / 990.).clamp(0.71, 1.45)
}

fn at([x, y]: Pos) -> Point<Pixels> {
    point(px(x), px(y))
}

fn wash(color: u32, alpha: f32) -> Rgba {
    Rgba {
        a: alpha,
        ..rgb(color)
    }
}

fn gradient(direction: f32, a: Rgba, b: Rgba) -> Background {
    linear_gradient(
        direction,
        linear_color_stop(a, 0.),
        linear_color_stop(b, 1.),
    )
}

fn stroke(win: &mut Window, builder: PathBuilder, color: impl Into<Background>) {
    if let Ok(path) = builder.build() {
        win.paint_path(path, color);
    }
}

fn facet(win: &mut Window, origin: Pos, edge: &[Pos], color: impl Into<Background>) {
    let mut path = Path::new(at(origin));
    for p in edge {
        path.line_to(at(*p));
    }
    win.paint_path(path, color);
}

impl Petal {
    // A petal keeps its parent flower's ink as its two folded faces turn in the light.
    fn tone(&self, intensity: f32, alpha: f32) -> Rgba {
        const INKS: [[u32; 3]; 4] = [
            [0x1f3fc2, 0x5199ff, 0xdaf5ff],
            [0x6d55be, 0xc5b5fa, 0xfffdff],
            [0x8197bf, 0xdeebf9, 0xffffff],
            [0x2687b1, 0x6ed9ef, 0xf0ffff],
        ];
        let ink = INKS[self.ink];
        let t = intensity.clamp(0., 1.) * 2.;
        let i = usize::from(t >= 1.);
        let color = rgb(ink[i]).blend(wash(ink[i + 1], t - i as f32));
        Rgba { a: alpha, ..color }
    }

    fn paint(&self, win: &mut Window, scale: f32) {
        let open = ease(self.age / 0.098);
        let fade = ease((self.life - self.age) / 0.62);
        let alpha = (0.2 + 0.8 * open) * fade * (0.82 + 0.18 * self.depth);
        if alpha < 0.004 {
            return;
        }
        let len =
            self.len * scale * (0.71 + 0.29 * open) * (1. + 0.063 * (0.65 * self.phase).sin());
        let tilt = 0.54 * self.phase.sin() + 0.13 * (0.4 * self.phase).cos();
        let (d, c) = self.angle.sin_cos();
        let (v, u) = self.roll.sin_cos();
        let (n, m) = tilt.sin_cos();

        // Project the width, stem and face normal through the same three rotations.
        let width = [c * u - d * n * v, d * u + c * n * v, -m * v];
        let stem = [-d * m, c * m, n];
        let normal = [c * v + d * n * u, d * v - c * n * u, m * u];
        let project = |x: f32, y: f32, z: f32| {
            [0, 1].map(|i| self.p[i] + len * (x * width[i] + y * stem[i] + z * normal[i]))
        };
        let tip = project(0., -0.54, -0.03);
        let root = project(0., 0.48, 0.085);
        let fold = project(-0.012, -0.052, 0.119);
        let angle = 90. + (root[1] - tip[1]).atan2(root[0] - tip[0]).to_degrees();
        let height = (3. + 3.6 * self.depth + 1.7 * (0.6 * self.phase).sin()) * scale;
        let shadow = [self.p[0] + 0.4 * height, self.p[1] + height];
        // Two shallow layers stay in the same path batch as the paper.
        for (radius, shade) in [(0.88, 0.042), (0.55, 0.075)] {
            let mut path = Path::new(at(shadow));
            for i in 0..=12 {
                let (sin, cos) = (TAU * i as f32 / 12.).sin_cos();
                let x = radius * len * (0.36 + 0.15 * u.abs()) * cos;
                let y = radius * len * 0.68 * sin;
                path.line_to(at([shadow[0] + c * x - d * y, shadow[1] + d * x + c * y]));
            }
            win.paint_path(path, wash(0x1d4285, shade * alpha));
        }
        let near = if width[2] < 0. { -1. } else { 1. };
        for side in [-near, near] {
            let shoulder = project(side * 0.247, -0.237, -0.07);
            let edge = project(side * 0.294, 0.02, -0.036);
            let base = project(side * 0.206, 0.269, 0.025);
            let [nx, ny, nz] =
                [0, 1, 2].map(|i| normal[i] + side * 0.5 * width[i] - 0.11 * stem[i]);
            let light = (0.49 * nz - 0.54 * nx - 0.69 * ny) * 0.89 * nz.signum();
            let body = 0.39 + 0.33 * light + if nz > 0. { 0. } else { 0.08 };
            let paper = gradient(
                angle,
                self.tone(body + 0.4, alpha),
                self.tone(body - 0.32, alpha),
            );
            facet(win, fold, &[tip, shoulder, edge, base, root], paper);
            facet(
                win,
                root,
                &[edge, project(side * 0.092, 0.133, 0.072)],
                wash(0xffffff, 0.3 * alpha),
            );
            let mut rim = PathBuilder::stroke(px(0.54 * scale));
            rim.move_to(at(edge));
            rim.line_to(at(shoulder));
            rim.line_to(at(tip));
            stroke(win, rim, wash(0xffffff, 0.85 * alpha));
        }
        let mut crease = PathBuilder::stroke(px(0.54 * scale));
        crease.move_to(at(tip));
        crease.line_to(at(fold));
        crease.line_to(at(root));
        let gloss = if normal[2] > 0. { 0.84 } else { 0.44 };
        stroke(win, crease, wash(0xffffff, gloss * alpha));
    }
}

impl Ripple {
    fn paint(&self, win: &mut Window, scale: f32) {
        let t = self.age / WATER_LIFE;
        let radius = 176. * self.power * scale;
        let left = (1. - t).max(0.);
        self.crest(win, radius * (1. - left.powf(1.65)), left.powf(1.48), scale);
        if t > 0.113 {
            let r = radius * 0.76 * (1. - (1. - (t - 0.113) * 0.78).powi(3));
            self.crest(win, r, 0.77 * (1.06 - t).max(0.).powf(1.6), scale);
        }
    }

    fn crest(&self, win: &mut Window, radius: f32, alpha: f32, scale: f32) {
        if radius < 2. || alpha < 0.004 {
            return;
        }
        // A shallow blue trough and a white lip refract opposite sides of the crest.
        let [x, y] = self.p;
        let mut band = |r: f32, width: f32, color: Background| {
            let rx = radius * r;
            let radii = at([rx, rx * 0.78]);
            let mut path = PathBuilder::stroke(px(width));
            path.move_to(at([x + rx, y]));
            path.arc_to(radii, px(0.), false, true, at([x - rx, y]));
            path.arc_to(radii, px(0.), false, true, at([x + rx, y]));
            path.close();
            stroke(win, path, color.opacity(alpha));
        };
        band(0.85, radius * 0.125, rgba(0x2588f918).into());
        band(0.95, radius * 0.062, rgba(0xffffff45).into());
        let lip = linear_gradient(
            145.,
            linear_color_stop(rgba(0xffffffef), 0.),
            linear_color_stop(rgba(0xe0ffff00), 0.48),
        );
        let shade = linear_gradient(
            145.,
            linear_color_stop(rgba(0x93d7ff00), 0.48),
            linear_color_stop(rgba(0x4287ee88), 1.),
        );
        band(0.946, 1.32 * scale, lip);
        band(0.946, 1.32 * scale, shade);
    }
}

// Round off coarse pointer samples in the guide and the center of the wake.
fn smooth_path(points: &[Pos], width: f32) -> PathBuilder {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(at(points[0]));
    for pair in points[1..].windows(2) {
        let mid = [0, 1].map(|i| (pair[0][i] + pair[1][i]) * 0.5);
        path.curve_to(at(mid), at(pair[0]));
    }
    path.line_to(at(points[points.len() - 1]));
    path
}

/// Draw points from oldest to newest. Strength fades all three wisps together.
pub(crate) fn trail(win: &mut Window, points: &[Pos], strength: f32) {
    if points.len() < 2 || !strength.is_finite() || strength < 0.01 {
        return;
    }
    let end = points.len() - 1;
    let dx = points[end][0] - points[0][0];
    let dy = points[end][1] - points[0][1];
    if dx.hypot(dy) < 2. {
        return;
    }
    let scale = ui_scale(win) * (0.7 + 0.23 * strength.min(1.5));
    let angle = dy.atan2(dx).to_degrees() + 90.;
    let paint = linear_gradient(
        angle,
        linear_color_stop(rgba(0xbbf4ff00), 0.),
        linear_color_stop(rgba(0xffffffed), 0.82),
    )
    .opacity(strength.min(1.));
    let blue = gradient(angle, rgba(0xffffff00), rgba(0x90eeffdd)).opacity(strength.min(1.));
    stroke(win, smooth_path(points, 6.1 * scale), blue.opacity(0.15));
    stroke(win, smooth_path(points, 1.95 * scale), paint);

    let mut left = PathBuilder::stroke(px(0.87 * scale));
    let mut right = PathBuilder::stroke(px(0.87 * scale));
    for (i, &[x, y]) in points.iter().enumerate() {
        let before = points[i.saturating_sub(1)];
        let after = points[(i + 1).min(end)];
        let dx = after[0] - before[0];
        let dy = after[1] - before[1];
        let offset =
            scale * ((PI * i as f32 / end as f32).sin() * 7. + 2.) / dx.hypot(dy).max(0.01);
        let a = at([x - dy * offset, y + dx * offset]);
        let b = at([x + dy * offset, y - dx * offset]);
        if i == 0 {
            left.move_to(a);
            right.move_to(b);
        } else {
            left.line_to(a);
            right.line_to(b);
        }
    }
    stroke(win, left, paint.opacity(0.6));
    stroke(win, right, blue.opacity(0.6));
}

pub(crate) fn guide(win: &mut Window, points: &[Pos]) {
    if points.len() < 2 {
        return;
    }
    let scale = ui_scale(win);
    let dashes = [px(4.8 * scale), px(6.5 * scale)];
    stroke(win, smooth_path(points, 3.5 * scale), rgba(0xffffff8c));
    stroke(
        win,
        smooth_path(points, 1.8 * scale).dash_array(&dashes),
        rgba(0x156ae2d9),
    );

    let [x, y] = points[points.len() - 1];
    let r = px(7.1 * scale);
    let dot = Bounds::new(point(px(x) - r, px(y) - r), size(2. * r, 2. * r));
    win.paint_quad(
        fill(dot, rgb(0x277bf5))
            .corner_radii(r)
            .border_widths(px(1.85 * scale))
            .border_color(rgb(0xffffff)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_and_ripple_queues_are_bounded_and_go_idle() {
        let mut wind = Breeze::default();
        for i in 0..8 {
            wind.ripple([i as f32, 0.], 0.53);
            wind.burst([100., 200.], i % 5, 6);
        }
        assert_eq!(wind.water.len(), MAX_RIPPLES);
        assert_eq!(wind.water[0].p, [3., 0.]);
        assert_eq!(wind.petals.len(), MAX_PETALS);
        assert!(wind.advance(1.));
        assert!(wind.water.is_empty());
        assert!(!wind.advance(3600.));
        assert!(wind.petals.is_empty());
    }

    #[test]
    fn a_gust_carries_one_fresh_petal_then_releases_it() {
        let mut wind = Breeze::default();
        let center = [40., 320.];
        wind.gust(center, [6000., 0.], 95.);
        wind.burst(center, 1, 6);
        assert_eq!(wind.petals.iter().filter(|p| p.orbit.is_some()).count(), 1);
        assert_eq!(wind.petals[0].orbit.as_ref().unwrap().tip.speed, 1500.);
        assert!(wind.petals.iter().all(|p| p.wind[0] > 0.));
        wind.advance(0.16);
        assert!(wind.petals.iter().all(|p| p.orbit.is_none()));
        wind.gust(center, [300., 0.], 95.);
        assert!(wind.petals.iter().all(|p| p.orbit.is_none()));
        wind.clear();
        assert!(!wind.advance(0.));
        wind.burst(center, 4, 1);
        assert_eq!(wind.petals[0].wind, [0.; 2]);
        assert_eq!(wind.petals[0].dir, -1.);
    }

    #[test]
    fn delayed_frame_matches_small_steps() {
        let mut slow = Breeze::default();
        let mut fast = Breeze::default();
        for wind in [&mut slow, &mut fast] {
            wind.gust([30., 40.], [420., -120.], 95.);
            wind.burst([30., 40.], 2, 4);
        }
        slow.advance(0.5);
        for _ in 0..60 {
            fast.advance(1. / 120.);
        }
        assert_eq!(slow.petals.len(), 4);
        assert_eq!(fast.petals.len(), 4);
        assert_eq!(slow.pause, fast.pause);
        for (a, b) in slow.petals.iter().zip(&fast.petals) {
            assert!((a.p[0] - b.p[0]).hypot(a.p[1] - b.p[1]) < 0.01);
        }
    }
}
