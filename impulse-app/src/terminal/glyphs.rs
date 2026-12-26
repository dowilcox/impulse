//! Box-drawing and block characters drawn as shapes instead of font glyphs
//! (the Swift `TerminalRenderer.drawBoxDrawing` and `drawBlockElement`): a
//! font's glyphs don't fill the cell, so TUI borders, fills and sprites
//! (Claude Code's logo) show seams between cells. Edges are snapped to the
//! device's pixels so neighbouring cells meet exactly.

use gpui_kit::{
    fill, point, px, quad, size, transparent_black, BorderStyle, Bounds, ContentMask, Corners,
    Edges, Hsla, PaintQuad, Pixels, Window,
};

/// Whether `ch` is drawn here rather than shaped.
pub(crate) fn is_geometric(ch: char) -> bool {
    matches!(ch as u32,
        0x2500..=0x2503
        | 0x250C | 0x2510 | 0x2514 | 0x2518
        | 0x251C | 0x2524 | 0x252C | 0x2534 | 0x253C
        | 0x2550 | 0x2551
        | 0x256D..=0x2570
        | 0x2580..=0x259F)
}

/// Build a clipped rounded-border `PaintQuad` for `╭╮╯╰` (`0x256D..=0x2570`)
/// so rounded corners render directly through GPUI's `fs_quad` SDF shader
/// without Lyon `PathBuilder` tessellation, while meeting adjacent `─` and `│`
/// cells on the exact device-pixel grid.
fn rounded_corner_quad(
    code: u32,
    cell: Bounds<Pixels>,
    scale: f32,
    color: Hsla,
) -> Option<(Bounds<Pixels>, PaintQuad)> {
    let snap = |v: f32| (v * scale).round() / scale;
    let (x, y) = (f32::from(cell.origin.x), f32::from(cell.origin.y));
    let (w, h) = (f32::from(cell.size.width), f32::from(cell.size.height));
    let (x_left, x_right) = (snap(x), snap(x + w));
    let (y_top, y_bot) = (snap(y), snap(y + h));
    if x_right <= x_left || y_bot <= y_top {
        return None;
    }
    // Inset by 1e-2 device px so GPUI's `cover_bounds` (`floor(left * scale)`,
    // `ceil(right * scale)`) never widens the clip mask by 1 device pixel due
    // to float rounding at fractional DPI scales (1.25x, 1.5x, 1.75x) or large
    // logical coordinates.
    let clip_eps = 1e-2 / scale;
    let clip_bounds = Bounds::new(
        point(px(x_left + clip_eps), px(y_top + clip_eps)),
        size(
            px((x_right - x_left - 2.0 * clip_eps).max(0.0)),
            px((y_bot - y_top - 2.0 * clip_eps).max(0.0)),
        ),
    );
    let (mid_x, mid_y) = (snap(x + w / 2.), snap(y + h / 2.));
    let thin = 1.0_f32;
    let (x_arm0, x_arm1) = (snap(mid_x - thin / 2.), snap(mid_x + thin / 2.));
    let (y_arm0, y_arm1) = (snap(mid_y - thin / 2.), snap(mid_y + thin / 2.));
    let (stroke_x, stroke_y) = (x_arm1 - x_arm0, y_arm1 - y_arm0);
    if stroke_x <= 0. || stroke_y <= 0. {
        return None;
    }

    let (qx0, qx1, qy0, qy1, r_out, corner, edges) = match code {
        // ╭: active sub-box [x_arm0..x_right] × [y_arm0..y_bot]
        0x256D => {
            let r_out = (x_right - x_arm0).min(y_bot - y_arm0);
            if r_out <= 0. {
                return None;
            }
            let qx0 = x_arm0;
            let qx1 = snap(x_right.max(x_arm0 + 2. * r_out));
            let qy0 = y_arm0;
            let qy1 = snap(y_bot.max(y_arm0 + 2. * r_out));
            (
                qx0,
                qx1,
                qy0,
                qy1,
                r_out,
                0u8,
                Edges {
                    top: px(stroke_y),
                    left: px(stroke_x),
                    ..Default::default()
                },
            )
        }
        // ╮: active sub-box [x_left..x_arm1] × [y_arm0..y_bot]
        0x256E => {
            let r_out = (x_arm1 - x_left).min(y_bot - y_arm0);
            if r_out <= 0. {
                return None;
            }
            let qx1 = x_arm1;
            let qx0 = snap(x_left.min(x_arm1 - 2. * r_out));
            let qy0 = y_arm0;
            let qy1 = snap(y_bot.max(y_arm0 + 2. * r_out));
            (
                qx0,
                qx1,
                qy0,
                qy1,
                r_out,
                1u8,
                Edges {
                    top: px(stroke_y),
                    right: px(stroke_x),
                    ..Default::default()
                },
            )
        }
        // ╯: active sub-box [x_left..x_arm1] × [y_top..y_arm1]
        0x256F => {
            let r_out = (x_arm1 - x_left).min(y_arm1 - y_top);
            if r_out <= 0. {
                return None;
            }
            let qx1 = x_arm1;
            let qx0 = snap(x_left.min(x_arm1 - 2. * r_out));
            let qy1 = y_arm1;
            let qy0 = snap(y_top.min(y_arm1 - 2. * r_out));
            (
                qx0,
                qx1,
                qy0,
                qy1,
                r_out,
                2u8,
                Edges {
                    bottom: px(stroke_y),
                    right: px(stroke_x),
                    ..Default::default()
                },
            )
        }
        // ╰: active sub-box [x_arm0..x_right] × [y_top..y_arm1]
        0x2570 => {
            let r_out = (x_right - x_arm0).min(y_arm1 - y_top);
            if r_out <= 0. {
                return None;
            }
            let qx0 = x_arm0;
            let qx1 = snap(x_right.max(x_arm0 + 2. * r_out));
            let qy1 = y_arm1;
            let qy0 = snap(y_top.min(y_arm1 - 2. * r_out));
            (
                qx0,
                qx1,
                qy0,
                qy1,
                r_out,
                3u8,
                Edges {
                    bottom: px(stroke_y),
                    left: px(stroke_x),
                    ..Default::default()
                },
            )
        }
        _ => return None,
    };

    let (qw, qh) = (qx1 - qx0, qy1 - qy0);
    if qw <= 0. || qh <= 0. {
        return None;
    }
    let r_out = r_out.min(qw / 2.).min(qh / 2.);
    if r_out <= 0. {
        return None;
    }
    let corners = match corner {
        0 => Corners {
            top_left: px(r_out),
            ..Default::default()
        },
        1 => Corners {
            top_right: px(r_out),
            ..Default::default()
        },
        2 => Corners {
            bottom_right: px(r_out),
            ..Default::default()
        },
        _ => Corners {
            bottom_left: px(r_out),
            ..Default::default()
        },
    };
    let paint_quad = quad(
        Bounds::new(point(px(qx0), px(qy0)), size(px(qw), px(qh))),
        corners,
        transparent_black(),
        edges,
        color,
        BorderStyle::Solid,
    );
    Some((clip_bounds, paint_quad))
}

