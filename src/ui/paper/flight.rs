//! Motion for the envelope's single sheet, in window-local logical pixels.
//! The renderer owns the creases, depth and pocket mask. Time is supplied by
//! the window so a perched bird needs no timer or background task.

use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

type Point = [f32; 2];
const FOLD: f32 = 1.91;
const LAUNCH: Duration = Duration::from_millis(1910 + 220);
const LAND: f32 = 1.24;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pose {
    pub center: Point,
    /// Nominal width passed to the fold camera, before projection.
    pub width: f32,
    pub fold: f32,
    /// Heading and bank are radians. Wing opening is in degrees.
    pub heading: f32,
    pub bank: f32,
    pub opening: f32,
    pub opacity: f32,
    /// Opacity of the stationary letter inside the envelope.
    pub letter: f32,
    pub trail: Vec<Point>,
    pub guide: Vec<Point>,
    pub animate: bool,
}

impl Pose {
    fn sheet(center: Point, width: f32, fold: f32, opacity: f32) -> Self {
        Self {
            center,
            width,
            fold,
            opacity,
            heading: 0.,
            bank: 0.,
            opening: 30.,
            letter: 1. - opacity,
            trail: Vec::new(),
            guide: Vec::new(),
            animate: true,
        }
    }
}

fn unit(t: f32) -> f32 {
    t.clamp(0., 1.)
}

fn smooth(t: f32) -> f32 {
    let t = unit(t);
    t * t * (3. - 2. * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix(a: Point, b: Point, t: f32) -> Point {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t)]
}

fn distance(a: Point, b: Point) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn direction(a: Point, b: Point) -> f32 {
    (b[1] - a[1]).atan2(b[0] - a[0])
}

fn angle(radians: f32) -> f32 {
    radians.sin().atan2(radians.cos())
}

fn offset(p: Point, dx: f32, dy: f32) -> Point {
    [p[0] + dx, p[1] + dy]
}

fn inside(p: Point, window: Point, margin: f32) -> Point {
    let axis = |v: f32, extent: f32| {
        let r = margin.min(extent * 0.5);
        v.clamp(r, extent - r)
    };
    [axis(p[0], window[0]), axis(p[1], window[1])]
}

fn wing_beat(elapsed: f32, heading: f32, force: f32) -> f32 {
    // Short bursts of downstrokes alternate with open-wing glides.
    let phase = elapsed * TAU * 2.86 + 0.18 * (8.5 * elapsed).sin();
    let stroke = (0.5 - 0.5 * phase.cos()).powf(1.27);
    let glide = smooth((0.45 - (4.28 * elapsed).cos()) / 0.96);
    let open = lerp(24. + stroke * 76., 54. + stroke * 16., glide);
    let facing = heading.sin().powi(4);
    lerp(30., lerp(open, 76. + stroke * 23., facing), force)
}

/// Cubic spans with shared tangents, indexed by arc length. Pointer reports
/// can be sparse at one end of a curve and very dense at the other.
struct Route {
    samples: Vec<(f32, Point)>,
    length: f32,
}

impl Route {
    fn new(mut knots: Vec<Point>, corner: f32) -> Self {
        knots.dedup_by(|b, a| distance(*a, *b) <= 0.75);
        let mut samples = vec![(0., knots[0])];
        let mut length = 0.;
        for i in 1..knots.len() {
            let a = knots[i - 1];
            let d = knots[i];
            let back = knots[i.saturating_sub(2)];
            let next = knots.get(i + 1).copied().unwrap_or(d);
            let span = distance(a, d);
            let arm = (span * 0.42).min(corner);
            let handle = |p: Point, from: Point, to: Point| {
                let t = (arm / distance(from, to)).min(0.216);
                offset(p, (to[0] - from[0]) * t, (to[1] - from[1]) * t)
            };
            let b = handle(a, back, d);
            let c = handle(d, next, a);
            let steps = ((span / 4.).ceil() as usize).min(512) + 1;
            for j in 1..=steps {
                let u = j as f32 / steps as f32;
                let mid = mix(b, c, u);
                let p = mix(mix(mix(a, b, u), mid, u), mix(mid, mix(c, d, u), u), u);
                let step = distance(samples.last().unwrap().1, p);
                if step >= 0.03 {
                    length += step;
                    samples.push((length, p));
                }
            }
        }
        Self { samples, length }
    }

