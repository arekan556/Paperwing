//! CPU renderer for the small paper bird. The caller owns timing and motion.
//! A pose is a pure function of its inputs, including on the return flight.

#[path = "bird/pigment.rs"]
mod pigment;
#[path = "bird/shadow.rs"]
mod shadow;
#[path = "bird/sheet.rs"]
mod sheet;

use pigment::Paint;
use sheet::{FACES, Point, UV};

const EMPTY: u8 = u8::MAX;
const SAMPLES: usize = 2;

#[derive(Clone, Copy)]
struct Sample {
    depth: f32,
    u: f32,
    v: f32,
    face: u8,
}

impl Sample {
    const CLEAR: Self = Self {
        depth: f32::NEG_INFINITY,
        u: 0.0,
        v: 0.0,
        face: EMPTY,
    };
}

#[derive(Default)]
pub(crate) struct Renderer {
    surface: Vec<Sample>,
    stride: usize,
    shadow: shadow::Shadow,
}

impl Renderer {
    /// Returns straight BGRA8 in a square of 1.6 times the design width.
    /// Heading and bank are in radians, opening in degrees. The physical
    /// sprite is limited to 1024 px per side. Invalid sizes return no image.
    pub(crate) fn draw(
        &mut self,
        pixels: u32,
        fold: f32,
        heading: f32,
        bank: f32,
        opening: f32,
    ) -> Vec<u8> {
        if !(1..=1024).contains(&pixels) {
            return Vec::new();
        }
        let size = pixels as usize;
        let width = f64::from(pixels) / 1.6;
        let finite = |v: f32, fallback: f64| {
            if v.is_finite() {
                f64::from(v)
            } else {
                fallback
            }
        };
        let fold = finite(fold, 0.0).clamp(0.0, 1.0);
        let view = sheet::view(
            fold,
            finite(heading, 0.0),
            finite(bank, 0.0),
            finite(opening, 30.0),
        );
        let paint = Paint::new(&view, fold);
        let [cx, cy, zoom] = view.center;
        let scale = width * zoom;
        let center = 0.5 * f64::from(pixels);
        let mut points = view.vertices;
        let (mut left, mut top, mut right, mut bottom) = (size, size, 0, 0);
        for [x, y, _] in &mut points {
            *x = center + (*x - cx) * scale;
            *y = center + (*y - cy) * scale;
            left = left.min(*x as usize);
            top = top.min(*y as usize);
            right = right.max(x.ceil() as usize).min(size);
            bottom = bottom.max(y.ceil() as usize).min(size);
        }
        let mut bgra = vec![0; size * size * 4];
        if left >= right || top >= bottom {
            return bgra;
        }

        // Only supersample the occupied rectangle. A one-sample clear border
        // permits four-neighbour silhouette and crease tests at the edges.
        self.stride = (right - left) * SAMPLES + 2;
        let rows = (bottom - top) * SAMPLES + 2;
        self.surface.clear();
        self.surface.resize(self.stride * rows, Sample::CLEAR);
        for [x, y, _] in &mut points {
            *x = (*x - left as f64) * SAMPLES as f64 + 1.0;
            *y = (*y - top as f64) * SAMPLES as f64 + 1.0;
        }
        for (id, face) in FACES.iter().enumerate() {
            for edge in face[1..].windows(2) {
                let ids = [face[0], edge[0], edge[1]];
                self.triangle(&points, ids, id as u8, paint.bias(id));
            }
        }
        for y in top..bottom {
            let offset = 4 * (y * size + left);
            let row = &mut bgra[offset..offset + 4 * (right - left)];
            let start = ((y - top) * SAMPLES + 1) * self.stride + 1;
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                self.resolve(start + x * SAMPLES, &paint, pixel);
            }
        }
        self.shadow.apply(&mut bgra, size, width);
        bgra
    }

    fn triangle(&mut self, points: &[Point], ids: [usize; 3], face: u8, bias: f64) {
        let [[ax, ay, az], [bx, by, bz], [cx, cy, cz]] = ids.map(|i| points[i]);
        let det = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy);
        if det.abs() < 3e-7 {
            return;
        }
        let stride = self.stride;
        let height = self.surface.len() / stride;
        let y0 = (ay.min(by).min(cy) as usize).max(1);
        let y1 = (ay.max(by).max(cy).ceil() as usize).min(height - 1);
        let [[u0, v0], [u1, v1], [u2, v2]] = ids.map(|i| UV[i]);
        let (rx, ry, tx, ty) = (
            (by - cy) / det,
            (cx - bx) / det,
            (cy - ay) / det,
            (ax - cx) / det,
        );
        let dx = 0.5 - cx;
        for y in y0..y1 {
            let dy = y as f64 + 0.5 - cy;
            let (r0, t0) = (rx * dx + ry * dy, tx * dx + ty * dy);
            // Clip the row against all three barycentric half planes before
            // iterating samples. Wings often project to long, thin triangles.
            let (mut lo, mut hi) = (1.0_f64, (stride - 2) as f64);
            for (at_zero, slope) in [(r0, rx), (t0, tx), (1.0 - r0 - t0, -rx - tx)] {
                if slope > 0.0 {
                    lo = lo.max((-1e-7 - at_zero) / slope);
                } else if slope < 0.0 {
                    hi = hi.min((-1e-7 - at_zero) / slope);
                } else if at_zero < -1e-7 {
                    hi = 0.0;
                }
            }
            let x0 = lo.ceil() as usize;
            let x1 = hi as usize + 1;
            if x0 >= x1 {
                continue;
            }
            let (mut r, mut t) = (r0 + rx * x0 as f64, t0 + tx * x0 as f64);
            let row = y * stride;
            for sample in &mut self.surface[row + x0..row + x1] {
                let z = (az - cz) * r + (bz - cz) * t + (cz + bias);
                if z > f64::from(sample.depth) {
                    *sample = Sample {
                        depth: z as f32,
                        u: (u2 + r * (u0 - u2) + t * (u1 - u2)) as f32,
                        v: (v2 + r * (v0 - v2) + t * (v1 - v2)) as f32,
                        face,
                    };
                }
                r += rx;
                t += tx;
            }
        }
    }

    fn resolve(&self, start: usize, paint: &Paint, pixel: &mut [u8; 4]) {
        let s = &self.surface;
        let i = start;
        let j = start + self.stride;
        let face = s[i].face;
        // In a 2x2 block wholly inside one face, sample the gradient at
        // the centre. Ink, creases and silhouettes retain per-sample shading.
        if [s[i + 1].face, s[j].face, s[j + 1].face] == [face; 3] {
            if face == EMPTY {
                return;
            }
            if paint.no_ink()
                && [
                    s[i - 1].face,
                    s[i + 2].face,
                    s[j - 1].face,
                    s[j + 2].face,
                    s[i - self.stride].face,
                    s[i - self.stride + 1].face,
                    s[j + self.stride].face,
                    s[j + self.stride + 1].face,
                ] == [face; 8]
            {
                let u = (s[i].u + s[j + 1].u) * 0.5;
                let v = (s[i].v + s[j + 1].v) * 0.5;
                let [b, g, r] = paint
                    .color(usize::from(face), u, v, false, false)
                    .map(|c| (c + 0.5) as u8);
                *pixel = [b, g, r, 255];
                return;
            }
        }
        let mut sum = [0.0; 3];
        let mut count = 0_u16;
        for y in 0..SAMPLES {
            for x in 0..SAMPLES {
                let i = start + y * self.stride + x;
                let Sample { face, u, v, .. } = s[i];
                if face == EMPTY {
                    continue;
                }
                let neighbours = [
                    s[i - 1].face,
                    s[i + 1].face,
                    s[i - self.stride].face,
                    s[i + self.stride].face,
                ];
                let edge = neighbours.contains(&EMPTY);
                let crease = neighbours != [face; 4];
                let color = paint.color(usize::from(face), u, v, edge, crease);
                for c in 0..3 {
                    sum[c] += color[c];
                }
                count += 1;
            }
        }
        if count > 0 {
            // Empty samples affect alpha alone, keeping the thin tips blue.
            let coverage = (SAMPLES * SAMPLES) as u16;
            for c in 0..3 {
                pixel[c] = (sum[c] / f32::from(count) + 0.5) as u8;
            }
            pixel[3] = ((255 * count + coverage / 2) / coverage) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Renderer;

    #[test]
    fn bird_has_straight_bgra_and_transparent_margins() {
        let mut renderer = Renderer::default();
        let pixels = renderer.draw(160, 1.0, 0.0, 0.0, 30.0);
        assert_eq!(pixels.len(), 160 * 160 * 4);
        assert_eq!(&pixels[0..4], &[0; 4]);
        let mut opaque = 0;
        let mut antialiased = 0;
        for p in pixels.as_chunks::<4>().0 {
            if p[3] == 255 && p[0] > p[2] {
                opaque += 1;
            } else if (78..224).contains(&p[3]) && p[0] > p[3] {
                antialiased += 1;
            }
        }
        assert!(opaque > 2000);
        assert!(antialiased > 50);
    }

    #[test]
    fn different_poses_can_be_drawn_in_any_order() {
        let mut renderer = Renderer::default();
        let opening = renderer.draw(97, 0.755, 0.0, 0.0, 30.0);
        let landing = renderer.draw(97, 1.0, -1.7, 0.32, 75.0);
        assert_ne!(opening, landing);
        renderer.draw(33, 0.0, 0.0, 0.0, 30.0);
        assert_eq!(opening, renderer.draw(97, 0.755, 0.0, 0.0, 30.0));
        assert_eq!(landing, renderer.draw(97, 1.2, -1.7, 0.32, 75.0));
    }

    #[test]
    fn invalid_sizes_and_nonfinite_inputs_are_bounded() {
        let mut renderer = Renderer::default();
        for size in [0, 1025, u32::MAX] {
            assert!(renderer.draw(size, 1.0, 0.0, 0.0, 30.0).is_empty());
        }
        for size in [1, 2, 3, 65] {
            let pixels = renderer.draw(size, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN);
            assert_eq!(pixels.len(), (4 * size * size) as usize);
            assert_eq!(pixels, renderer.draw(size, 0.0, 0.0, 0.0, 30.0));
        }
    }
}