/// Paint `ch` (one `is_geometric` says yes to) into `cell` in `color`.
pub(crate) fn paint(ch: char, cell: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let scale = window.scale_factor();
    let snap = |v: f32| (v * scale).round() / scale;
    let (x, y) = (f32::from(cell.origin.x), f32::from(cell.origin.y));
    let (w, h) = (f32::from(cell.size.width), f32::from(cell.size.height));
    let rect = |rx: f32, ry: f32, rw: f32, rh: f32, alpha: f32, window: &mut Window| {
        let (x0, y0) = (snap(rx), snap(ry));
        let (x1, y1) = (snap(rx + rw), snap(ry + rh));
        if x1 > x0 && y1 > y0 {
            window.paint_quad(fill(
                Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0))),
                color.opacity(color.a * alpha),
            ));
        }
    };
    let (mid_x, mid_y) = (snap(x + w / 2.), snap(y + h / 2.));
    let (thin, thick) = (1.0, 2.0);
    let code = ch as u32;
    match code {
        0x2500 => rect(x, mid_y - thin / 2., w, thin, 1., window),
        0x2501 => rect(x, mid_y - thick / 2., w, thick, 1., window),
        0x2502 => rect(mid_x - thin / 2., y, thin, h, 1., window),
        0x2503 => rect(mid_x - thick / 2., y, thick, h, 1., window),
        // Corners and junctions: each arm from the middle to an edge.
        0x250C | 0x2510 | 0x2514 | 0x2518 | 0x251C | 0x2524 | 0x252C | 0x2534 | 0x253C => {
            let (up, down, left, right) = match code {
                0x250C => (false, true, false, true),
                0x2510 => (false, true, true, false),
                0x2514 => (true, false, false, true),
                0x2518 => (true, false, true, false),
                0x251C => (true, true, false, true),
                0x2524 => (true, true, true, false),
                0x252C => (false, true, true, true),
                0x2534 => (true, false, true, true),
                _ => (true, true, true, true),
            };
            if up {
                rect(mid_x - thin / 2., y, thin, mid_y - y, 1., window);
            }
            if down {
                rect(mid_x - thin / 2., mid_y, thin, y + h - mid_y, 1., window);
            }
            if left {
                rect(x, mid_y - thin / 2., mid_x - x, thin, 1., window);
            }
            if right {
                rect(mid_x, mid_y - thin / 2., x + w - mid_x, thin, 1., window);
            }
        }
        0x2550 => {
            rect(x, mid_y - 2. - thin / 2., w, thin, 1., window);
            rect(x, mid_y + 2. - thin / 2., w, thin, 1., window);
        }
        0x2551 => {
            rect(mid_x - 2. - thin / 2., y, thin, h, 1., window);
            rect(mid_x + 2. - thin / 2., y, thin, h, 1., window);
        }
        // Rounded corners via clipped GPUI SDF rounded-border quad.
        0x256D..=0x2570 => {
            if let Some((clip_bounds, q)) = rounded_corner_quad(code, cell, scale, color) {
                if clip_bounds.size.width > px(0.) && clip_bounds.size.height > px(0.) {
                    let mask = ContentMask {
                        bounds: clip_bounds.intersect(&window.content_mask().bounds),
                    };
                    window.with_content_mask(Some(mask), |window| window.paint_quad(q));
                }
            }
        }
        0x2580 => rect(x, y, w, h / 2., 1., window),
        // ▁ to ▇: the lower eighths.
        0x2581..=0x2587 => {
            let part = h * (code - 0x2580) as f32 / 8.;
            rect(x, y + h - part, w, part, 1., window);
        }
        0x2588 => rect(x, y, w, h, 1., window),
        // ▉ to ▏: the left eighths.
        0x2589..=0x258F => rect(x, y, w * (8 - (code - 0x2588)) as f32 / 8., h, 1., window),
        0x2590 => rect(x + w / 2., y, w / 2., h, 1., window),
        0x2591 => rect(x, y, w, h, 0.25, window),
        0x2592 => rect(x, y, w, h, 0.5, window),
        0x2593 => rect(x, y, w, h, 0.75, window),
        0x2594 => rect(x, y, w, h / 8., 1., window),
        0x2595 => rect(x + w * 7. / 8., y, w / 8., h, 1., window),
        // The quadrants: which of upper left, upper right, lower left and
        // lower right each fills.
        0x2596..=0x259F => {
            let [ul, ur, ll, lr] = match code {
                0x2596 => [false, false, true, false],
                0x2597 => [false, false, false, true],
                0x2598 => [true, false, false, false],
                0x2599 => [true, false, true, true],
                0x259A => [true, false, false, true],
                0x259B => [true, true, true, false],
                0x259C => [true, true, false, true],
                0x259D => [false, true, false, false],
                0x259E => [false, true, true, false],
                _ => [false, true, true, true],
            };
            let (hw, hh) = (w / 2., h / 2.);
            for (on, qx, qy) in [
                (ul, x, y),
                (ur, x + hw, y),
                (ll, x, y + hh),
                (lr, x + hw, y + hh),
            ] {
                if on {
                    rect(qx, qy, hw, hh, 1., window);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_color() -> Hsla {
        Hsla {
            h: 0.5,
            s: 0.5,
            l: 0.5,
            a: 1.0,
        }
    }

    #[test]
    fn draws_lines_corners_and_blocks_but_not_text() {
        for ch in ['─', '│', '╭', '╯', '┼', '█', '▀', '░', '▚'] {
            assert!(is_geometric(ch), "{ch}");
        }
        for ch in ['a', '╳', '▶', '•', ' '] {
            assert!(!is_geometric(ch), "{ch}");
        }
    }

    #[test]
    fn rounded_corners_respect_quad_half_extents_across_aspects_and_scales() {
        let cells = [
            (8.0, 18.0),
            (9.0, 19.0),
            (12.0, 12.0),
            (18.0, 8.0),
            (7.5, 16.5),
            (8.4, 18.8),
            (15.3, 7.7),
        ];
        let origins = [(0.0, 0.0), (13.3, 27.7), (101.6, 204.2)];
        let scales = [1.0_f32, 1.25, 1.5, 2.0];

        for &scale in &scales {
            for &(ox, oy) in &origins {
                for &(w, h) in &cells {
                    let cell = Bounds::new(point(px(ox), px(oy)), size(px(w), px(h)));
                    for code in 0x256D..=0x2570 {
                        let (clip, q) = rounded_corner_quad(code, cell, scale, test_color())
                            .unwrap_or_else(|| {
                                panic!("expected quad for {code:#x} {w}x{h} @{scale}")
                            });
                        assert!(clip.size.width > px(0.) && clip.size.height > px(0.));

                        let qw = f32::from(q.bounds.size.width);
                        let qh = f32::from(q.bounds.size.height);
                        let radii = [
                            f32::from(q.corner_radii.top_left),
                            f32::from(q.corner_radii.top_right),
                            f32::from(q.corner_radii.bottom_right),
                            f32::from(q.corner_radii.bottom_left),
                        ];
                        let active_idx = (code - 0x256D) as usize;
                        let r_out = radii[active_idx];
                        assert!(r_out > 0., "r_out > 0 for {code:#x}");
                        assert!(
                            r_out <= qw / 2.,
                            "r_out ({r_out}) <= qw/2 ({}) for {code:#x} {w}x{h} @{scale}",
                            qw / 2.
                        );
                        assert!(
                            r_out <= qh / 2.,
                            "r_out ({r_out}) <= qh/2 ({}) for {code:#x} {w}x{h} @{scale}",
                            qh / 2.
                        );
                        for (idx, &r) in radii.iter().enumerate() {
                            if idx != active_idx {
                                assert_eq!(r, 0., "inactive corner radius must be 0");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rounded_corners_align_with_adjacent_horizontal_and_vertical_lines() {
        let cells = [
            (8.0, 18.0),
            (9.0, 19.0),
            (12.0, 12.0),
            (18.0, 8.0),
            (8.4, 18.8),
        ];
        let scales = [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.25];
        let eps = 1e-4_f32;
        let cover_dev = |clip: Bounds<Pixels>, s: f32| {
            (
                (f32::from(clip.left()) * s).floor(),
                (f32::from(clip.top()) * s).floor(),
                (f32::from(clip.right()) * s).ceil(),
                (f32::from(clip.bottom()) * s).ceil(),
            )
        };

        for &scale in &scales {
            let snap = |v: f32| (v * scale).round() / scale;
            for &(ox, oy) in &[(17.3_f32, 31.7_f32), (3017.3_f32, 2031.7_f32)] {
                for &(w, h) in &cells {
                    let cell = Bounds::new(point(px(ox), px(oy)), size(px(w), px(h)));

                    // Expected interval of adjacent `─` (same row y..y+h) and `│` (same col x..x+w).
                    let mid_x = snap(ox + w / 2.);
                    let mid_y = snap(oy + h / 2.);
                    let (x_arm0, x_arm1) = (snap(mid_x - 0.5), snap(mid_x + 0.5));
                    let (y_arm0, y_arm1) = (snap(mid_y - 0.5), snap(mid_y + 0.5));
                    let (x_left, x_right) = (snap(ox), snap(ox + w));
                    let (y_top, y_bot) = (snap(oy), snap(oy + h));
                    let expected_cover = (
                        (ox * scale).round(),
                        (oy * scale).round(),
                        ((ox + w) * scale).round(),
                        ((oy + h) * scale).round(),
                    );

                    // ╭ (0x256D): meets right `─` at x_right and bottom `│` at y_bot.
                    let (clip, q) = rounded_corner_quad(0x256D, cell, scale, test_color()).unwrap();
                    assert_eq!(cover_dev(clip, scale), expected_cover);
                    assert!((f32::from(q.bounds.top()) - y_arm0).abs() <= eps);
                    assert!(
                        (f32::from(q.bounds.top() + q.border_widths.top) - y_arm1).abs() <= eps
                    );
                    assert!((f32::from(q.bounds.left()) - x_arm0).abs() <= eps);
                    assert!(
                        (f32::from(q.bounds.left() + q.border_widths.left) - x_arm1).abs() <= eps
                    );
                    assert_eq!(q.border_widths.right, px(0.));
                    assert_eq!(q.border_widths.bottom, px(0.));
                    assert!(x_arm0 + f32::from(q.corner_radii.top_left) <= x_right + eps);
                    assert!(y_arm0 + f32::from(q.corner_radii.top_left) <= y_bot + eps);

                    // ╮ (0x256E): meets left `─` at x_left and bottom `│` at y_bot.
                    let (clip, q) = rounded_corner_quad(0x256E, cell, scale, test_color()).unwrap();
                    assert_eq!(cover_dev(clip, scale), expected_cover);
                    assert!((f32::from(q.bounds.top()) - y_arm0).abs() <= eps);
                    assert!(
                        (f32::from(q.bounds.top() + q.border_widths.top) - y_arm1).abs() <= eps
                    );
                    assert!(
                        (f32::from(q.bounds.right() - q.border_widths.right) - x_arm0).abs() <= eps
                    );
                    assert!((f32::from(q.bounds.right()) - x_arm1).abs() <= eps);
                    assert_eq!(q.border_widths.left, px(0.));
                    assert_eq!(q.border_widths.bottom, px(0.));
                    assert!(x_arm1 - f32::from(q.corner_radii.top_right) >= x_left - eps);
                    assert!(y_arm0 + f32::from(q.corner_radii.top_right) <= y_bot + eps);

                    // ╯ (0x256F): meets left `─` at x_left and top `│` at y_top.
                    let (clip, q) = rounded_corner_quad(0x256F, cell, scale, test_color()).unwrap();
                    assert_eq!(cover_dev(clip, scale), expected_cover);
                    assert!(
                        (f32::from(q.bounds.bottom() - q.border_widths.bottom) - y_arm0).abs()
                            <= eps
                    );
                    assert!((f32::from(q.bounds.bottom()) - y_arm1).abs() <= eps);
                    assert!(
                        (f32::from(q.bounds.right() - q.border_widths.right) - x_arm0).abs() <= eps
                    );
                    assert!((f32::from(q.bounds.right()) - x_arm1).abs() <= eps);
                    assert_eq!(q.border_widths.top, px(0.));
                    assert_eq!(q.border_widths.left, px(0.));
                    assert!(x_arm1 - f32::from(q.corner_radii.bottom_right) >= x_left - eps);
                    assert!(y_arm1 - f32::from(q.corner_radii.bottom_right) >= y_top - eps);

                    // ╰ (0x2570): meets right `─` at x_right and top `│` at y_top.
                    let (clip, q) = rounded_corner_quad(0x2570, cell, scale, test_color()).unwrap();
                    assert_eq!(cover_dev(clip, scale), expected_cover);
                    assert!(
                        (f32::from(q.bounds.bottom() - q.border_widths.bottom) - y_arm0).abs()
                            <= eps
                    );
                    assert!((f32::from(q.bounds.bottom()) - y_arm1).abs() <= eps);
                    assert!((f32::from(q.bounds.left()) - x_arm0).abs() <= eps);
                    assert!(
                        (f32::from(q.bounds.left() + q.border_widths.left) - x_arm1).abs() <= eps
                    );
                    assert_eq!(q.border_widths.top, px(0.));
                    assert_eq!(q.border_widths.right, px(0.));
                    assert!(x_arm0 + f32::from(q.corner_radii.bottom_left) <= x_right + eps);
                    assert!(y_arm1 - f32::from(q.corner_radii.bottom_left) >= y_top - eps);
                }
            }
        }
    }
}