    fn at(&self, d: f32) -> Point {
        let i = self.samples.partition_point(|&(s, _)| s < d);
        if i == 0 {
            return self.samples[0].1;
        }
        let (from, a) = self.samples[i - 1];
        let Some(&(to, b)) = self.samples.get(i) else {
            return a;
        };
        mix(a, b, (d - from) / (to - from))
    }

    fn heading(&self, d: f32, scale: f32) -> f32 {
        let d = d.clamp(self.samples[0].0, self.length);
        direction(self.at(d - 17. * scale), self.at(d + 17. * scale))
    }

    // Distances behind the new departure are negative. This keeps both
    // the tail and the incoming tangent intact when recall changes course.
    fn inherit_tail(&mut self, old: &Self, d: f32, scale: f32) {
        let start = old.samples.partition_point(|&(s, _)| s < d - 129. * scale);
        let end = old.samples.partition_point(|&(s, _)| s < d);
        let history = old.samples[start..end].iter().map(|&(s, p)| (s - d, p));
        self.samples.splice(0..0, history);
    }

    fn tail(&self, d: f32, length: f32) -> Vec<Point> {
        let length = length.min(d - self.samples[0].0);
        if length < 2. {
            return Vec::new();
        }
        (0..30)
            .map(|i| self.at(d - length * (1. - i as f32 / 29.)))
            .collect()
    }
}

struct Glide {
    route: Route,
    departure: Instant,
    beat_start: Instant,
    duration: f32,
    scale_from: f32,
    recalled: bool,
    heading: f32,
    bank: f32,
    sampled: f32,
}

impl Glide {
    fn progress(&self, elapsed: f32) -> f32 {
        let u = unit(elapsed / self.duration);
        (u - 0.55 * (u * TAU).sin() / TAU) * self.route.length
    }

    // Integrate the turn even across a dropped frame. Bound the yaw rate at
    // cusps, where a pen can reverse instantaneously but the bird cannot.
    fn steer(&mut self, elapsed: f32, scale: f32) {
        let until = elapsed.min(self.duration);
        while self.sampled < until {
            let next = (self.sampled + 1. / 90.).min(until);
            let dt = next - self.sampled;
            let d = self.progress(next);
            let target = self.route.heading(d, scale);
            let bend = angle(
                self.route.heading(d + 41. * scale, scale)
                    - self.route.heading(d - 30. * scale, scale),
            );
            let yaw = angle(target - self.heading) * (1. - (-16. * dt).exp());
            self.heading += yaw.clamp(-10. * dt, 10. * dt);
            self.bank = lerp(
                self.bank,
                (-0.69 * bend).clamp(-0.75, 0.75),
                1. - (-11. * dt).exp(),
            );
            self.sampled = next;
        }
    }

    fn pose(&mut self, now: Instant, size: f32, scale: f32) -> Pose {
        let elapsed = now
            .duration_since(self.departure)
            .as_secs_f32()
            .min(self.duration);
        self.steer(elapsed, scale);
        let u = elapsed / self.duration;
        let d = self.progress(elapsed);
        let amplitude = (PI * u).sin();
        let beat = self.departure.duration_since(self.beat_start).as_secs_f32() + elapsed;
        let zoom = lerp(self.scale_from, 1., smooth(u / 0.155));
        let width = size * zoom * (1. + 0.094 * (2. * TAU * u).sin() * amplitude);
        let center = offset(
            self.route.at(d),
            0.,
            (beat * TAU * 2.86).sin() * width * 0.025,
        );
        let mut pose = Pose::sheet(center, width, 1., 1.);
        pose.heading = self.heading;
        pose.bank = self.bank;
        pose.opening = wing_beat(beat, self.heading, smooth(beat / 0.18));
        let tail = (77. + 52. * amplitude) * scale * smooth((1. - u) / 0.125);
        pose.trail = self.route.tail(d, tail);
        pose
    }
}

pub(crate) struct Flight {
    home: Point,
    window: Point,
    scale: f32,
    size: f32,
    initial: Point,
    paper_width: f32,
    start: Point,
    press: Point,
    hand: Vec<Point>,
    distance: f32,
    started: Instant,
    now: Instant,
    glide: Option<Glide>,
    reversing: Option<(Instant, f32)>,
}

