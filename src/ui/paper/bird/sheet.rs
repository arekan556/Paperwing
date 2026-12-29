//! One diamond-shaped sheet in material coordinates. The four quadrants
//! refer to the same vertices on each crease, even during a wing stroke.
use std::f64::consts::PI;
use std::sync::OnceLock;

pub(super) type Point = [f64; 3];
type Points = [Point; UV.len()];

#[rustfmt::skip]
pub(super) const UV: [[f64; 2]; 47] = [
    [0.225, 0.0], [0.5, 0.0], [0.25, 0.25],
    [0.0501402317116, 0.0501402317116], [0.0, 0.0], [0.564, 0.25],
    [0.5646137613431, 0.0], [1.0, 0.0], [0.75, 0.25],
    [0.5, 0.5], [0.5644555201167, 0.4355444798833], [0.0, 0.225],
    [0.0, 0.5], [0.25, 0.75], [0.2036652387671, 0.7963347612329],
    [0.0, 1.0], [0.0501402317116, -0.0501402317116], [0.25, -0.25],
    [0.564, -0.25], [0.75, -0.25], [0.5, -0.5],
    [0.5644555201167, -0.4355444798833], [0.0, -0.225], [0.0, -0.5],
    [0.2036652387671, -0.7963347612329], [0.25, -0.75], [0.0, -1.0],
    [-0.225, 0.0], [-0.0501402317116, 0.0501402317116], [-0.25, 0.25],
    [-0.5, 0.0], [-0.564, 0.25], [-0.5646137613431, 0.0],
    [-0.75, 0.25], [-1.0, 0.0], [-0.5, 0.5],
    [-0.5644555201167, 0.4355444798833], [-0.2036652387671, 0.7963347612329], [-0.25, 0.75],
    [-0.25, -0.25], [-0.0501402317116, -0.0501402317116], [-0.564, -0.25],
    [-0.75, -0.25], [-0.5, -0.5], [-0.5644555201167, -0.4355444798833],
    [-0.25, -0.75], [-0.2036652387671, -0.7963347612329],
];

// Each quadrant has the same face order. The first eight form a wing,
// with the pinion and brace (4, 7) rotating together on the last crease.
pub(super) const MATERIALS: usize = 13;

#[rustfmt::skip]
pub(super) const FACES: [&[usize]; 52] = [
    &[0, 1, 2, 3], &[0, 3, 4], &[5, 2, 1], &[6, 5, 1],
    &[6, 7, 8, 5], &[5, 9, 2], &[5, 10, 9], &[5, 8, 10],
    &[11, 3, 2, 12], &[11, 4, 3], &[12, 2, 13, 14], &[12, 14, 15],
    &[2, 9, 13],

    &[0, 16, 17, 1], &[0, 4, 16], &[1, 17, 18], &[6, 1, 18],
    &[6, 18, 19, 7], &[18, 17, 20], &[18, 20, 21], &[18, 21, 19],
    &[22, 23, 17, 16], &[22, 16, 4], &[24, 25, 17, 23], &[26, 24, 23],
    &[25, 20, 17],

    &[27, 28, 29, 30], &[27, 4, 28], &[30, 29, 31], &[32, 30, 31],
    &[32, 31, 33, 34], &[31, 29, 35], &[31, 35, 36], &[31, 36, 33],
    &[11, 12, 29, 28], &[11, 28, 4], &[37, 38, 29, 12], &[15, 37, 12],
    &[38, 35, 29],

    &[27, 30, 39, 40], &[27, 40, 4], &[41, 39, 30], &[32, 41, 30],
    &[32, 34, 42, 41], &[41, 43, 39], &[41, 44, 43], &[41, 42, 44],
    &[22, 40, 39, 23], &[22, 4, 40], &[23, 39, 45, 46], &[23, 46, 26],
    &[39, 43, 45],
];

pub(super) fn side(face: usize) -> f64 {
    if face < 2 * MATERIALS { 1.0 } else { -1.0 }
}

pub(super) fn layer(face: usize) -> f64 {
    if (face / MATERIALS).is_multiple_of(2) {
        1.0
    } else {
        -1.0
    }
}

struct Arc {
    vertex: usize,
    start: Point,
    radius: Point,
}

struct Crease {
    start: f64,
    end: f64,
    arcs: Vec<Arc>,
    tip: Option<f64>,
}

#[derive(Clone, Copy)]
enum Panel {
    Sheet,
    Body,
    Wing(f64),
    Tip(f64),
}

impl Panel {
    fn includes(self, face: usize) -> bool {
        let material = face % MATERIALS;
        match self {
            Self::Sheet => true,
            Self::Body => material >= 8,
            Self::Wing(s) => side(face) == s && material < 8,
            Self::Tip(s) => side(face) == s && matches!(material, 4 | 7),
        }
    }
}

