//! Keep the original name for copy/open operations. Only the painted label is shortened.
use super::col;
use gpui::{
    AnyView, App, ContentMask, Div, ElementId, Pixels, ShapedLine, SharedString, Stateful,
    TextStyle, Window, canvas, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use unicode_segmentation::UnicodeSegmentation;

fn normalized(value: &str) -> String {
    value.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

fn largest_fit(max: usize, mut fits: impl FnMut(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, max);
    while low < high {
        let n = low + (high - low).div_ceil(2);
        if fits(n) {
            low = n;
        } else {
            high = n - 1;
        }
    }
    low
}

/// The name lane is measured after fixed controls and status/size labels have been laid out.
fn fit(text: &str, lane: f32, mut measure: impl FnMut(&str) -> f32) -> String {
    let budget = lane * 2. / 3.;
    if budget <= 0. || text.is_empty() {
        return String::new();
    }
    if measure(text) <= budget {
        return text.to_owned();
    }
    if measure("…") > budget {
        return String::new();
    }
    let mut offsets: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let n = offsets.len();
    offsets.push(text.len());
    // Reserve compound extensions explicitly: a proportional tail alone
    // might show only the "ar.gz" of "archive.tar.gz" in a narrow field.
    let base = text.rsplit(['/', '\\']).next().unwrap_or(text);
    let extension = base
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(stem, ext)| {
            let last = ext.graphemes(true).count() + 1;
            let Some((_, prior)) = stem.rsplit_once('.') else {
                return last;
            };
            let multipart = prior.eq_ignore_ascii_case("tar")
                || ((prior.eq_ignore_ascii_case("7z") || prior.eq_ignore_ascii_case("zip"))
                    && ext.bytes().all(|c| c.is_ascii_digit()))
                || prior
                    .get(..4)
                    .is_some_and(|p| p.eq_ignore_ascii_case("part"))
                    && prior.len() > 4
                    && prior[4..].bytes().all(|c| c.is_ascii_digit());
            if multipart && prior.len() + last < 16 {
                last + prior.len() + 1
            } else {
                last
            }
        })
        .filter(|n| *n <= 16)
        .unwrap_or(0);
    let shortened = |keep: usize| {
        let tail = keep.div_ceil(3).max(extension).min(keep);
        format!(
            "{}…{}",
            &text[..offsets[keep - tail]],
            &text[offsets[n - tail]..]
        )
    };
    let keep = largest_fit(n - 1, |count| measure(&shortened(count)) <= budget);
    shortened(keep)
}

struct LabelCache {
    name: SharedString,
    lane: Pixels,
    style: TextStyle,
    size: Pixels,
    line: ShapedLine,
}

/// A zero-intrinsic-width canvas cannot push sibling controls outside the row.
/// Shape only when the name, available width or rendered font changes.
pub(super) fn line(name: &str) -> Div {
    let name: SharedString = normalized(name).into();
    div().min_w_0().h(px(19.)).overflow_hidden().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let lane = bounds.size.width;
                if lane <= px(0.) {
                    return;
                }
                window.with_global_id("filename-text".into(), |id, window| {
                    window.with_element_state(id, |old: Option<LabelCache>, window| {
                        let entry = old
                            .filter(|item| {
                                item.name == name
                                    && item.lane == lane
                                    && item.style == style
                                    && item.size == size
                            })
                            .unwrap_or_else(|| {
                                let shape = |s: &str| {
                                    window.text_system().shape_line(
                                        SharedString::from(s.to_owned()),
                                        size,
                                        &[style.to_run(s.len())],
                                        None,
                                    )
                                };
                                let visible = fit(&name, lane.into(), |s| shape(s).width.into());
                                let line = shape(&visible);
                                LabelCache {
                                    name,
                                    lane,
                                    style,
                                    size,
                                    line,
                                }
                            });
                        if !entry.line.text.is_empty() {
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let _ =
                                    entry
                                        .line
                                        .paint(bounds.origin, bounds.size.height, window, cx);
                            });
                        }
                        ((), entry)
                    })
                });
            },
        )
        .size_full(),
    )
}

pub(super) fn label(id: impl Into<ElementId>, name: &str) -> Stateful<Div> {
    let full = name.to_owned();
    line(name)
        .id(id)
        .tooltip(move |window, cx| tip(&full, window, cx))
}