impl Flight {
    pub fn new(
        home: Point,
        hero_width: f32,
        window: Point,
        pane_top: f32,
        press: Point,
        now: Instant,
    ) -> Self {
        let window = window.map(|v| v.max(1.));
        let home = inside(home, window, 0.);
        let scale = (window[0] / 990.).clamp(0.71, 1.45);
        let short_side = window[0].min(window[1]);
        let hero_width = hero_width.max(1.).min(short_side);
        let room = (home[1] - pane_top).max(0.);
        let size = (hero_width * 1.105)
            .min(room * 0.49)
            .clamp(47., 126.)
            .min(short_side * 0.5);
        let start = inside(
            offset(home, 0., -(size * 1.22).min(room * 0.601)),
            window,
            size * 0.87,
        );
        let initial = offset(home, 0., -hero_width * 0.183);
        Self {
            home,
            window,
            scale,
            size,
            initial,
            paper_width: hero_width * 0.746,
            start,
            press: inside(press, window, size * 0.73),
            hand: Vec::new(),
            distance: 0.,
            started: now,
            now,
            glide: None,
            reversing: None,
        }
    }

    pub fn held(&self) -> bool {
        self.glide.is_none() && self.reversing.is_none()
    }

    pub fn trace(&mut self, p: Point) {
        if !self.held() || !p.into_iter().all(f32::is_finite) {
            return;
        }
        let p = inside(p, self.window, self.size * 0.73);
        let previous = self.hand.last().copied().unwrap_or(self.press);
        let step = distance(previous, p);
        if step < self.scale * if self.hand.is_empty() { 10. } else { 5. } {
            return;
        }
        if self.hand.is_empty() {
            self.hand.extend([self.start, mix(self.start, p, 0.53)]);
        }
        self.hand.push(p);
        self.distance += step;

        // Keep the latest pointer position, even for a long scribble. Also
        // limit travel on sparse, repeated edge-to-edge reversals.
        let budget = 2.8 * self.window[0].hypot(self.window[1]);
        while self.hand.len() > 220 || self.distance > budget {
            let last = self.hand.len() - 1;
            let mut i = 0;
            self.hand.retain(|_| {
                let keep = i % 2 == 0 || i == last;
                i += 1;
                keep
            });
            self.distance = self
                .hand
                .windows(2)
                .map(|pair| distance(pair[0], pair[1]))
                .sum();
        }
    }

    fn automatic(&self) -> Vec<Point> {
        let [w, h] = self.window;
        let arc: &[[f32; 2]] = if w < 555. {
            &[
                [0.73, 0.29],
                [0.83, 0.36],
                [0.87, 0.56],
                [0.8, 0.75],
                [0.52, 0.803],
                [0.17, 0.705],
                [0.12, 0.56],
                [0.17, 0.36],
                [0.31, 0.285],
            ]
        } else {
            &[
                [0.79, 0.196],
                [0.91, 0.309],
                [0.93, 0.555],
                [0.86, 0.782],
                [0.52, 0.819],
                [0.24, 0.794],
                [0.102, 0.696],
                [0.15, 0.553],
                [0.26, 0.37],
                [0.35, 0.23],
            ]
        };
        // Keep the original arc length on narrow windows. The final pose
        // and tail are inset together after the bird's width is known.
        let mut points = vec![self.start];
        points.extend(arc.iter().map(|[x, y]| [x * w, y * h]));
        points.push(offset(self.home, -0.8 * self.size, -1.48 * self.size));
        points.push(self.dock());
        points
    }

    fn dock(&self) -> Point {
        inside(
            offset(self.home, 0., -0.85 * self.size),
            self.window,
            0.73 * self.size,
        )
    }

    fn docking(&self, from: Point, heading: f32) -> [Point; 4] {
        let side = if from[0] > self.home[0] { 1. } else { -1. };
        let r = (self.window[0] * 0.11).min(97. * self.scale);
        let limit = |p| inside(p, self.window, self.size * 0.73);
        let end = self.dock();
        [
            limit(offset(from, heading.cos() * r, heading.sin() * r)),
            limit(offset(
                end,
                side * (1.9 * self.size).min(self.window[0] * 0.18),
                -self.size * 0.7,
            )),
            limit(offset(end, side * self.size * 0.42, -self.size * 0.62)),
            end,
        ]
    }

    pub fn release(&mut self, now: Instant) {
        if !self.held() {
            return;
        }
        self.now = now.max(self.now);
        let route = if self.hand.len() < 2 || self.distance < 31. * self.scale {
            self.hand.clear();
            Route::new(
                self.automatic(),
                (140. * self.scale).min(self.window[0] * 0.14),
            )
        } else {
            let mut points = self.hand.clone();
            let last = points.len() - 1;
            points.extend(self.docking(points[last], direction(points[last - 1], points[last])));
            Route::new(points, 74. * self.scale)
        };
        let departure = self.now.max(self.started + LAUNCH);
        self.glide = Some(Glide {
            duration: (route.length / (570. * self.scale)).clamp(1.18, 3.54),
            route,
            departure,
            beat_start: departure,
            scale_from: 1.32,
            recalled: false,
            heading: 0.,
            bank: 0.,
            sampled: 0.,
        });
    }

