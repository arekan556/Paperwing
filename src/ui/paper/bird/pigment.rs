//! Two-sided lighting and ink in the coordinates of the unfolded sheet.

use super::sheet::{self, FACES, MATERIALS, View, smooth};

#[rustfmt::skip]
const PALETTE: [[f32; 6]; MATERIALS] = [
    [22., 85., 238., 105., 213., 255.], [5., 45., 187., 33., 126., 255.],
    [10., 68., 227., 61., 155., 255.], [0., 44., 164., 18., 92., 225.],
    [8., 79., 239., 119., 226., 255.], [14., 62., 194., 31., 129., 253.],
    [12., 66., 210., 67., 159., 255.], [24., 97., 228., 107., 198., 255.],
    [14., 77., 224., 80., 188., 255.], [6., 62., 200., 43., 123., 235.],
    [18., 74., 219., 70., 157., 253.], [7., 50., 205., 10., 164., 253.],
    [19., 102., 242., 63., 170., 255.],
];

struct Face {
    bias: f64,
    light: f32,
    shade: f32,
    wing: f32,
}

impl Face {
    fn new(view: &View, id: usize, front_layer: f64, sharp: f32) -> Self {
        let ids = FACES[id];
        let (mut nx, mut ny, mut nz) = (0.0, 0.0, 0.0);
        let mut a = view.vertices[ids[ids.len() - 1]];
        for &i in ids {
            let b = view.vertices[i];
            nx += a[1] * b[2] - a[2] * b[1];
            ny += a[2] * b[0] - a[0] * b[2];
            nz += a[0] * b[1] - a[1] * b[0];
            a = b;
        }
        let length = (nx * nx + ny * ny + nz * nz).sqrt().max(f64::EPSILON);
        let sign = if nz > 0.0 { 1.0 } else { -1.0 };
        let light = ((-nx * 0.57 - ny * 0.55 + nz * 0.58) * sign / length).clamp(-1.0, 1.0) as f32;
        let flat = (nz.abs() / length) as f32;

        // Break a depth tie between coincident layers after a complete turn.
        const ORDER: [u8; MATERIALS] = [7, 2, 8, 9, 10, 1, 0, 11, 1, 1, 4, 2, 5];
        let material = id % MATERIALS;
        let facing = sheet::side(id) * view.near;
        let side = if facing >= 0.0 { 90 } else { 0 };
        let layer = if sheet::layer(id) == front_layer {
            19
        } else {
            0
        };
        let bias = f64::from(side + layer + ORDER[material]) * 0.000002;

        let near = (0.5 + 0.87 * facing).clamp(0.0, 1.0) as f32;
        let shadow = if matches!(material, 4 | 7) {
            0.24 * (1.0 - near)
        } else {
            0.0
        };
        let shade =
            ((light - 0.57) * 0.18 + 0.20 * (1.0 - flat) * sharp - shadow).clamp(-0.28, 0.18);
        Self {
            bias,
            light,
            shade,
            wing: 0.16 + 0.84 * near,
        }
    }
}

pub(super) struct Paint {
    faces: [Face; FACES.len()],
    tint: f32,
    ink: f32,
    sharp: f32,
    crease: f32,
}

impl Paint {
    pub fn new(view: &View, fold: f64) -> Self {
        let front_layer = if fold < 0.37 { -1.0 } else { 1.0 };
        let sharp = smooth(0.055, 0.25, fold) as f32;
        Self {
            faces: std::array::from_fn(|id| Face::new(view, id, front_layer, sharp)),
            tint: smooth(0.145, 0.67, fold) as f32,
            ink: 1.0 - smooth(0.015, 0.122, fold) as f32,
            sharp,
            crease: 0.08 + 0.26 * smooth(0.53, 0.85, fold) as f32,
        }
    }

    pub fn bias(&self, id: usize) -> f64 {
        self.faces[id].bias
    }

    pub fn no_ink(&self) -> bool {
        self.ink == 0.0
    }

    pub fn color(&self, id: usize, u: f32, v: f32, edge: bool, crease: bool) -> [f32; 3] {
        let face = &self.faces[id];
        let m = id % MATERIALS;
        let r = u.abs().max(v.abs());
        let d = u.abs().min(v.abs());
        let weight = match m {
            4 | 7 => {
                let w = ((r - 0.39) * 1.58 + 0.56 * d) * face.wing;
                if m == 7 { 1.02 - w } else { w }
            }
            0 | 1 => (0.36 - r) * 2.2 + d * 0.84,
            11 => (r - 0.56) * 2.2,
            10 | 12 => (r - 0.37) * 1.62 + d * 0.18,
            _ => (0.59 - r) * 1.75 + d * 0.54,
        };
        let weight = (weight + 0.13 * face.light).clamp(0.0, 1.0);
        let mut gleam = if edge {
            0.81
        } else if crease {
            self.sharp * (self.crease + 0.09 * weight)
        } else {
            0.0
        };

        // The two strokes belong to the letter. Their UVs turn with the paper.
        let [r0, g0, b0, r1, g1, b1] = PALETTE[m];
        let mut red = r0 + (r1 - r0) * weight;
        let mut green = g0 + (g1 - g0) * weight;
        let mut blue = b0 + (b1 - b0) * weight;
        if self.tint < 1.0 {
            let a = 0.5 - 0.5 * (u + v);
            let b = 0.5 + 0.5 * (u - v);
            let curve = (0.78 * b + 0.22 * a).clamp(0.0, 1.0);
            if a > 0.145
                && ((a < 0.79 && (b - 0.285).abs() < 0.022)
                    || (a < 0.6 && (b - 0.451).abs() < 0.022))
            {
                gleam = gleam.max(self.ink);
            }
            let paper = 1.0 - self.tint;
            let shade = if v < 0.0 {
                paper * (1.0 - 0.21 * self.sharp)
            } else {
                paper
            };
            red = shade * (206.0 - 138.0 * curve) + self.tint * red;
            green = shade * (242.0 - 81.0 * curve) + self.tint * green;
            blue = paper * 255.0 + self.tint * blue;
        }
        let channel = |c: f32, light: f32, white: f32| {
            let lit = c + light * face.shade;
            (lit + (white - lit) * gleam).clamp(0.0, 255.0)
        };
        [
            channel(blue, 72.0, 255.0),
            channel(green, 123.0, 254.0),
            channel(red, 128.0, 242.0),
        ]
    }
}
