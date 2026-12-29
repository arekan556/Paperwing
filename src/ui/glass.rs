//! The workspace, chrome and controls share a material. Reflections are
//! painted in logical coordinates and do not take part in hit testing.
use super::*;

pub(super) const ROW_HEIGHT: f32 = 42.;
pub(super) const GAP: f32 = 5.;

pub(super) fn selection(
    index: f32,
    travel: f32,
    hover: f32,
    frost: f32,
    row: f32,
    gap: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |mut bounds, (), window, _| {
            let stretch = (std::f32::consts::PI * travel).sin().max(0.);
            bounds.origin.y += px((row + gap) * index - 3. * stretch);
            bounds.size.height += px(6. * stretch);
            bounds.origin.x += px(2.2 * stretch);
            bounds.size.width -= px(4.4 * stretch);
            paint_lens(bounds, hover, stretch, window);
            if frost > 0. {
                window.paint_quad(
                    fill(bounds, tint(150., 0xf9fdff7e, 0xe5f2ff70).opacity(frost))
                        .corner_radii(px(10.)),
                );
            }
            if hover > 0. {
                window.paint_quad(
                    fill(
                        bounds.inset(px(1.)),
                        tint(135., 0x30acff3f, 0x236bff69).opacity(hover),
                    )
                    .corner_radii(px(9.)),
                );
            }
            let mut marker = bounds;
            marker.origin.x += px(4.);
            marker.origin.y += (bounds.size.height - px(16. + 9. * stretch)) / 2.;
            marker.size = size(px(2.8), px(16. + 9. * stretch));
            window.paint_quad(fill(marker, accent()).corner_radii(px(1.4)));
        },
    )
    .absolute()
    .left_0()
    .right_0()
    .top_0()
    .h(px(row))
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
    tint(157., 0xffffffe0, 0xe1efff7d)
}

pub(super) fn accent() -> Background {
    tint(120., 0x078affff, 0x2334f3ff)
}

pub(super) fn control(clarity: f32) -> Background {
    linear_gradient(
        148.,
        linear_color_stop(
            Rgba {
                a: 0.77 - 0.47 * clarity,
                ..rgb(WHITE)
            },
            0.,
        ),
        linear_color_stop(
            Rgba {
                a: 0.65 - 0.38 * clarity,
                ..rgb(0xdeefff)
            },
            1.,
        ),
    )
}

pub(super) fn lift(clarity: f32) -> Vec<BoxShadow> {
    vec![
        elevation(0x138cfb29, 3. + 3. * clarity, 9. + 4. * clarity, -3.),
        elevation(0x4ba1ff1e, 1.6, 2., -1.),
    ]
}

