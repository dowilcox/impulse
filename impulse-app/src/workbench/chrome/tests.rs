use super::{keep_in_view, ring_device_layout, spinner_device_layout, truncate_middle};
use gpui_kit::{point, px, size, Bounds};

fn round_half_toward_zero(x: f32) -> f32 {
    let floor = x.floor();
    let diff = x - floor;
    if diff < 0.5 {
        floor
    } else if diff > 0.5 {
        x.ceil()
    } else if x >= 0.0 {
        floor
    } else {
        x.ceil()
    }
}

fn gpui_snap_bounds_dev(b: Bounds<gpui_kit::Pixels>, scale: f32) -> (f32, f32, f32, f32) {
    let l = round_half_toward_zero(f32::from(b.left()) * scale);
    let t = round_half_toward_zero(f32::from(b.top()) * scale);
    let r = round_half_toward_zero(f32::from(b.right()) * scale);
    let bot = round_half_toward_zero(f32::from(b.bottom()) * scale);
    (l, t, r - l, bot - t)
}

#[test]
fn ring_device_layout_shares_exact_center_and_parity_across_dpi_scales() {
    let rings = [(10.0_f32, 1.4_f32), (11.0, 1.6), (13.0, 1.6), (15.0, 1.6)];
    let origins = [(0.0_f32, 0.0_f32), (17.3, 9.7), (241.6, 18.4)];
    let scales = [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.25];

    for &scale in &scales {
        for &(ox, oy) in &origins {
            for &(s, lw) in &rings {
                let bounds = Bounds::new(point(px(ox), px(oy)), size(px(s), px(s)));
                let layout = ring_device_layout(bounds, lw, scale);
                assert_eq!((layout.n_svg - layout.n_quad).rem_euclid(2), 0);

                let (ql, qt, qw, qh) = gpui_snap_bounds_dev(layout.quad_bounds, scale);
                assert_eq!((qw, qh), (layout.n_quad as f32, layout.n_quad as f32));
                assert_eq!(
                    (ql + qw * 0.5, qt + qh * 0.5),
                    (layout.cx_dev, layout.cy_dev)
                );

                let (sl, st, sw, sh) = gpui_snap_bounds_dev(layout.svg_bounds, scale);
                assert_eq!((sw, sh), (layout.n_svg as f32, layout.n_svg as f32));
                // Simulate GPUI Window::paint_svg final_bounds centering (2x smooth tile).
                let tile_half = (sw * 2.0).ceil() / 4.0;
                let final_ox = round_half_toward_zero((sl + sw * 0.5) - tile_half);
                let final_oy = round_half_toward_zero((st + sh * 0.5) - tile_half);
                let final_w = (tile_half * 2.0).ceil();
                assert_eq!(
                    (final_ox + final_w * 0.5, final_oy + final_w * 0.5),
                    (layout.cx_dev, layout.cy_dev),
                );
            }
        }
    }
}

#[test]
fn spinner_device_layout_centers_smooth_tile_on_pivot_across_dpi_scales() {
    let sizes = [11.0_f32, 12.0, 13.0, 14.0, 16.0];
    let origins = [(0.0_f32, 0.0_f32), (17.3, 9.7), (241.6, 18.4)];
    let scales = [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.25];

    for &scale in &scales {
        for &(ox, oy) in &origins {
            for &s in &sizes {
                let bounds = Bounds::new(point(px(ox), px(oy)), size(px(s), px(s)));
                let layout = spinner_device_layout(bounds, scale);
                let (sl, st, sw, sh) = gpui_snap_bounds_dev(layout.svg_bounds, scale);
                assert_eq!((sw, sh), (layout.n_svg as f32, layout.n_svg as f32));
                let tile_half = (sw * 2.0).ceil() / 4.0;
                let final_ox = round_half_toward_zero((sl + sw * 0.5) - tile_half);
                let final_oy = round_half_toward_zero((st + sh * 0.5) - tile_half);
                let final_w = (tile_half * 2.0).ceil();
                assert_eq!(
                    (final_ox + final_w * 0.5, final_oy + final_w * 0.5),
                    (layout.cx_dev, layout.cy_dev),
                );
            }
        }
    }
}

