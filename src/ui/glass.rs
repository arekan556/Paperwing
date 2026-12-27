//! One translucent lens under the four navigation labels. Paint it in the
//! original window coordinates so the specular edges stay subpixel smooth.
use super::*;

pub(super) const ROW_HEIGHT: f32 = 42.;
pub(super) const GAP: f32 = 5.;

pub(super) fn selection(index: f32, travel: f32, hover: f32, frost: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |mut bounds, (), window, _| {
            let stretch = (std::f32::consts::PI * travel).sin().max(0.);
            bounds.origin.y += px((ROW_HEIGHT + GAP) * index - 1.8 * stretch);
            bounds.size.height += px(3.6 * stretch);
            bounds.origin.x += px(0.9 * stretch);
            bounds.size.width -= px(1.8 * stretch);
            paint_lens(bounds, hover, stretch, window);
            if frost > 0. {
                window.paint_quad(
                    fill(bounds, tint(150., 0xf9fdffce, 0xe5f2ff99).opacity(frost))
                        .corner_radii(px(12.)),
                );
            }
        },
    )
    .absolute()
    .left_0()
    .right_0()
    .top_0()
    .h(px(ROW_HEIGHT))
}

pub(super) fn tint(angle: f32, a: u32, b: u32) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(rgba(a), 0.),
        linear_color_stop(rgba(b), 1.),
    )
}

// A continuous background is visible through controls and the list. Sheets
// use a denser frost so a URL behind an editor can never compete with its text.
pub(super) fn clear() -> Background {
    tint(160., 0xffffffda, 0xe6f2ff91)
}

pub(super) fn accent() -> Background {
    tint(156., 0x38a0fffa, 0x0852f5f7)
}

pub(super) fn pane(frost: f32) -> Background {
    linear_gradient(
        145.,
        linear_color_stop(
            Rgba {
                a: 0.81 + 0.10 * frost,
                ..rgb(WHITE)
            },
            0.,
        ),
        linear_color_stop(
            Rgba {
                a: 0.60 + 0.18 * frost,
                ..rgb(0xf2f9ff)
            },
            1.,
        ),
    )
}

/// 100% is the clear glass endpoint. At zero the sidebar receives the full
/// Gaussian filter. No swap-chain copy or blur pass is submitted at 100%.
pub(super) fn frost(percent: u8) -> f32 {
    f32::from(100u8.saturating_sub(percent)) / 100.
}

pub(super) fn backdrop(strength: f32, sigma: f32, radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if strength <= 0. {
                return;
            }
            #[cfg(windows)]
            window.paint_gaussian_backdrop(
                bounds,
                px(radius),
                px(sigma * strength),
                (strength * 4.).min(1.),
            );
            #[cfg(not(windows))]
            let _ = (window, bounds, sigma, radius);
        },
    )
    .absolute()
    .inset_0()
}

pub(super) fn sheet() -> Background {
    tint(144., 0xfdfefefc, 0xe3f1fff9)
}

pub(super) fn soft_shadow() -> Vec<BoxShadow> {
    vec![
        elevation(0x1b4f941c, 3., 8., -1.5),
        elevation(0x30619812, 1., 2., -0.6),
    ]
}