    pub fn recall(&mut self, now: Instant) {
        self.now = now.max(self.now);
        if self.reversing.is_some() {
            return;
        }
        if self.glide.as_ref().is_none_or(|g| self.now <= g.departure) {
            // Esc during the fold should reverse the same creases, even if
            // the user has not released the button yet.
            self.hand.clear();
            self.glide = None;
            self.reversing = Some((self.now, (self.now - self.started).as_secs_f32().min(FOLD)));
            return;
        }
        let Some(glide) = &mut self.glide else { return };
        let elapsed = self
            .now
            .saturating_duration_since(glide.departure)
            .as_secs_f32();
        if glide.recalled || elapsed >= glide.duration {
            return;
        }

        // Retarget at the actual event time, preserving the phase of the
        // wing stroke and the current size, heading and bank.
        let pose = glide.pose(self.now, self.size, self.scale);
        let d = glide.progress(elapsed);
        let from = glide.route.at(d);
        let beat_start = glide.beat_start;
        let mut points = vec![from];
        points.extend(self.docking(from, pose.heading));
        let mut route = Route::new(points, 80. * self.scale);
        if let Some(old) = &self.glide {
            route.inherit_tail(&old.route, d, self.scale);
        }
        self.hand.clear();
        self.glide = Some(Glide {
            duration: (route.length / (798. * self.scale)).clamp(0.55, 1.45),
            route,
            departure: self.now,
            beat_start,
            scale_from: pose.width / self.size,
            recalled: true,
            heading: pose.heading,
            bank: pose.bank,
            sampled: 0.,
        });
    }

    pub fn sample(&mut self, now: Instant) -> Option<Pose> {
        self.now = now.max(self.now);
        let elapsed = if let Some((start, phase)) = self.reversing {
            let current = phase - (self.now - start).as_secs_f32() * 1.85;
            if current <= 0. {
                return None;
            }
            current
        } else {
            self.now.duration_since(self.started).as_secs_f32()
        };
        let mut pose = if let Some(glide) = &mut self.glide
            && self.now >= glide.departure
        {
            let age = self.now.duration_since(glide.departure).as_secs_f32();
            let k = (age - glide.duration) / LAND;
            if k >= 1. {
                return None;
            }
            if k < 0. {
                let mut pose = glide.pose(self.now, self.size, self.scale);
                if age < 0.42 && self.hand.len() >= 2 {
                    let cursor = smooth(age / 0.42) * (self.hand.len() - 1) as f32;
                    let first = (cursor as usize).min(self.hand.len() - 2);
                    pose.guide.extend_from_slice(&self.hand[first..]);
                    pose.guide[0] = mix(pose.guide[0], pose.guide[1], cursor - first as f32);
                }
                pose
            } else {
                let apex = offset(self.start, 0., self.size * 0.07);
                if k < 0.19 {
                    let mut pose = glide.pose(self.now, self.size, self.scale);
                    let align = smooth(k / 0.19);
                    pose.center = mix(pose.center, apex, align);
                    pose.width *= 1. + 0.17 * align;
                    pose.heading += angle(-pose.heading) * align;
                    pose.bank *= 1. - align;
                    pose.opening = lerp(pose.opening, 30., align);
                    pose
                } else {
                    let sink = smooth((k - 0.74) / 0.26);
                    Pose::sheet(
                        mix(apex, self.initial, sink),
                        lerp(self.size * 1.17, self.paper_width, sink),
                        1. - unit((k - 0.19) / 0.66),
                        1. - smooth((k - 0.924) / 0.076),
                    )
                }
            }
        } else {
            let raise = 1. - (1. - unit(elapsed / 0.48)).powi(3);
            let mut pose = Pose::sheet(
                mix(self.initial, self.start, raise),
                lerp(
                    self.paper_width,
                    self.size * 1.32,
                    smooth((elapsed - 0.048) / 0.45),
                ),
                unit((elapsed - 0.195) / (FOLD - 0.195)),
                smooth(elapsed / 0.083),
            );
            pose.guide.clone_from(&self.hand);
            pose.animate = !self.held() || elapsed < FOLD;
            pose
        };
        // The banked, foreshortened wings can project beyond half the
        // nominal width. Reserve the full silhouette even on a tight turn.
        let margin = pose.width * 0.64;
        pose.center = inside(pose.center, self.window, margin);
        for point in &mut pose.trail {
            *point = inside(*point, self.window, margin);
        }
        Some(pose)
    }
}

