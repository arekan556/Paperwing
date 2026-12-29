//! Keep one sheet between paints. Upload its successor before retiring it
//! so a texture containing only the bird can survive an entire flight.
use super::*;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Sprite {
    renderer: bird::Renderer,
    last: Option<(Raster, Arc<RenderImage>)>,
}

// The largest launch pose at 150% DPI. Bound the CPU supersampling work
// and upload size independently of the bird's on-screen dimensions.
const MAX_SIDE: u32 = 280;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Raster {
    pixels: u32,
    fold: f32,
    heading: f32,
    bank: f32,
    opening: f32,
    opacity: f32,
    mask: Option<(Rect, Rect)>,
}

impl Raster {
    fn for_pose(p: &Pose, scale: f32, pocket: Option<Rect>) -> (Self, Rect) {
        let side = px(p.width * 1.6);
        let center = point(px(p.center[0]), px(p.center[1]));
        let bounds = Bounds::centered_at(center, size(side, side));
        let pixels = (f32::from(side) * scale).round().clamp(1., MAX_SIDE as f32) as u32;
        // Translation alone can reuse the same raster, except while the
        // sheet slides behind the envelope's front fold.
        let mask = pocket
            .filter(|_| p.fold < 0.4)
            .map(|pocket| (bounds, pocket));
        let raster = Self {
            pixels,
            fold: p.fold,
            heading: p.heading,
            bank: p.bank,
            opening: p.opening,
            opacity: p.opacity,
            mask,
        };
        (raster, bounds)
    }
}

// Vertices of the pocket opening in the 104 x 104 paper-pocket.svg frame.
// The sheet rises from behind the front fold, never covering the lip.
fn lip(x: f32) -> f32 {
    const EDGE: [[f32; 2]; 6] = [
        [1.1, 57.8],
        [32.7, 54.8],
        [43.4, 67.5],
        [68.4, 64.6],
        [77.7, 50.],
        [102.8, 46.5],
    ];
    for pair in EDGE.windows(2) {
        let [[l, top], [r, bottom]] = [pair[0], pair[1]];
        if (l..=r).contains(&x) {
            return top + (bottom - top) * (x - l) / (r - l);
        }
    }
    f32::INFINITY
}

fn mask_pocket(data: &mut [u8], n: usize, b: Rect, pocket: Rect) {
    if pocket.size.width <= px(0.)
        || pocket.size.height <= px(0.)
        || b.bottom() < pocket.top() + pocket.size.height * 0.44
    {
        return;
    }
    let scale = b.size.width / pocket.size.width * 104. / n as f32;
    let dx = (b.left() - pocket.left()) / pocket.size.width * 104.;
    let dy = (b.top() - pocket.top()) / pocket.size.height * 104.;
    for i in 0..n {
        let y = (lip(dx + (i as f32 + 0.5) * scale) - dy) / scale;
        let start = (y.max(0.) as usize).min(n);
        for j in start..n {
            let a = &mut data[(j * n + i) * 4 + 3];
            *a = (*a as f32 * (y - j as f32).clamp(0., 1.)) as u8;
        }
    }
}

impl Sprite {
    pub(super) fn paint(&mut self, w: &mut Window, pose: Option<&Pose>, pocket: Option<Rect>) {
        let Some(p) = pose.filter(|p| p.opacity > 0.) else {
            if let Some((_, old)) = self.last.take() {
                let _ = w.drop_image(old);
            }
            return;
        };
        let (raster, bounds) = Raster::for_pose(p, w.scale_factor(), pocket);
        let n = raster.pixels;
        let paint = |w: &mut Window, image: &Arc<RenderImage>| {
            // Clip one transparent texel to stop linear filtering from
            // sampling an adjacent atlas tile at fractional coordinates.
            let mask = ContentMask {
                bounds: bounds.inset(bounds.size.width / n as f32),
            };
            w.with_content_mask(Some(mask), |w| {
                w.paint_image_subpixel(bounds, Corners::default(), image.clone(), 0, false)
            })
        };
        if let Some((cached, image)) = &self.last
            && *cached == raster
        {
            let _ = paint(w, image);
            return;
        }

        let mut data = self.renderer.draw(n, p.fold, p.heading, p.bank, p.opening);
        if let Some((b, pocket)) = raster.mask {
            mask_pocket(&mut data, n as usize, b, pocket);
        }
        if p.opacity < 1. {
            for a in data.iter_mut().skip(3).step_by(4) {
                *a = (*a as f32 * p.opacity) as u8;
            }
        }
        let Some(buffer) = image::RgbaImage::from_raw(n, n, data) else {
            return;
        };
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if paint(w, &image).is_ok()
            && let Some((_, old)) = self.last.replace((raster, image))
        {
            let _ = w.drop_image(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, MAX_SIDE, Raster, flight, mask_pocket, point, px, size};

    #[test]
    fn raster_limit_preserves_size_and_fractional_center() {
        let mut p = flight::delivery([600., 300.], [45., 125.], 0.7).unwrap();
        p.width = 116.;
        p.center = [412.25, 198.75];
        let (standard, bounds) = Raster::for_pose(&p, 1.25, None);
        let (dense, other) = Raster::for_pose(&p, 3., None);
        assert_eq!(standard.pixels, 232);
        assert_eq!(dense.pixels, MAX_SIDE);
        assert_eq!(bounds, other);
        assert_eq!(bounds.center(), point(px(412.25), px(198.75)));
        assert_eq!(bounds.size.width, px(116. * 1.6));
    }

    #[test]
    fn only_pixel_changes_invalidate_the_cached_sheet() {
        let b = Bounds::new(point(px(50.), px(10.)), size(px(104.), px(104.)));
        let mut p = flight::delivery([600., 300.], [45., 125.], 0.7).unwrap();
        let key = |p: &super::Pose| Raster::for_pose(p, 1.25, Some(b)).0;
        let original = key(&p);
        p.center[0] += 0.25;
        p.animate = !p.animate;
        assert_eq!(key(&p), original);
        p.opening += 0.01;
        assert_ne!(key(&p), original);
        p.fold = 0.1;
        let masked = key(&p);
        p.center[0] += 0.25;
        assert_ne!(key(&p), masked);
    }

    #[test]
    fn sheet_is_inside_the_fold_at_multiple_scales() {
        let b = Bounds::new(point(px(50.), px(10.)), size(px(104.), px(104.)));
        for n in [104, 130, 208] {
            let mut bgra = vec![255; n * n * 4];
            mask_pocket(&mut bgra, n, b, b);
            let alpha = |x: usize, y: usize| bgra[((y * n / 104) * n + x * n / 104) * 4 + 3];
            assert_eq!(alpha(50, 63), 255);
            assert_eq!(alpha(50, 72), 0);
            assert_eq!(alpha(80, 53), 0);
            assert_eq!(alpha(23, 52), 255);
            assert_eq!(alpha(23, 59), 0);
        }
    }
}