// The parent controls the tint, shadow and interaction. Paint only reflected
// light on its inner edge. No child layout, clipping mask or extra hitbox.
pub(super) fn rim(radius: f32, strength: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if bounds.size.width <= px(4.) || bounds.size.height <= px(4.) {
                return;
            }
            let unit = px(1. / window.scale_factor());
            let b = bounds.inset(unit * 0.65);
            let r = px(radius).min(b.size.height * 0.5).min(b.size.width * 0.5);
            let x0 = b.left();
            let x1 = b.right();
            let y0 = b.top();
            let y1 = b.bottom();
            let k = r * 0.552_284_8;
            let mut upper = PathBuilder::stroke(unit * 1.3);
            upper.move_to(point(x0, y0 + r));
            upper.cubic_bezier_to(
                point(x0 + r, y0),
                point(x0, y0 + r - k),
                point(x0 + r - k, y0),
            );
            upper.line_to(point(x1 - r, y0));
            upper.cubic_bezier_to(
                point(x1, y0 + r),
                point(x1 - r + k, y0),
                point(x1, y0 + r - k),
            );
            if let Ok(path) = upper.build() {
                window.paint_path(path, tint(103., 0xffffffff, 0xffffff5c).opacity(strength));
            }
            let mut lower = PathBuilder::stroke(unit);
            lower.move_to(point(x0, y1 - r));
            lower.cubic_bezier_to(
                point(x0 + r, y1),
                point(x0, y1 - r + k),
                point(x0 + r - k, y1),
            );
            lower.line_to(point(x1 - r, y1));
            lower.cubic_bezier_to(
                point(x1, y1 - r),
                point(x1 - r + k, y1),
                point(x1, y1 - r + k),
            );
            if let Ok(path) = lower.build() {
                window.paint_path(path, tint(84., 0x6dacf326, 0xffffffcf).opacity(strength));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn paint_lens(bounds: Bounds<Pixels>, hover: f32, stretch: f32, window: &mut Window) {
    let r = px(12.).min(bounds.size.height * 0.5);
    let lift = hover + stretch;
    let pixel = px(1. / window.scale_factor());
    window.paint_shadows(
        bounds,
        r.into(),
        &[
            elevation(0x105bba26, 4. + lift, 10. + 3. * lift, -1.),
            elevation(0x286db923, 1., 2.5, 0.),
        ],
    );

    // A cool, denser lower rim, a translucent center and a clear white lip.
    // The background remains visible underneath every layer.
    window.paint_quad(
        fill(bounds, tint(168., 0xd6f2ff68, 0x72baff76))
            .corner_radii(r)
            .border_widths(pixel)
            .border_color(rgba(0xffffffde)),
    );
    let body = bounds.inset(pixel);
    window.paint_quad(fill(body, tint(180., 0xffffffbb, 0xffffff05)).corner_radii(r - pixel));
    let center = bounds.inset(px(2.8));
    window.paint_quad(
        fill(center, tint(122. + 12. * lift, 0xd1f4ff36, 0xffffff79)).corner_radii(r - px(2.8)),
    );

    // These arcs follow the rounded outline instead of using a scaled bitmap.
    // The upper reflection and lower caustic move in opposite directions.
    for lower in [false, true] {
        let b = if lower {
            bounds.inset(px(1.65))
        } else {
            bounds.inset(px(0.9))
        };
        let l = b.left();
        let right = b.right();

        let radius = r - (b.top() - bounds.top());
        let k = radius * 0.552_284_8;
        let edge = if lower { b.bottom() } else { b.top() };
        let s = if lower { 1. } else { -1. };
        let y = edge - radius * s;
        let mut path = PathBuilder::stroke(px(if lower { 1.1 } else { 1.35 }));
        path.move_to(point(l, y));
        path.cubic_bezier_to(
            point(l + radius, edge),
            point(l, y + k * s),
            point(l + radius - k, edge),
        );
        path.line_to(point(right - radius, edge));
        path.cubic_bezier_to(
            point(right, y),
            point(right - radius + k, edge),
            point(right, y + k * s),
        );
        if let Ok(path) = path.build() {
            let angle = 85. + 22. * lift;
            window.paint_path(
                path,
                if lower {
                    tint(angle, 0x81bef634, 0xffffffec)
                } else {
                    tint(angle, 0xffffffff, 0xffffff44)
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::frost;
    #[test]
    fn every_percent_removes_blur_until_clear_glass() {
        assert_eq!(frost(0), 1.);
        assert_eq!(frost(50), 0.5);
        assert_eq!(frost(100), 0.);
        assert_eq!(frost(255), 0.);
        assert!((0..100).all(|n| frost(n) > frost(n + 1)));
    }
}