/// A fresh sheet folds and glides to the selected tab's icon. The launch
/// point in the layout is at 62% of the width and 48% of the height.
pub(crate) fn delivery(start: Point, end: Point, elapsed: f32) -> Option<Pose> {
    if !elapsed.is_finite() || elapsed >= 1.66 || !start.into_iter().chain(end).all(f32::is_finite)
    {
        return None;
    }
    let age = elapsed.max(0.);
    let u = unit((age - 0.64) / 1.02);
    let w = start[0] / 0.62;
    let scale = (w / 990.).clamp(0.71, 1.45);
    let hero = if w <= 542. {
        68.
    } else {
        (w * 0.074).clamp(72., 116.)
    };
    let [lead, turn] = if end[0] < 0.29 * w {
        [0.51 * w, 0.29 * w]
    } else {
        [lerp(start[0], end[0], 0.21), lerp(start[0], end[0], 0.64)]
    };
    let route = Route::new(
        vec![
            start,
            [lead, (start[1] * 0.375).max(end[1] - 0.8 * hero)],
            [turn, (start[1] / 3.).max(end[1] - 41. * scale)],
            end,
        ],
        94. * scale,
    );
    let d = route.length * smooth(u);
    let heading = route.heading(d, scale);
    let mut pose = Pose::sheet(
        route.at(d),
        scale * (49. + 9. * (PI * u).sin() - 23. * smooth((u - 0.64) / 0.36)),
        unit(age / 0.64),
        unit((age * 9.).min((1. - u) * 7.)),
    );
    pose.letter = 1.;
    pose.heading = heading;
    pose.bank = 0.26 * (u * TAU).sin();
    pose.opening = wing_beat(age, heading, smooth(u * 6.));
    pose.trail = route.tail(d, 85. * scale * smooth((1. - u) * 7.));
    Some(pose)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Point = [615., 344.];

    fn flight(t: Instant) -> Flight {
        Flight::new(HOME, 104., [1024., 720.], 68., HOME, t)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn holding_the_folded_sheet_needs_no_more_frames() {
        let t = Instant::now();
        let mut f = flight(t);
        let paper = f.sample(t).unwrap();
        assert_eq!((paper.fold, paper.opacity, paper.letter), (0., 0., 1.));
        let fold = f.sample(t + ms(800)).unwrap();
        assert!(fold.center[1] < paper.center[1] && fold.fold > 0. && fold.fold < 1.);
        assert_eq!(fold.letter, 0.);
        let perched = f.sample(t + ms(1910)).unwrap();
        assert_eq!((perched.fold, perched.opening), (1., 30.));
        assert!(!perched.animate && f.held());
        assert_eq!(f.sample(t + ms(60_000)).unwrap(), perched);
        f.trace([880., 480.]);
        let traced = f.sample(t + ms(60_000)).unwrap();
        assert_eq!(traced.guide.last(), Some(&[880., 480.]));
        assert!(!traced.animate);
        f.release(t + ms(60_000));
        let launch = f.sample(t + ms(60_000)).unwrap();
        assert!(launch.animate && !f.held());
        assert_eq!(launch.center, perched.center);
        assert_eq!(launch.opening, 30.);
        assert!(f.sample(t + ms(67_000)).is_none());
    }

    #[test]
    fn tap_completes_the_fold_glides_and_unfolds_into_the_pocket() {
        let t = Instant::now();
        let mut f = flight(t);
        f.trace(offset(HOME, 12., 1.));
        f.release(t);
        let rest = f.sample(t + ms(2050)).unwrap();
        assert!(rest.animate && rest.guide.is_empty());
        assert_eq!(rest.fold, 1.);
        assert_eq!(rest.center, f.sample(t + LAUNCH).unwrap().center);
        let mut max_open = 0_f32;
        let mut last_fold = 1.;
        let mut last = rest.clone();
        for i in 1..478 {
            let Some(pose) = f.sample(t + LAUNCH + ms(10 * i)) else {
                break;
            };
            assert!(pose.fold <= last_fold && pose.bank.abs() <= 0.75);
            assert!((pose.opacity + pose.letter - 1.).abs() < 0.0001);
            if !pose.trail.is_empty() {
                assert_eq!(pose.trail.len(), 30);
                max_open = max_open.max(pose.opening);
            }
            last_fold = pose.fold;
            last = pose;
        }
        assert!(max_open > 85.);
        assert!(last.letter > 0.94 && last.fold == 0.);
        assert!(distance(last.center, f.initial) < 1.);
        assert!(f.sample(t + ms(6920)).is_none());
        assert!(f.sample(t).is_none());
    }

    #[test]
    fn custom_curve_visits_its_knots_even_with_a_reversal() {
        let t = Instant::now();
        let mut f = flight(t);
        let points = [[820., 310.], [360., 410.], [820., 310.], [870., 560.]];
        for p in points {
            f.trace(p);
        }
        f.release(t);
        f.trace([15., 10.]);
        let mut next = 0;
        let mut previous = 0.;
        for i in 0..354 {
            let p = f.sample(t + LAUNCH + ms(i * 10)).unwrap();
            if p.trail.is_empty() && i > 10 {
                break;
            }
            if next < points.len() && distance(p.center, points[next]) < 12. {
                next += 1;
            }
            assert!((p.heading - previous).abs() < 0.101);
            previous = p.heading;
        }
        assert_eq!(next, points.len());
    }

    #[test]
    fn recall_before_launch_unfolds_immediately_instead_of_ignoring_escape() {
        let t = Instant::now();
        for held in [true, false] {
            let mut f = flight(t);
            if !held {
                f.release(t);
            }
            let before = f.sample(t + ms(870)).unwrap();
            f.recall(t + ms(870));
            assert_eq!(f.sample(t + ms(870)).unwrap(), before);
            assert!(!f.held());
            f.release(t + ms(900));
            assert!(f.sample(t + ms(990)).unwrap().fold < before.fold);
            assert!(f.sample(t + ms(1450)).is_none());
        }
    }

    #[test]
    fn recall_does_not_jump_restart_the_beat_or_accept_stale_frames() {
        let t = Instant::now();
        let mut f = flight(t);
        f.release(t);
        let call = t + LAUNCH + ms(300);
        let before = f.sample(call).unwrap();
        assert_eq!(f.sample(t).unwrap(), before);
        f.recall(call);
        let after = f.sample(call).unwrap();
        assert!(!after.trail.is_empty());
        assert!(distance(before.center, after.center) < 0.001);
        assert!((before.width - after.width).abs() < 0.001);
        assert_eq!(
            (before.heading, before.bank, before.opening),
            (after.heading, after.bank, after.opening)
        );
        f.recall(call + ms(320));
        f.release(call + ms(345));
        assert!(f.sample(call + ms(2700)).is_none());
    }

    #[test]
    fn repeated_off_window_strokes_stay_bounded() {
        let t = Instant::now();
        for window in [[320., 580.], [1280., 720.], [36., 48.], [1., 1.]] {
            let home = mix([0., 0.], window, 0.52);
            let mut f = Flight::new(home, 96., window, 58., home, t);
            f.trace([f32::NAN, 0.]);
            for i in 0..10_000 {
                f.trace([if i % 2 == 0 { -1.0e5 } else { 1.0e5 }, i as f32]);
            }
            assert!(f.hand.len() <= 220);
            assert!(f.distance <= 2.8 * window[0].hypot(window[1]));
            f.release(t);
            for i in 0..420 {
                let Some(p) = f.sample(t + ms(17 * i)) else {
                    break;
                };
                for (axis, extent) in window.into_iter().enumerate() {
                    let r = 0.62 * p.width;
                    assert!((r..=extent - r).contains(&p.center[axis]));
                    for pos in p.guide.iter().chain(&p.trail) {
                        assert!((0.0..=extent).contains(&pos[axis]));
                    }
                }
            }
            assert!(f.sample(t + ms(7000)).is_none());
        }
    }

    #[test]
    fn task_delivery_folds_first_then_fades_into_the_tab() {
        let start = [620., 350.];
        let end = [74., 170.];
        let p = delivery(start, end, 0.32).unwrap();
        assert_eq!((p.center, p.fold, p.letter), (start, 0.5, 1.));
        let p = delivery(start, end, 1.14).unwrap();
        assert!(p.center[0] < start[0] && p.center[0] > end[0]);
        assert!(p.fold == 1. && !p.trail.is_empty() && p.opening > 30.);
        let p = delivery(start, end, 1.659).unwrap();
        assert!(distance(p.center, end) < 0.1 && p.opacity < 0.01);
        assert!(delivery(start, end, 1.66).is_none());
    }
}
