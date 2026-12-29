//! Project each fold from the same sheet as it opens. All coordinates before
//! projection are in units of the fully opened flower's radius.
use gpui::{
    Background, Bounds, BoxShadow, Hsla, Path, PathBuilder, Pixels, Point, Window, fill, hsla,
    linear_color_stop, linear_gradient, point, px, rgb, size, white,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Flower {
    pub center: Point<Pixels>,
    pub diameter: f32,
    /// Radians in the plane of the paper.
    pub orientation: f32,
    pub tilt: f32,
    /// Degrees on the HSL color wheel.
    pub hue: f32,
    pub kind: u8,
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    x: f32,
    y: f32,
    z: f32,
}

struct Petal {
    rim: [Vertex; 6],
    ridge: Vertex,
    depth: f32,
    hue: f32,
    lightness: f32,
}

struct Bloom {
    flower: Flower,
    center: Point<Pixels>,
    radius: f32,
    unfold: f32,
    sway: f32,
    opacity: f32,
    sin_view: f32,
    cos_view: f32,
    green: f32,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Flower {
    pub(crate) fn paint(&self, window: &mut Window, unfold: f32, sway: f32, opacity: f32) {
        if self.diameter <= 0. || opacity <= 0. {
            return;
        }
        let bloom = self.bloom(unfold, sway, opacity);
        if self.kind == 0 {
            bloom.paint_ring::<5>(window, false);
        } else {
            bloom.paint_ring::<6>(window, false);
            if self.kind == 2 {
                bloom.paint_ring::<5>(window, true);
            }
        }
        bloom.paint_pearl(window);
    }

    fn bloom(&self, unfold: f32, sway: f32, opacity: f32) -> Bloom {
        let unfold = unfold.clamp(0., 1.);
        let open = smooth(unfold / 0.66);
        let radius = (0.59 + 0.41 * smooth(unfold / 0.36)) * self.diameter * 0.5;
        let view = self.tilt * (0.58 + 0.42 * open) + 0.32 * (1. - open) + 0.033 * sway;
        let (sin_view, cos_view) = view.sin_cos();
        let hue = self.hue.rem_euclid(360.);
        Bloom {
            flower: Flower { hue, ..*self },
            center: self.center + point(px(0.), px(radius * sin_view * 0.43 * (1. - open))),
            radius,
            unfold,
            sway,
            opacity: opacity.clamp(0., 1.),
            sin_view,
            cos_view,
            green: (hue - 122.).to_radians().cos().max(0.),
        }
    }
}

impl Bloom {
    fn petal(&self, i: usize, count: usize, inner: bool) -> Petal {
        let ring = if inner { 1. } else { 0. };
        let kind = self.flower.kind;
        let alt = kind == 1 && i.is_multiple_of(2);
        let phase = i as f32 * 2.37 + self.flower.hue * 0.031 + ring;
        let (sin_phase, cos_phase) = phase.sin_cos();

        // Rotate about the base first. The two halves open about their ridge
        // a little later and spring back just before the petal settles.
        let delay = 0.071 * (1. + sin_phase) + 0.154 * ring;
        let progress = (self.unfold - delay) / (1. - delay);
        let spring = (PI * smooth((progress - 0.38) / 0.58)).sin();
        let spread = smooth(progress / 0.65) + spring * 0.095;
        let relax = smooth((progress - 0.135) / 0.59);
        let axis = self.flower.orientation - FRAC_PI_2
            + TAU * i as f32 / count as f32
            + ring * 0.49
            + 0.049 * (phase + 1.).sin();
        let (s, c) = (axis + 0.33 * (1. - spread) + 0.025 * self.sway).sin_cos();
        let rest = 0.115 + 0.09 * cos_phase + ring * 0.29
            - if alt { 0.085 } else { 0. }
            - self.sway * c * 0.07;
        let (sp, cp) = ((1. - spread) * 1.29 + spread * rest).sin_cos();
        let length = (1. + 0.035 * sin_phase)
            * match kind {
                _ if inner => 0.717,
                1 if alt => 0.957,
                1 => 1.06,
                _ => 1.038,
            };
        let width = (0.36 + relax * 0.64) * (0.98 + 0.065 * cos_phase);
        let project = |radial: f32, side: f32, height: f32| {
            let curl = radial * radial;
            let r = length * (radial * cp - height * sp - 0.113 * (1. - spread) * curl);
            let z = length * (radial * sp + height * cp) + ring * 0.064;
            let t = length * width * (side + curl * (0.041 * cos_phase + 0.03 * self.sway * s));
            let y = r * s + t * c;
            Vertex {
                x: r * c - t * s + self.sway * z * 0.14,
                y: y * self.cos_view - z * self.sin_view,
                z: y * self.sin_view + z * self.cos_view,
            }
        };
        let fold = 0.119 + 0.059 * (1. - relax) + 0.017 * (phase + self.sway).sin();
        let [left, corner, tip, right, heel, ridge] = match kind {
            0 => [
                project(0.43, -0.344, -0.004),
                project(0.794, -0.239, 0.063),
                project(1., -0.036, 0.025),
                project(0.635, 0.337, 0.001),
                project(0.335, 0.28, -0.035),
                project(0.535, 0.003, fold),
            ],
            1 => [
                project(0.447, -0.261, -0.023),
                project(0.702, -0.192, -0.017),
                project(1., 0.087, 0.128),
                project(0.541, if alt { 0.227 } else { 0.288 }, 0.01),
                project(0.26, 0.182, -0.031),
                project(0.517, 0.032, fold * 1.2),
            ],
            _ => [
                project(0.43, -0.339, -0.043),
                project(0.857, -0.233, 0.052),
                project(1., 0.009, 0.145),
                project(0.762, 0.282, 0.105),
                project(0.457, 0.316, -0.027),
                project(0.607, -0.011, fold),
            ],
        };
        Petal {
            rim: [project(0., 0., 0.), left, corner, tip, right, heel],
            ridge,
            depth: axis.sin() - if alt { 2.2 } else { 0. },
            hue: self.flower.hue + cos_phase * 4. - ring * 6.,
            lightness: 69. + sin_phase * 3. + ring * 8. - if alt { 9. } else { 0. },
        }
    }

    fn screen(&self, v: Vertex) -> Point<Pixels> {
        self.center + point(px(v.x * self.radius), px(v.y * self.radius))
    }

    fn paint_ring<const N: usize>(&self, window: &mut Window, inner: bool) {
        let mut petals: [Petal; N] = std::array::from_fn(|i| self.petal(i, N, inner));
        petals.sort_unstable_by(|a, b| a.depth.total_cmp(&b.depth));

        // Submit all the small, rounded drop shadows before the faces. This
        // keeps the paths in one GPUI batch per ring, including the creases.
        let (offset_x, offset_y, blur, color) = if inner {
            (0.023, 0.065, 0.055, 0x222661)
        } else {
            (0.059, 0.142, 0.105, 0x213d76)
        };
        let shadow = BoxShadow {
            offset: point(px(self.radius * offset_x), px(self.radius * offset_y)),
            blur_radius: px(self.radius * blur),
            spread_radius: px(0.),
            color: Hsla::from(rgb(color)).opacity(0.33 * self.opacity * self.opacity),
        };
        for petal in &petals {
            let (min, max) = extent(&petal.rim);
            let b = Bounds::from_corners(self.screen(min), self.screen(max));
            let w = b.size.width * 0.83;
            let h = b.size.height * 0.83;
            window.paint_shadows(
                Bounds::centered_at(b.center(), size(w, h)),
                (w.min(h) * 0.5).into(),
                std::slice::from_ref(&shadow),
            );
        }
        for petal in &petals {
            self.paint_petal(window, petal);
        }
    }

    fn paint_petal(&self, window: &mut Window, petal: &Petal) {
        let rim = petal.rim;
        let [root, _, corner, tip, right, _] = rim;
        let ridge = petal.ridge;
        let tint = (petal.hue - 65.).to_radians().sin() * 0.49;
        let tone = |l: f32, sat: f32| {
            let h = petal.hue + tint * (72. - l);
            hsla(
                h.round().rem_euclid(360.) / 360.,
                (sat - self.green * 28.).round() / 100.,
                (l - self.green * 4.).round().clamp(28., 97.) / 100.,
                self.opacity,
            )
        };
        let points = rim.map(|v| self.screen(v));
        let crease = self.screen(ridge);
        for i in 0..rim.len() {
            let j = (i + 1) % rim.len();
            let face = [ridge, rim[i], rim[j]];
            let l = petal.lightness + 24. * (light(face) - 0.45);
            let (start, end, a, b) = match i {
                0 | 5 => (root, ridge, l - 24., l + 3.),
                1 => (ridge, corner, l - 3., l + 14.),
                4 => (ridge, right, l - 3., l + 14.),
                _ => (ridge, tip, l - 3., l + 14.),
            };
            // Adjacent faces share the same vertices. No second fill behind
            // them, which would darken every facet during the fade.
            let mut triangle = Path::new(crease);
            triangle.line_to(points[i]);
            triangle.line_to(points[j]);
            window.paint_path(
                triangle,
                shade(&face, start, end, tone(a, 76.), tone(b, 85.)),
            );
        }
        let edge = shade(
            &rim,
            root,
            tip,
            white().opacity(0.23 * self.opacity),
            white().opacity(0.97 * self.opacity),
        );
        let mut outline = PathBuilder::stroke(px(self.radius * 0.021));
        outline.move_to(points[0]);
        for &p in &points[1..] {
            outline.line_to(p);
        }
        outline.close();
        if let Ok(path) = outline.build() {
            window.paint_path(path, edge);
        }
        let mut fold = PathBuilder::stroke(px(self.radius * 0.015));
        fold.move_to(points[0]);
        fold.line_to(crease);
        fold.line_to(points[3]);
        if let Ok(path) = fold.build() {
            window.paint_path(path, white().opacity(0.66 * self.opacity));
        }
    }

    fn paint_pearl(&self, window: &mut Window) {
        let delay = if self.flower.kind == 2 { 0.4 } else { 0.24 };
        let radius = px(self.radius * 0.084 * smooth((self.unfold - delay) / 0.4));
        if radius <= px(0.) {
            return;
        }
        let h = radius * self.cos_view;
        let bounds = Bounds::centered_at(self.center, size(radius * 2., h * 2.));
        window.paint_shadows(
            bounds,
            h.into(),
            &[BoxShadow {
                color: Hsla::from(rgb(0x371e4a)).opacity(0.48 * self.opacity),
                blur_radius: px(self.radius * 0.043),
                offset: point(px(0.), px(self.radius * 0.028)),
                spread_radius: px(0.),
            }],
        );
        let gold = linear_gradient(
            141.,
            linear_color_stop(rgb(0xfff9d9), 0.25),
            linear_color_stop(rgb(0xcc884e), 0.96),
        );
        window.paint_quad(fill(bounds, gold.opacity(self.opacity)).corner_radii(h));
        let glint = Bounds::centered_at(
            self.center - point(radius * 0.26, h * 0.32),
            size(radius * 1.12, h * 1.12),
        );
        let highlight = linear_gradient(
            141.,
            linear_color_stop(rgb(0xfffef2), 0.24),
            linear_color_stop(rgb(0xffe4a4), 1.),
        );
        window.paint_quad(fill(glint, highlight.opacity(self.opacity)).corner_radii(h * 0.56));
    }
}

fn light([ridge, a, b]: [Vertex; 3]) -> f32 {
    let (ax, ay, az) = (a.x - ridge.x, a.y - ridge.y, a.z - ridge.z);
    let (bx, by, bz) = (b.x - ridge.x, b.y - ridge.y, b.z - ridge.z);
    let nx = ay * bz - az * by;
    let ny = az * bx - ax * bz;
    let nz = ax * by - ay * bx;
    let length = (nx * nx + ny * ny + nz * nz).sqrt();
    (-0.47 * nx - 0.69 * ny + 0.55 * nz) / length.max(f32::EPSILON)
}

fn extent(points: &[Vertex]) -> (Vertex, Vertex) {
    let (mut min, mut max) = (points[0], points[0]);
    for p in &points[1..] {
        min.x = min.x.min(p.x);
        min.y = min.y.min(p.y);
        max.x = max.x.max(p.x);
        max.y = max.y.max(p.y);
    }
    (min, max)
}

/// Convert a gradient between two points on the paper to GPUI's CSS angle
/// and stops. The shader scales its direction by the path's aspect ratio.
fn shade(points: &[Vertex], from: Vertex, to: Vertex, a: Hsla, b: Hsla) -> Background {
    let (min, max) = extent(points);
    let (w, h) = (max.x - min.x, max.y - min.y);
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let length = (dx * dx + dy * dy).sqrt();
    let span = if dx.abs() > dy.abs() { w } else { h };
    if length < 1e-5 || span < 1e-5 {
        return a.into();
    }
    let angle = 90. + (dy * w).atan2(dx * h).to_degrees();
    let x = from.x - (min.x + max.x) * 0.5;
    let y = from.y - (min.y + max.y) * 0.5;
    let start = 0.5 + (x * dx + y * dy) / (length * span);
    linear_gradient(
        angle,
        linear_color_stop(a, start),
        linear_color_stop(b, start + length / span),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: u8) -> Flower {
        Flower {
            center: point(px(64.), px(64.)),
            diameter: 86.,
            orientation: -0.2,
            tilt: 0.27,
            hue: [220., 273., 334.][kind as usize],
            kind,
        }
    }

    #[test]
    fn petal_positions_and_lighting_match_the_canvas_reference() {
        // Tip, ridge height and face lighting sampled from the reference
        // animation. Include an alternating short petal and a late inner ring.
        for (kind, t, i, n, inner, expected) in [
            (
                0,
                0.32,
                1,
                5,
                false,
                [0.575319, -0.505843, 0.473996, 0.939358],
            ),
            (
                1,
                0.55,
                2,
                6,
                false,
                [0.803791, 0.338320, 0.337718, 0.720476],
            ),
            (
                2,
                0.42,
                3,
                5,
                true,
                [-0.218246, -0.152950, 0.475163, -0.277950],
            ),
            (
                2,
                1.,
                4,
                5,
                true,
                [-0.516934, -0.474298, 0.252763, 0.307382],
            ),
        ] {
            let p = sample(kind).bloom(t, 0.24, 1.).petal(i, n, inner);
            let tip = p.rim[3];
            let lighting = light([p.ridge, p.rim[2], tip]);
            for (actual, target) in [tip.x, tip.y, p.ridge.z, lighting]
                .into_iter()
                .zip(expected)
            {
                assert!(
                    (actual - target).abs() < 1e-5,
                    "kind {kind}, time {t}: {actual} != {target}"
                );
            }
        }
    }

    #[test]
    fn open_flowers_retain_their_logical_size_while_swaying() {
        for kind in 0..3 {
            let n = if kind == 0 { 5 } else { 6 };
            for diameter in [58., 72., 86.] {
                let mut total = 0.;
                for i in 0..22 {
                    let flower = Flower {
                        diameter,
                        orientation: i as f32 * 0.37,
                        hue: i as f32 * 16.,
                        tilt: 0.55 * (i % 5) as f32 / 4.,
                        ..sample(kind)
                    };
                    let bloom = flower.bloom(1., (1.7 * i as f32).sin(), 1.);
                    let vertices: Vec<_> =
                        (0..n).flat_map(|j| bloom.petal(j, n, false).rim).collect();
                    let (min, max) = extent(&vertices);
                    let span = bloom.screen(max) - bloom.screen(min);
                    let ratio = f32::from(span.x.max(span.y)) / diameter;
                    assert!(
                        (0.87..1.09).contains(&ratio),
                        "kind {kind}, diameter {diameter}, ratio {ratio}"
                    );
                    total += ratio;
                }
                assert!((total / 22. - 1.).abs() < 0.035);
            }
        }
    }

    #[test]
    fn fade_keeps_the_geometry_fixed_and_the_hue_wrapped() {
        let flower = sample(2);
        let reference = flower.bloom(1., -0.5, 1.).petal(3, 5, true);
        for alpha in [-0.1, 0., 0.02, 0.32, 0.95, 1., 1.1] {
            let wrapped = Flower {
                hue: flower.hue - 360.,
                ..flower
            };
            let bloom = wrapped.bloom(1.1, -0.5, alpha);
            let p = bloom.petal(3, 5, true);
            assert_eq!(bloom.opacity, alpha.clamp(0., 1.));
            assert_eq!(p.hue, reference.hue);
            assert_eq!(p.rim[3].x, reference.rim[3].x);
            assert_eq!(p.rim[3].y, reference.rim[3].y);
            let a = white().opacity(bloom.opacity);
            let b = hsla(0.5, 0.65, 0.8, bloom.opacity);
            let gradient = shade(&p.rim, p.rim[0], p.rim[3], a, b);
            assert_eq!(gradient.is_transparent(), alpha <= 0.);
            assert_eq!(shade(&p.rim, p.ridge, p.ridge, a, b), Background::from(a));
        }
    }
}