fn paper() -> Points {
    UV.map(|[u, v]| [-v, 0.0, -u])
}

// At the end of a half-turn the sheet is flat again. Reflect each moving
// vertex to locate the next crease, retaining its radius for in-between poses.
fn creases() -> Vec<Crease> {
    let mut flat = paper();
    let mut turns = Vec::new();
    let mut crease = |[start, end]: [f64; 2],
                      [cx, cz]: [f64; 2],
                      [nx, nz]: [f64; 2],
                      sign: f64,
                      panel: Panel| {
        let length = nx.hypot(nz);
        let (nx, nz) = (nx / length, nz / length);
        let mut moving = [false; UV.len()];
        for (id, face) in FACES.iter().enumerate() {
            if panel.includes(id) {
                for &i in *face {
                    moving[i] = true;
                }
            }
        }
        let mut arcs = Vec::new();
        for (vertex, p) in flat.iter_mut().enumerate() {
            let [x, _, z] = *p;
            let d = (x - cx) * nx + (z - cz) * nz;
            if !moving[vertex] || d <= 1e-9 {
                continue;
            }
            let (dx, dz) = (nx * d, nz * d);
            arcs.push(Arc {
                vertex,
                start: *p,
                radius: [dx, sign * d, dz],
            });
            *p = [x - 2.0 * dx, 0.0, z - 2.0 * dz];
        }
        turns.push(Crease {
            start,
            end,
            arcs,
            tip: if let Panel::Tip(s) = panel {
                Some(s)
            } else {
                None
            },
        });
    };

    // Double the corners, tuck the sides and close the book.
    crease([0.0, 0.19], [0.0, 0.0], [1.0, 0.0], 1.0, Panel::Sheet);
    crease([0.19, 0.37], [0.0, 0.0], [1.0, -1.0], 1.0, Panel::Sheet);
    crease([0.21, 0.39], [0.0, 0.0], [1.0, 1.0], 1.0, Panel::Sheet);
    for s in [1.0, -1.0] {
        crease([0.39, 0.49], [0.0, -0.25 * s], [0.0, -s], 1.0, Panel::Sheet);
    }
    crease([0.49, 0.61], [0.0, 0.0], [0.0, 1.0], -1.0, Panel::Sheet);

    // The wings clear the tail before it turns down.
    let beak = 16.0_f64.to_radians();
    crease(
        [0.61, 0.72],
        [-0.225, 0.0],
        [beak.sin(), beak.cos()],
        1.0,
        Panel::Sheet,
    );
    for s in [1.0, -1.0] {
        crease([0.63, 0.77], [-0.5, 0.0], [-1.0, -1.0], s, Panel::Wing(s));
    }
    let tail = 34.5_f64.to_radians();
    crease(
        [0.77, 0.88],
        [-0.5, 0.0],
        [-tail.sin(), tail.cos()],
        1.0,
        Panel::Body,
    );
    let phi = (0.064_f64 / 0.25).atan();
    let theta = phi + 14.5_f64.to_radians();
    for s in [1.0, -1.0] {
        crease(
            [0.77, 0.88],
            [-0.25, 0.064],
            [-phi.sin(), phi.cos()],
            s,
            Panel::Wing(s),
        );
    }
    for s in [1.0, -1.0] {
        crease(
            [0.88, 1.0],
            [-0.25, 0.064],
            [theta.sin(), -theta.cos()],
            s,
            Panel::Tip(s),
        );
    }
    turns
}

