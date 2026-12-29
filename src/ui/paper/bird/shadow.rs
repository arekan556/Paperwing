//! Soft blue shadow under the resolved paper silhouette.

#[derive(Default)]
pub(super) struct Shadow {
    mask: Vec<f32>,
    temporary: Vec<f32>,
}

impl Shadow {
    pub fn apply(&mut self, bgra: &mut [u8], size: usize, width: f64) {
        // The shadow's blur radius grows with the sprite. Half resolution
        // preserves the penumbra and reduces the six filter passes by 4x.
        let dim = size.div_ceil(2) + 1;
        self.mask.clear();
        self.mask.resize(dim * dim, 0.0);
        for (y, row) in bgra.chunks_exact(size * 4).enumerate() {
            let dest = &mut self.mask[(y / 2) * dim..];
            let (pairs, last) = row.as_chunks::<8>();
            for (v, p) in dest.iter_mut().zip(pairs) {
                *v += (0.29 / 4.0) * f32::from(u16::from(p[3]) + u16::from(p[7]));
            }
            if !last.is_empty() {
                dest[pairs.len()] += (0.29 / 4.0) * f32::from(last[3]);
            }
        }
        self.temporary.resize(self.mask.len(), 0.0);

        // Three box filters with variance matched to the original blur.
        let variance = (width * 0.121 * 0.25).powi(2);
        let r = ((1.0 + 4.0 * variance).sqrt() * 0.5 - 0.5).floor();
        let wider = (3.0 * (variance - r * (r + 1.0)) / (2.0 * (r + 1.0))).round() as usize;
        for pass in 0..3 {
            let radius = r as usize + usize::from(pass < wider);
            if radius > 0 {
                blur(&self.mask, &mut self.temporary, dim, radius);
                blur(&self.temporary, &mut self.mask, dim, radius);
            }
        }

        let offset = |d: f64| {
            let start = (d + 0.5).ceil();
            (start as usize, ((start - d - 0.5) * 0.5) as f32)
        };
        let (dx, ux) = offset(width * 0.022);
        let (dy, uy) = offset(width * 0.076);
        for (y, row) in bgra.chunks_exact_mut(size * 4).skip(dy).enumerate() {
            let top = (y / 2) * dim;
            let bottom = top + dim;
            let fy = uy + (y % 2) as f32 * 0.5;
            let row = &mut row[dx * 4..];
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if pixel[3] == 255 {
                    continue;
                }
                let left = x / 2;
                let fx = ux + (x % 2) as f32 * 0.5;
                let a = self.mask[top + left] * (1.0 - fx) + self.mask[top + left + 1] * fx;
                let b = self.mask[bottom + left] * (1.0 - fx) + self.mask[bottom + left + 1] * fx;
                let alpha = f32::from(pixel[3]);
                let behind = (a + (b - a) * fy) * (1.0 - alpha / 255.0);
                if behind < 0.5 {
                    continue;
                }
                if pixel[3] == 0 {
                    *pixel = [151, 51, 0, (behind + 0.5) as u8];
                    continue;
                }
                let total = alpha + behind;
                for (c, ink) in [151.0, 51.0, 0.0].into_iter().enumerate() {
                    pixel[c] = ((f32::from(pixel[c]) * alpha + ink * behind) / total + 0.5) as u8;
                }
                pixel[3] = (total + 0.5) as u8;
            }
        }
    }
}

// Transpose while filtering, so the second pass runs along the other axis.
fn blur(source: &[f32], dest: &mut [f32], size: usize, radius: usize) {
    let norm = 1.0 / (2 * radius + 1) as f32;
    for (y, row) in source.chunks_exact(size).enumerate() {
        let mut sum = row[..radius].iter().sum::<f32>();
        for x in 0..size {
            if x + radius < size {
                sum += row[x + radius];
            }
            if x > radius {
                sum -= row[x - radius - 1];
            }
            dest[x * size + y] = sum * norm;
        }
    }
}