/// The lower, blue edge and the wide white reflection meet at the sides.
/// Use a few analytic round rects, shared with the cover on the settings page.
pub(super) fn crystal(radius: f32, clarity: f32) -> impl IntoElement {
    let g = clarity.clamp(0., 1.);
    div()
        .absolute()
        .inset_0()
        .child(
            canvas(
                |_, _, _| (),
                move |b, (), w, _| {
                    if b.size.width < px(8.) || b.size.height < px(8.) {
                        return;
                    }
                    let r = px(radius).min(b.size.height * 0.5).min(b.size.width * 0.5);
                    let pixel = px(1. / w.scale_factor());
                    let broad = b.size.height > px(100.);
                    // Catch light on the upper bevel, with a very faint blue inner edge.
                    for (offset, width, alpha) in [(0., 3.6, 0.052), (0.8, 1.5, 0.08)] {
                        let inset = px(offset);
                        w.paint_quad(
                            fill(b.inset(inset), rgba(0))
                                .corner_radii((r - inset).max(px(0.)))
                                .border_widths(px(width) * (0.4 + g))
                                .border_color(Rgba {
                                    a: alpha * (0.15 + g),
                                    ..rgb(0x3075e9)
                                }),
                        );
                    }
                    let cap = if broad { px(14.) } else { b.size.height * 0.55 };
                    let cap = cap.max(r + pixel).min(b.size.height);
                    let top = Bounds::new(b.origin, size(b.size.width, cap));
                    w.paint_quad(
                        fill(
                            top,
                            tint(180., 0xffffffb0, 0xffffff00).opacity(0.15 + 0.44 * g),
                        )
                        .corner_radii(Corners {
                            top_left: r,
                            top_right: r,
                            ..Default::default()
                        }),
                    );
                    w.paint_quad(
                        fill(b.inset(pixel * 0.5), rgba(0))
                            .corner_radii((r - pixel * 0.5).max(px(0.)))
                            .border_widths(pixel * (0.75 + g * 0.55))
                            .border_color(Rgba {
                                a: 0.36 + g * 0.39,
                                ..rgb(WHITE)
                            }),
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(rim(radius, 0.65 + 0.35 * g))
}

pub(super) fn folded_corner(heat: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, (), w, _| {
            let t = (b.size.height - px(9.) + px(2.) * heat).max(px(5.));
            let corner = Bounds::new(point(b.right() - t, b.bottom() - t), size(t, t));
            // Two antialiased diagonal stops form the seam and translucent fold.
            // Using quads avoids a full-window MSAA pass for a 32-pixel detail.
            for (offset, tint) in [(0., 0xffffffd8), (0.024, 0x239ffeb4)] {
                let fill_color = linear_gradient(
                    135.,
                    linear_color_stop(rgba(0xffffff00), 0.489 + offset),
                    linear_color_stop(rgba(tint), 0.511 + offset),
                );
                w.paint_quad(fill(corner, fill_color).corner_radii(Corners {
                    bottom_right: px(10.),
                    ..Default::default()
                }));
            }
        },
    )
    .absolute()
    .inset_0()
}

pub(super) fn pane(frost: f32) -> Background {
    linear_gradient(
        145.,
        linear_color_stop(
            Rgba {
                a: 0.31 + 0.50 * frost,
                ..rgb(WHITE)
            },
            0.,
        ),
        linear_color_stop(
            Rgba {
                a: 0.19 + 0.46 * frost,
                ..rgb(0xf7faff)
            },
            1.,
        ),
    )
}

/// 100% is the clear glass endpoint. At zero the sidebar receives the full
/// Gaussian filter. The workspace needs no blur pass at 100%. Modal sheets
/// have an independent readability filter over the workspace.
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
    tint(154., 0xfcfefff4, 0xe6f1fff2)
}

pub(super) fn soft_shadow() -> Vec<BoxShadow> {
    vec![
        elevation(0x28457812, 3., 7., -2.),
        elevation(0x385c9a10, 1., 2., -0.5),
    ]
}

// A rounded border is a single instanced analytic quad. Splitting its mask
// at the center avoids tessellating and resolving a separate MSAA surface for
// every upper and lower highlight.
fn paint_rim(b: Bounds<Pixels>, r: Pixels, strength: f32, w: &mut Window) {
    if b.size.width <= px(4.) || b.size.height <= px(4.) {
        return;
    }
    let pixel = px(1. / w.scale_factor());
    let rect = b.inset(pixel * 0.5);
    let radius = (r - pixel * 0.5)
        .max(px(0.))
        .min(rect.size.height * 0.5)
        .min(rect.size.width * 0.5);
    let half = b.size.height * 0.5;
    for (y, a, width) in [(b.top(), 0.96, 1.4), (b.top() + half, 0.65, 1.)] {
        let clip = Bounds::new(point(b.left(), y), size(b.size.width, half));
        w.with_content_mask(Some(ContentMask { bounds: clip }), |w| {
            w.paint_quad(
                fill(rect, rgba(0))
                    .corner_radii(radius)
                    .border_widths(pixel * width)
                    .border_color(Rgba {
                        a: a * strength,
                        ..rgb(WHITE)
                    }),
            );
        });
    }
}

pub(super) fn rim(radius: f32, strength: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, (), w, _| paint_rim(b, px(radius), strength, w),
    )
    .absolute()
    .inset_0()
}

fn paint_lens(bounds: Bounds<Pixels>, hover: f32, stretch: f32, window: &mut Window) {
    let r = px(10.).min(bounds.size.height * 0.5);
    let lift = hover + stretch;
    let pixel = px(1. / window.scale_factor());
    window.paint_shadows(
        bounds,
        r.into(),
        &[
            elevation(0x183e8920, 4. + lift, 10. + 3. * lift, -2.),
            elevation(0x2350b511, 1., 2.5, 0.),
        ],
    );

    // A cool, denser lower rim, a translucent center and a clear white lip.
    // The background remains visible underneath every layer.
    window.paint_quad(
        fill(bounds, tint(136. + stretch * 24., 0xffffffbf, 0x82b2ff7e))
            .corner_radii(r)
            .border_widths(pixel)
            .border_color(rgba(0xffffffde)),
    );
    let body = bounds.inset(pixel);
    window.paint_quad(fill(body, tint(180., 0xffffff7c, 0xffffff05)).corner_radii(r - pixel));

    paint_rim(body, r - pixel, 0.77 + 0.20 * hover, window);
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