pub(super) fn smooth(start: f64, end: f64, value: f64) -> f64 {
    let t = ((value - start) / (end - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn pose(fold: f64, opening: f64, twist: f64) -> Points {
    static TURNS: OnceLock<Vec<Crease>> = OnceLock::new();
    let mut points = paper();
    for turn in TURNS.get_or_init(creases) {
        if fold <= turn.start {
            break;
        }
        let limit = turn
            .tip
            .map_or(PI, |s| PI - (opening + s * twist).to_radians());
        let angle = limit * smooth(turn.start, turn.end, fold);
        let (sin, cos) = if angle == PI {
            (0.0, -1.0)
        } else {
            angle.sin_cos()
        };
        for arc in &turn.arcs {
            let [x, _, z] = arc.start;
            let [dx, dy, dz] = arc.radius;
            points[arc.vertex] = [x + (cos - 1.0) * dx, sin * dy, z + (cos - 1.0) * dz];
        }
    }
    points
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

pub(super) struct View {
    pub vertices: Points,
    pub center: Point,
    pub near: f64,
}

fn project(fold: f64, heading: f64, bank: f64, opening: f64) -> View {
    let flight = smooth(0.96, 1.0, fold);
    let (dip, forward) = heading.sin_cos();
    let arc = (PI * fold).sin();
    let yaw = mix(
        (19.0 * arc + 31.0 * smooth(0.19, 0.95, fold)).to_radians(),
        0.602_f64.atan2(forward),
        flight,
    );
    let elevation = mix(
        (13.0 * arc * (2.0 * PI * fold).sin() + smooth(0.79, 0.98, fold)).to_radians(),
        0.017 + 0.55 * dip + 0.79 * dip.powi(5),
        flight,
    );
    let (v, u) = yaw.sin_cos();
    let (f, e) = elevation.sin_cos();
    let axis = (v * f).atan2(u);
    let (s, c) = (heading - axis).sin_cos();
    let tilt = mix(
        0.625 * (1.0 - smooth(0.012, 0.43, fold)) + 0.059 * smooth(0.56, 0.97, fold),
        0.059 * forward + s.atan2(c) * 0.83 + bank * 0.164,
        flight,
    );
    let (b, a) = tilt.sin_cos();
    let screen = |[x, y, z]: Point| {
        let x0 = x * u - y * v;
        let depth = x * v + y * u;
        let y0 = f * depth - e * z;
        [a * x0 - b * y0, b * x0 + a * y0, e * depth + f * z]
    };
    let twist = (bank * 6.0).clamp(-6.0, 6.0);
    let vertices = pose(fold, opening, twist).map(screen);
    let [cx, cy, _] = screen([-0.422, 0.0, -0.083]);
    View {
        vertices,
        center: [cx, cy, 1.315],
        near: u,
    }
}

const STEPS: usize = 120;

// Filter the moving bounds before takeoff so switching the highest corner
// never causes a jump. In flight the camera locks onto the body pivot.
fn camera() -> [Point; STEPS + 1] {
    let measures: [Point; STEPS + 1] = std::array::from_fn(|i| {
        let view = project(i as f64 / STEPS as f64, 0.0, 0.0, 30.0);
        let (mut left, mut right, mut top, mut bottom) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for [x, y, _] in view.vertices {
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
        }
        [
            (left + right) * 0.5,
            (top + bottom) * 0.5,
            (0.96 / (right - left).max(bottom - top)).min(1.6),
        ]
    });
    std::array::from_fn(|i| {
        let mut total = [0.0; 3];
        let mut weight = 0.0;
        for d in -6_isize..=6 {
            let m = measures[i.saturating_add_signed(d).min(STEPS)];
            let g = (-(d * d) as f64 / 13.0).exp();
            for j in 0..3 {
                total[j] += m[j] * g;
            }
            weight += g;
        }
        total.map(|x| x / weight)
    })
}

pub(super) fn view(fold: f64, heading: f64, bank: f64, opening: f64) -> View {
    static CAMERA: OnceLock<[Point; STEPS + 1]> = OnceLock::new();
    let mut view = project(fold, heading, bank, opening);
    if fold < 1.0 {
        let frames = CAMERA.get_or_init(camera);
        let slot = fold * STEPS as f64;
        let cell = (slot as usize).min(STEPS - 1);
        let focus = smooth(0.89, 1.0, fold);
        for (j, target) in view.center.iter_mut().enumerate() {
            let center = mix(frames[cell][j], frames[cell + 1][j], slot - cell as f64);
            *target = mix(center, *target, focus);
        }
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creases_preserve_every_face_edge_and_diagonal() {
        for frame in 0..=500 {
            let fold = f64::from(frame) / 500.0;
            let angle = f64::from(frame) * 0.27;
            let points = pose(fold, 60.0 + 46.0 * angle.sin(), 6.0 * angle.cos());
            for face in FACES {
                for (i, &a) in face.iter().enumerate() {
                    for &b in &face[..i] {
                        let [x, y, z] = points[a];
                        let [u, v, w] = points[b];
                        let length = (x - u).hypot(y - v).hypot(z - w);
                        let flat = (UV[a][0] - UV[b][0]).hypot(UV[a][1] - UV[b][1]);
                        assert!((length - flat).abs() < 1e-9, "fold {fold}, edge {a} to {b}");
                    }
                }
            }
        }
    }

    #[test]
    fn letter_folds_flat_before_the_wings_open() {
        assert_eq!(pose(0.0, 30.0, 0.0), paper());
        for ([x, y, z], [u, v]) in pose(0.61, 30.0, 0.0).into_iter().zip(UV) {
            let r = u.abs().max(v.abs());
            let d = u.abs().min(v.abs());
            assert!((x + r).abs() < 1e-9 && y == 0.0);
            assert!((z + d.min(0.5 - d)).abs() < 1e-9);
        }
    }
}