#[test]
fn the_active_tab_stays_in_view_as_it_grows() {
    let strip = (100., 500.);
    // All of it shows.
    let (seen, to) = keep_in_view(None, 1, strip, (400., 500.), 0.);
    assert_eq!((seen.in_view, to), (true, None));
    // Its title came: scrolled by what it grew.
    let (seen, to) = keep_in_view(Some(seen), 1, strip, (400., 560.), 0.);
    assert_eq!(to, Some(-60.));
    let (seen, to) = keep_in_view(Some(seen), 1, strip, (400., 560.), -60.);
    assert_eq!((seen.in_view, to), (true, None));
    // A narrower window.
    let narrow = (100., 450.);
    let (seen, to) = keep_in_view(Some(seen), 1, narrow, (400., 560.), -60.);
    assert_eq!(to, Some(-110.));
    // The user scrolled it away: it stays so, whatever its title does.
    let (seen, to) = keep_in_view(Some(seen), 1, narrow, (400., 560.), 0.);
    assert_eq!((seen.in_view, to), (false, None));
    let (seen, to) = keep_in_view(Some(seen), 1, narrow, (400., 580.), 0.);
    assert_eq!((seen.in_view, to), (false, None));
    // Until another tab is picked, here one off the start.
    let (seen, to) = keep_in_view(Some(seen), 2, narrow, (100., 200.), -130.);
    assert_eq!((seen.in_view, to), (true, Some(0.)));
    // One wider than the strip shows its start.
    let (seen, to) = keep_in_view(Some(seen), 3, narrow, (300., 900.), 0.);
    assert_eq!(to, Some(-200.));
    let (_, to) = keep_in_view(Some(seen), 3, narrow, (300., 900.), -200.);
    assert_eq!(to, None);
}

#[test]
fn middle_truncation_keeps_more_of_the_end() {
    // One point a character.
    let width = |s: &str| s.chars().count() as f32;
    assert_eq!(
        truncate_middle("feature/forecast-cache", 30., width),
        "feature/forecast-cache"
    );
    assert_eq!(
        truncate_middle("feature/forecast-cache", 6., width),
        "fe…che"
    );
    assert_eq!(
        truncate_middle("feature/forecast-cache", 7., width),
        "fea…che"
    );
    assert_eq!(truncate_middle("abc", 0., width), "…");
}

#[test]
fn file_tree_filter_preserves_ancestors_and_handles_empty_query() {
    use super::filter_tree_rows;
    use crate::workbench::tree_watch::file_tree::TreeRow;
    use std::path::PathBuf;

    let rows = vec![
        TreeRow {
            path: PathBuf::from("/repo/src"),
            name: "src".into(),
            is_dir: true,
            depth: 0,
        },
        TreeRow {
            path: PathBuf::from("/repo/src/chrome"),
            name: "chrome".into(),
            is_dir: true,
            depth: 1,
        },
        TreeRow {
            path: PathBuf::from("/repo/src/chrome/rail.rs"),
            name: "rail.rs".into(),
            is_dir: false,
            depth: 2,
        },
        TreeRow {
            path: PathBuf::from("/repo/src/main.rs"),
            name: "main.rs".into(),
            is_dir: false,
            depth: 1,
        },
        TreeRow {
            path: PathBuf::from("/repo/README.md"),
            name: "README.md".into(),
            is_dir: false,
            depth: 0,
        },
    ];

    assert_eq!(filter_tree_rows(&rows, "").len(), rows.len());
    let matched = filter_tree_rows(&rows, "rail");
    let names: Vec<&str> = matched.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["src", "chrome", "rail.rs"]);

    let multi = filter_tree_rows(&rows, "src main");
    let multi_names: Vec<&str> = multi.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(multi_names, vec!["src", "main.rs"]);

    assert!(filter_tree_rows(&rows, "nonexistent").is_empty());
}

#[test]
fn tabs_in_sidebar_falls_back_when_panel_switched_or_workspace_collapsed() {
    use super::tabs_in_sidebar_active;
    use crate::workbench::SidebarPanel;

    // Only true when setting on, sidebar shown, Workspaces panel active, and workspace expanded.
    assert!(tabs_in_sidebar_active(
        true,
        true,
        SidebarPanel::Workspaces,
        false
    ));
    // Falls back to titlebar when setting is off or sidebar is hidden.
    assert!(!tabs_in_sidebar_active(
        false,
        true,
        SidebarPanel::Workspaces,
        false
    ));
    assert!(!tabs_in_sidebar_active(
        true,
        false,
        SidebarPanel::Workspaces,
        false
    ));
    // Falls back to titlebar when active workspace is collapsed.
    assert!(!tabs_in_sidebar_active(
        true,
        true,
        SidebarPanel::Workspaces,
        true
    ));
    // Falls back to titlebar for every non-Workspaces sidebar drawer.
    for panel in [
        SidebarPanel::Files,
        SidebarPanel::Changes,
        SidebarPanel::History,
        SidebarPanel::Search,
        SidebarPanel::Activity,
    ] {
        assert!(!tabs_in_sidebar_active(true, true, panel, false));
    }
}

#[test]
fn rail_badge_caps_three_digit_counts_at_99_plus() {
    use super::format_rail_badge;

    assert_eq!(format_rail_badge(0), None);
    assert_eq!(format_rail_badge(1), Some("1".into()));
    assert_eq!(format_rail_badge(42), Some("42".into()));
    assert_eq!(format_rail_badge(99), Some("99".into()));
    assert_eq!(format_rail_badge(100), Some("99+".into()));
    assert_eq!(format_rail_badge(1234), Some("99+".into()));
}