// The default tooltip keeps unbroken names on a single line. Break at
// grapheme boundaries, even for an ISO name containing no whitespace.
fn wrap(text: &str, width: f32, limit: usize, mut measure: impl FnMut(&str) -> f32) -> Vec<String> {
    let mut rest = text;
    let mut lines = Vec::new();
    while !rest.is_empty() && lines.len() < limit {
        let mut ends = vec![0];
        ends.extend(
            rest.grapheme_indices(true)
                .take(256)
                .map(|(i, g)| i + g.len()),
        );
        let n = largest_fit(ends.len() - 1, |n| measure(&rest[..ends[n]]) <= width);
        let cut = ends[n.max(1)];
        if cut < rest.len() && lines.len() + 1 == limit {
            lines.push(fit(rest, width * 1.5, measure));
            break;
        }
        lines.push(rest[..cut].to_owned());
        rest = &rest[cut..];
    }
    lines
}

pub(super) fn tip(name: &str, window: &mut Window, cx: &mut App) -> AnyView {
    let text = normalized(name);
    Tooltip::element(move |window, _| {
        let view = window.viewport_size();
        let width = (f32::from(view.width) - 64.).clamp(32., 460.);
        let max_lines = ((f32::from(view.height) - 90.) / 18.).max(1.) as usize;
        let style = window.text_style();
        let font_size = px(13.);
        let lines = wrap(&text, width - 3., max_lines, |s| {
            window
                .text_system()
                .shape_line(
                    SharedString::from(s.to_owned()),
                    font_size,
                    &[style.to_run(s.len())],
                    None,
                )
                .width
                .into()
        });
        col()
            .max_w(px(width))
            .overflow_hidden()
            .font(style.font())
            .text_size(font_size)
            .line_height(px(18.))
            .children(lines.into_iter().map(|s| {
                div()
                    .max_w(px(width))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(s)
            }))
    })
    .build(window, cx)
}

#[cfg(test)]
mod tests {
    use super::{fit, normalized, wrap};
    use unicode_segmentation::UnicodeSegmentation;
    fn width(s: &str) -> f32 {
        s.graphemes(true)
            .map(|g| if g.is_ascii() { 1. } else { 2. })
            .sum()
    }

    #[test]
    fn display_budget_uses_the_actual_lane_and_keeps_short_names() {
        assert_eq!(fit("readme.md", 15., width), "readme.md");
        assert_eq!(fit("readme.md", 13.5, width), "readme.md");
        for cols in [25., 50., 78.] {
            let name = "Windows_11_Enterprise_Education_x64_24H2_update_v1.2.7.tar.gz";
            let result = fit(name, cols, width);
            assert!(result.starts_with("Win") && result.ends_with(".tar.gz"));
            assert!(result.contains('…') && width(&result) <= cols * 2. / 3.);
        }
    }

    #[test]
    fn multipart_archives_remain_distinguishable_when_names_share_a_prefix() {
        for suffix in [
            ".part01.rar",
            ".part02.rar",
            ".7z.001",
            ".zip.003",
            ".tar.xz",
        ] {
            let file = format!("目录/{}{}", "同一个很长的文件".repeat(12), suffix);
            let clipped = fit(&file, 42., width);
            assert!(clipped.ends_with(suffix) && clipped.contains('…'));
            assert!(width(&clipped) <= 28.);
        }
    }

    #[test]
    fn elision_preserves_graphemes_and_real_suffix_in_tiny_lanes() {
        let name = format!(
            "{}-{}-{}.mkv",
            "拍摄".repeat(20),
            "e\u{301}".repeat(20),
            "👨🏽‍💻".repeat(20)
        );
        for lane in 0..180 {
            let clipped = fit(&name, lane as f32, width);
            assert!(width(&clipped) <= lane as f32 * 2. / 3.);
            if lane >= 9 {
                assert!(clipped.ends_with(".mkv"));
            }
            for cluster in clipped.graphemes(true) {
                assert!(cluster == "…" || name.graphemes(true).any(|g| g == cluster));
            }
        }
        assert!(fit(&name, 0., width).is_empty());
        assert_eq!(fit(&name, 3., width), "…");
    }

    #[test]
    fn control_characters_cannot_expand_a_row() {
        let text = normalized("abc\r\n😀\tfile\u{2028}v2.iso");
        assert!(!text.contains(['\n', '\r', '\t', '\u{2028}']));
        assert!(text.starts_with("abc") && text.ends_with("v2.iso"));
    }

    #[test]
    fn tooltip_wraps_long_tokens_without_splitting_or_dropping_characters() {
        let full = format!("{}_{} 终稿.tar.gz", "ABC".repeat(36), "🌅👩🏽‍💻".repeat(16));
        let lines = wrap(&full, 24., 18, width);
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), full);
        assert!(lines.iter().all(|s| width(s) <= 24.));
        let limited = wrap(&full, 24., 2, width);
        assert_eq!(limited.len(), 2);
        assert!(limited[1].ends_with(".tar.gz") && limited[1].contains('…'));
    }
}
