#[allow(unused_imports)]
use super::*;

#[cfg(test)]
mod session_status_tests {
    use super::SessionStatus;

    #[test]
    fn colors_and_updates() {
        let mut status = SessionStatus::default();
        let fields = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        status.apply(&fields(&[("status", "Building"), ("indicator", "#ffa500")]));
        assert_eq!(status.dot_color(), Some("#ffa500"));
        assert_eq!(status.summary().as_deref(), Some("Building"));
        status.apply(&fields(&[
            ("indicator", ""),
            ("status-color", "rgb:ff/00/7f"),
            ("detail", "step 2"),
        ]));
        assert_eq!(status.dot_color(), Some("#ff007f"));
        assert_eq!(status.summary().as_deref(), Some("Building: step 2"));
        status.apply(&fields(&[("status-color", "rgb:zz/00/00")]));
        assert_eq!(status.dot_color(), None);
    }
}

#[cfg(test)]
mod pace_tests {
    use super::*;

    const NONE: Duration = Duration::ZERO;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn damage_a_reader_took_still_asks_for_a_frame() {
        let config = TerminalConfig {
            shell_path: "/bin/sh".into(),
            shell_args: vec!["-c".into(), "printf done; sleep 60".into()],
            ..TerminalConfig::default()
        };
        let backend = TerminalBackend::new(config, 20, 3, 8, 16);
        let end = Instant::now() + Duration::from_secs(20);
        while !backend.transcript(3, false).contains("done") {
            assert!(Instant::now() < end, "no output");
            std::thread::sleep(MS(5));
        }
        let mut damage = GridDamage::default();
        // The pointer moves: the grid is read before the drain.
        damage.take(&backend);
        damage.unread = false;
        // The drain finds none left, and still has a frame to ask for.
        damage.take(&backend);
        assert!(std::mem::take(&mut damage.untold));
        assert!(!damage.unread, "the grid read is the newest");
        // Once.
        damage.take(&backend);
        assert!(!damage.untold);
    }

    #[test]
    fn a_trackpad_scrolls_by_parts_of_a_row() {
        let near = |(offset, part): (usize, f32), to: usize, rest: f32| {
            assert!(
                offset == to && (part - rest).abs() < 0.001,
                "{offset} {part}"
            );
        };
        // Up by a quarter row: the row above, three quarters of it hidden,
        // and three quarters of the one that was last.
        near(scrolled(0, 0.0, 0.25, 0), 1, 0.75);
        near(scrolled(1, 0.75, 0.5, 0), 1, 0.25);
        near(scrolled(1, 0.25, 0.25, 0), 1, 0.0);
        near(scrolled(1, 0.0, 2.5, 0), 4, 0.5);
        // And down again, as far as the prompt tucked away.
        near(scrolled(4, 0.5, -1.25, 0), 3, 0.75);
        near(scrolled(3, 0.75, -9.0, 2), 2, 0.0);
        near(scrolled(3, 0.75, -9.0, 0), 0, 0.0);
        near(scrolled(0, 0.0, -0.5, 0), 0, 0.0);
        near(scrolled(900_001, 0.5, 0.25, 0), 900_001, 0.25);
        // From below the tucked prompt's start: up from where it is, and no
        // further down.
        near(scrolled(0, 0.0, 0.25, 3), 1, 0.75);
        near(scrolled(0, 0.0, -0.25, 3), 0, 0.0);
        near(scrolled(1, 0.75, -0.25, 3), 1, 0.75);
        near(scrolled(1, 0.75, 4.0, 3), 5, 0.75);
    }

    #[test]
    fn the_block_toolbar_rests_below_the_sticky_header() {
        let height = px(17.);
        // Under the block's command row while that's in view, wherever the
        // rows are drawn.
        let in_view = |top: f32| toolbar_top(Some(px(top)), false, height);
        assert_eq!(in_view(34.5) - in_view(34.), px(0.5));
        // Still while a block reaches above the view.
        let above = toolbar_top(None, true, height);
        assert!(above >= header_height(height));
        assert!(above < header_height(height) + height);
        assert_eq!(toolbar_top(None, false, height), in_view(0.));
    }

    #[test]
    fn only_later_output_brings_a_tucked_prompt_back() {
        let tuck = Tuck {
            floor: Some(2),
            output: 7,
            ..Tuck::default()
        };
        // A late drain for the output the prompt came with.
        assert!(!tuck.undone_by(7, 2));
        assert!(tuck.undone_by(8, 2));
        // Reading back, at the bottom already, or nothing tucked.
        assert!(!tuck.undone_by(8, 3));
        assert!(!tuck.undone_by(8, 0));
        assert!(!Tuck::default().undone_by(8, 1));
    }

    #[test]
    fn a_view_with_the_prompt_tucked_away_is_at_the_newest_output() {
        let tucked = Tuck {
            floor: Some(2),
            ..Tuck::default()
        };
        assert!(tucked.at_newest(0));
        assert!(tucked.at_newest(2));
        // Reading back.
        assert!(!tucked.at_newest(3));
        assert!(!Tuck::default().at_newest(1));
        assert!(Tuck::default().at_newest(0));
        // Scrolled to tuck the prompt away, not drawn yet.
        let tucking = Tuck {
            armed: true,
            scrolled: true,
            ..Tuck::default()
        };
        assert!(tucking.at_newest(3));
    }

    #[test]
    fn a_wake_after_quiet_drains_at_once() {
        let start = Instant::now();
        let mut pace = DrainPace::default();
        assert_eq!(pace.wait(start), (NONE, NONE));
        pace.drained(start, true);
        pace.drawn();
        assert_eq!(pace.wait(start + MS(1)), (MS(3), NONE));
        assert_eq!(pace.wait(start + MS(4)), (NONE, NONE));
        assert_eq!(pace.wait(start + MS(900)), (NONE, NONE));
    }

    #[test]
    fn a_terminal_nobody_sees_drains_less_often() {
        let start = Instant::now();
        let mut pace = DrainPace::default();
        pace.drained(start, true);
        // A frame is still to come.
        pace.drained(start + MS(20), true);
        assert_eq!(pace.wait(start + MS(21)), (MS(3), NONE));
        // None came: what's urgent waits as on screen, the rest longer.
        pace.drained(start + MS(60), true);
        assert_eq!(pace.wait(start + MS(61)), (MS(3), MS(36)));
        assert_eq!(pace.wait(start + MS(70)), (NONE, MS(30)));
        assert_eq!(pace.wait(start + MS(100)), (NONE, NONE));
        // Shown again.
        pace.drawn();
        pace.drained(start + MS(120), true);
        assert_eq!(pace.wait(start + MS(120)), (MS(4), NONE));
        // Nothing to draw isn't a frame that never came.
        pace.drawn();
        pace.drained(start + MS(130), false);
        assert_eq!(pace.wait(start + MS(131)), (MS(3), NONE));
        pace.drained(start + MS(400), false);
        assert_eq!(pace.wait(start + MS(401)), (MS(3), NONE));
    }
}

#[cfg(test)]
mod restore_tests {
    use super::{without_rule, RESTORED_RULE};

    #[test]
    fn a_saved_rule_is_left_for_the_new_one() {
        let rule = format!("\u{1b}[0;2m── {RESTORED_RULE} ──\u{1b}[0m\r\n");
        assert_eq!(
            without_rule(&format!("one\r\ntwo\r\n{rule}")),
            "one\r\ntwo\r\n"
        );
        assert_eq!(without_rule(&rule), "");
        // Commands ran after it: it stays where it was.
        let later = format!("one\r\n{rule}$ ls\r\nfile\r\n");
        assert_eq!(without_rule(&later), later);
        assert_eq!(without_rule("plain\r\n"), "plain\r\n");
    }
}

#[cfg(test)]
mod mouse_report_tests {
    use super::mouse_report;

    #[test]
    fn sgr_and_normal_reports() {
        // A drag of the middle button with Control, then its release.
        assert_eq!(
            mouse_report(1 + 32 + 16, 4, 2, false, true),
            b"\x1b[<49;5;3M"
        );
        assert_eq!(mouse_report(1, 4, 2, true, true), b"\x1b[<1;5;3m");
        // The normal form: plus 32, a release as button 3, far cells clamped.
        assert_eq!(mouse_report(0, 0, 0, false, false), b"\x1b[M\x20\x21\x21");
        assert_eq!(mouse_report(1, 0, 0, true, false), b"\x1b[M\x23\x21\x21");
        assert_eq!(mouse_report(0, 400, 0, false, false)[4], 255);
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::*;

    #[test]
    fn a_plain_click_selects_only_once_it_drags() {
        assert!(matches!(
            press_selection(1, false),
            Press::Pending(SelectionKind::Simple)
        ));
        assert!(matches!(
            press_selection(1, true),
            Press::Pending(SelectionKind::Block)
        ));
        assert!(matches!(
            press_selection(2, false),
            Press::Now(SelectionKind::Semantic)
        ));
        assert!(matches!(
            press_selection(3, true),
            Press::Now(SelectionKind::Lines)
        ));
        assert!(!drag_begins((4, 2), (4, 2)));
        assert!(drag_begins((4, 2), (5, 2)));
        assert!(drag_begins((4, 2), (4, 3)));
    }

    #[test]
    fn wheel_notches_scroll_three_lines() {
        let cell = px(18.);
        assert_eq!(wheel_lines(ScrollDelta::Lines(point(0., 1.)), cell), 3.0);
        assert_eq!(wheel_lines(ScrollDelta::Lines(point(0., -2.)), cell), -6.0);
        assert_eq!(
            wheel_lines(ScrollDelta::Pixels(point(px(0.), px(36.))), cell),
            2.0
        );
    }
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn the_sticky_header_cuts_at_a_character_that_fits() {
        // Ten wide each, the é two bytes long.
        let text = "\u{276F} caf\u{e9} noir";
        let x = |index: usize| px(text[..index].chars().count() as f32 * 10.);
        let cut = |room: f32| &text[..header_cut(text, px(room), x)];
        assert_eq!(cut(60.), "\u{276F} caf\u{e9}");
        assert_eq!(cut(59.), "\u{276F} caf");
        assert_eq!(cut(500.), text);
        // Never less than its third character.
        assert_eq!(cut(0.), "\u{276F} c");
        assert_eq!(cut(-20.), "\u{276F} c");
    }

    fn cell(ch: char, flags: CellFlags) -> Cell {
        Cell {
            ch,
            fg: RgbColor::new(200, 200, 200),
            bg: RgbColor::new(0, 0, 0),
            flags,
            underline: None,
        }
    }

    fn grid(cells: Vec<Cell>, zero_width: &[(usize, &str)]) -> Grid {
        Grid {
            cols: cells.len(),
            rows: 1,
            cursor: None,
            cursor_at: (0, 0),
            selection: Vec::new(),
            matches: Vec::new(),
            cells,
            zero_width: zero_width
                .iter()
                .map(|(i, s)| (*i, s.to_string()))
                .collect(),
            images: Default::default(),
        }
    }

    #[test]
    fn rows_shape_by_font_and_map_glyphs_back_to_cells() {
        let none = CellFlags::empty();
        let g = grid(
            vec![
                cell('a', none),
                cell('e', none),
                cell('中', CellFlags::WIDE_CHAR),
                cell(' ', CellFlags::WIDE_CHAR_SPACER),
                cell(' ', none),
                cell('\u{2500}', none),
                cell('x', CellFlags::HIDDEN),
                cell('b', CellFlags::BOLD),
                cell('c', CellFlags::BOLD),
            ],
            &[(1, "\u{301}")],
        );
        let mut shaped = ShapedRow::default();
        assert!(shaped.gather(&g, 0, 0..g.cols, &gpui_kit::font("Menlo")));
        // Blanks, spacers, drawn lines and hidden cells aren't text; marks
        // stay with their base.
        assert_eq!(shaped.text, "ae\u{301}中bc");
        assert_eq!(
            shaped.runs.iter().map(|r| r.len).collect::<Vec<_>>(),
            vec!["ae\u{301}中".len(), 2]
        );
        assert_eq!(shaped.runs[1].font.weight, FontWeight::BOLD);
        assert_eq!(shaped.column(0), Some((0, true)));
        assert_eq!(shaped.column(1), Some((1, true)));
        // The mark is in column 1, but not its own character.
        assert_eq!(shaped.column(2), Some((1, false)));
        // The wide character starts at byte 4 and takes columns 2 and 3.
        assert_eq!(shaped.column(4), Some((2, true)));
        assert_eq!(shaped.column(7), Some((7, true)));
        assert_eq!(shaped.column(8), Some((8, true)));
        // One cell alone (under a block cursor).
        assert!(shaped.gather(&g, 0, 7..8, &gpui_kit::font("Menlo")));
        assert_eq!(shaped.text, "b");
        assert!(!shaped.gather(&g, 0, 4..6, &gpui_kit::font("Menlo")));
    }

    #[test]
    fn decorations_run_cell_by_cell() {
        let under = CellFlags::UNDERLINE;
        let mut colored = cell('d', under);
        colored.underline = Some(RgbColor::new(255, 0, 0));
        let cells = vec![
            cell('a', under),
            cell('b', under),
            cell('中', under | CellFlags::WIDE_CHAR),
            cell(' ', under | CellFlags::WIDE_CHAR_SPACER),
            cell('c', CellFlags::UNDERCURL),
            colored,
            cell('e', CellFlags::HYPERLINK),
            cell('f', CellFlags::DOUBLE_UNDERLINE),
        ];
        let spans = line_spans(&cells, |cell| {
            let color = cell
                .underline
                .map_or(cell_color(cell, None, 1.0), cell_hsla);
            Some((underline_kind(cell.flags)?, color))
        });
        let kinds: Vec<_> = spans.iter().map(|(s, e, (k, _))| (*s, *e, *k)).collect();
        assert_eq!(
            kinds,
            vec![
                // Through the wide character's second cell.
                (0, 4, UnderlineKind::Single),
                (4, 5, UnderlineKind::Curly),
                // Its own color starts a new run.
                (5, 6, UnderlineKind::Single),
                // A link isn't underlined until the pointer is on it.
                (7, 8, UnderlineKind::Double),
            ]
        );
        assert_eq!(
            underline_kind(CellFlags::DOTTED_UNDERLINE),
            Some(UnderlineKind::Dotted)
        );
        assert_eq!(
            underline_kind(CellFlags::DASHED_UNDERLINE),
            Some(UnderlineKind::Dashed)
        );
    }

    #[test]
    fn dashes_follow_the_view_not_the_run() {
        // Dots 1 long every 3, from 0: a run from 4 to 11 gets 6..7 and
        // 9..10; dashes 4 long every 6 are cut at both ends.
        assert_eq!(
            dashes(4.0..11.0, 1.0, 3.0).collect::<Vec<_>>(),
            vec![(6.0, 7.0), (9.0, 10.0)]
        );
        assert_eq!(
            dashes(2.0..15.0, 4.0, 6.0).collect::<Vec<_>>(),
            vec![(2.0, 4.0), (6.0, 10.0), (12.0, 15.0)]
        );
    }

    #[test]
    fn chips_use_whole_point_sizes() {
        assert_eq!(chip_font_size(px(14.)), px(12.));
        assert_eq!(chip_font_size(px(13.)), px(11.));
        assert_eq!(chip_font_size(px(15.)), px(13.));
    }

    fn hsla_to_rgb(c: Hsla) -> RgbColor {
        let rgba: Rgba = c.into();
        RgbColor::new(
            (rgba.r * 255.0).round() as u8,
            (rgba.g * 255.0).round() as u8,
            (rgba.b * 255.0).round() as u8,
        )
    }

    #[test]
    fn cell_color_orders_bold_inverse_dim_and_minimum_contrast() {
        let mut palette = [RgbColor::new(0, 0, 0); 16];
        // Normal blue (low contrast on dark bg) and bright blue (high contrast).
        palette[4] = RgbColor::new(30, 50, 120);
        palette[12] = RgbColor::new(110, 165, 255);
        // Normal yellow (high contrast on light bg) and bright yellow (low contrast on light bg).
        palette[3] = RgbColor::new(130, 95, 0);
        palette[11] = RgbColor::new(240, 230, 110);

        let dark_bg = RgbColor::new(20, 22, 30);
        let light_bg = RgbColor::new(248, 250, 253);

        // 1. BOLD + bold_is_bright promotes ANSI 0..8 -> 8..16 BEFORE contrast
        //    check: normal blue upgrades cleanly to bright blue (unchanged since
        //    bright blue already passes 4.5:1 on dark_bg).
        let bold_blue = Cell {
            ch: 'a',
            fg: palette[4],
            bg: dark_bg,
            flags: CellFlags::BOLD,
            underline: None,
        };
        let rendered = cell_color(&bold_blue, Some(&palette), 4.5);
        assert_eq!(hsla_to_rgb(rendered), palette[12]);

        //    Promoted bright yellow on light_bg fails 4.5:1, so minimum_contrast
        //    must still adjust the promoted color to meet 4.5:1.
        let bold_yellow = Cell {
            ch: 'y',
            fg: palette[3],
            bg: light_bg,
            flags: CellFlags::BOLD,
            underline: None,
        };
        let rendered_y = cell_color(&bold_yellow, Some(&palette), 4.5);
        assert!(TerminalBackend::contrast_ratio(hsla_to_rgb(rendered_y), light_bg) >= 4.5);

        // 2. INVERSE swaps fg and bg BEFORE contrast adjustment: the painted
        //    background (cell.fg) stays untouched while the painted foreground
        //    (cell.bg) is adjusted against it.
        let inverse_cell = Cell {
            ch: 'i',
            fg: RgbColor::new(40, 50, 80), // painted bg
            bg: RgbColor::new(50, 55, 70), // painted fg (low contrast!)
            flags: CellFlags::INVERSE,
            underline: None,
        };
        let (inv_fg, inv_bg) = resolve_cell_pair(&inverse_cell, None);
        assert_eq!(inv_bg, RgbColor::new(40, 50, 80));
        assert_eq!(inv_fg, RgbColor::new(50, 55, 70));
        let rendered_inv = cell_color(&inverse_cell, None, 4.5);
        assert!(TerminalBackend::contrast_ratio(hsla_to_rgb(rendered_inv), inv_bg) >= 4.5);

        //    BOLD | INVERSE promotes cell.fg BEFORE swapping, so the painted
        //    background becomes the bright twin.
        let bold_inv = Cell {
            ch: 'b',
            fg: palette[4],
            bg: dark_bg,
            flags: CellFlags::BOLD | CellFlags::INVERSE,
            underline: None,
        };
        let (_, bold_inv_bg) = resolve_cell_pair(&bold_inv, Some(&palette));
        assert_eq!(bold_inv_bg, palette[12]);

        // 3. DIM preserves 0.6 alpha when the composited dim color already passes
        //    minimum_contrast, and raises contrast when dimming would drop below it.
        let dim_high = Cell {
            ch: 'd',
            fg: RgbColor::new(240, 240, 245),
            bg: dark_bg,
            flags: CellFlags::DIM,
            underline: None,
        };
        let rendered_dim_high = cell_color(&dim_high, None, 3.0);
        assert!((rendered_dim_high.a - 0.6).abs() < 0.01);
        let composited_high =
            blend_over(hsla_to_rgb(rendered_dim_high), dark_bg, rendered_dim_high.a);
        assert!(TerminalBackend::contrast_ratio(composited_high, dark_bg) >= 3.0);

        let dim_low = Cell {
            ch: 'm',
            fg: RgbColor::new(105, 110, 120), // passes 3.0 undimmed, fails 3.0 when dimmed
            bg: dark_bg,
            flags: CellFlags::DIM,
            underline: None,
        };
        assert!(TerminalBackend::contrast_ratio(dim_low.fg, dark_bg) >= 3.0);
        assert!(
            TerminalBackend::contrast_ratio(blend_over(dim_low.fg, dark_bg, 0.6), dark_bg) < 3.0
        );
        let rendered_dim_low = cell_color(&dim_low, None, 3.0);
        let composited_low = blend_over(hsla_to_rgb(rendered_dim_low), dark_bg, rendered_dim_low.a);
        assert!(TerminalBackend::contrast_ratio(composited_low, dark_bg) >= 3.0);

        // 4. INVERSE | DIM evaluates dimmed foreground against the swapped bg.
        let inv_dim = Cell {
            ch: 'x',
            fg: RgbColor::new(220, 225, 235), // painted bg (light)
            bg: RgbColor::new(115, 120, 130), // painted fg: passes undimmed (~3.1), fails dimmed
            flags: CellFlags::INVERSE | CellFlags::DIM,
            underline: None,
        };
        let (_, inv_dim_bg) = resolve_cell_pair(&inv_dim, None);
        let rendered_inv_dim = cell_color(&inv_dim, None, 3.0);
        let composited_inv_dim = blend_over(
            hsla_to_rgb(rendered_inv_dim),
            inv_dim_bg,
            rendered_inv_dim.a,
        );
        assert!(TerminalBackend::contrast_ratio(composited_inv_dim, inv_dim_bg) >= 3.0);

        // 5. Intentional hidden (fg == bg) and HIDDEN flag are preserved.
        let same = Cell {
            ch: 's',
            fg: dark_bg,
            bg: dark_bg,
            flags: CellFlags::DIM,
            underline: None,
        };
        assert_eq!(hsla_to_rgb(cell_color(&same, None, 4.5)), dark_bg);
        let hidden = Cell {
            ch: 'h',
            fg: RgbColor::new(255, 255, 255),
            bg: dark_bg,
            flags: CellFlags::HIDDEN,
            underline: None,
        };
        assert_eq!(cell_color(&hidden, None, 4.5).a, 0.0);
    }

    #[test]
    fn selection_color_respects_theme_and_keeps_text_legible() {
        for name in impulse_kit::theme::builtin_theme_names() {
            let theme = impulse_kit::theme::builtin_theme(name).unwrap();
            let raw = KitRgba::from_hex(&theme.selection);
            let bg = KitRgba::from_hex(&theme.terminal_bg);
            let fg = KitRgba::from_hex(&theme.terminal_fg);

            let sel = terminal_selection_color(&theme, false);
            assert!(
                (sel.r - raw.r).abs() < 1e-4
                    && (sel.g - raw.g).abs() < 1e-4
                    && (sel.b - raw.b).abs() < 1e-4,
                "{name}"
            );
            assert!(sel.a >= 0.14 && sel.a <= 0.55, "{name}: alpha {}", sel.a);
            let ratio = fg.contrast_ratio(bg.mix(sel, sel.a));
            assert!(ratio >= 3.5, "{name}: selection contrast {ratio:.2} < 3.5");

            let sel_hc = terminal_selection_color(&theme, true);
            let ratio_hc = fg.contrast_ratio(bg.mix(sel_hc, sel_hc.a));
            assert!(
                ratio_hc >= fg.contrast_ratio(bg).min(4.5) - 0.01,
                "{name} (high contrast): selection contrast {ratio_hc:.2}"
            );
        }

        // Opaque hostile selection (#ffffff over dark bg with light fg) is
        // converted to a translucent wash and guarded for legibility.
        let mut custom = impulse_kit::theme::builtin_theme("tokyo-night").unwrap();
        custom.selection = "#ffffff".into();
        custom.terminal_bg = "#303030".into();
        custom.terminal_fg = "#cccccc".into();
        let sel = terminal_selection_color(&custom, false);
        assert!(
            sel.a < 0.35,
            "expected contrast guard to lower alpha, got {}",
            sel.a
        );
        let bg = KitRgba::from_hex(&custom.terminal_bg);
        let fg = KitRgba::from_hex(&custom.terminal_fg);
        assert!(fg.contrast_ratio(bg.mix(sel, sel.a)) >= 3.5);
    }

    #[test]
    fn block_cursor_text_is_readable_for_every_builtin_theme() {
        for name in impulse_kit::theme::builtin_theme_names() {
            let theme = impulse_kit::theme::builtin_theme(name).unwrap();
            let cursor = KitRgba::from_hex(&theme.cursor);
            let text_rgba: Rgba = block_cursor_text_color(cursor).into();
            let text = KitRgba::new(text_rgba.r, text_rgba.g, text_rgba.b, text_rgba.a);
            assert!(
                text.contrast_ratio(cursor) >= 4.5,
                "{name}: cursor text contrast {:.2} < 4.5",
                text.contrast_ratio(cursor)
            );
        }
    }

    #[test]
    fn strip_agent_title_spinners_handles_agent_tuis_and_preserves_paths() {
        // Claude Code quadrant, star, and middle-dot spinners stabilize to the task title.
        for prefix in [
            "◐", "◓", "◑", "◒", "✳", "✽", "✶", "✢", "✻", "✼", "❇", "✦", "✧", "∗", "·",
        ] {
            let raw = format!("{prefix} Fix GPU rendering");
            assert_eq!(strip_agent_title_spinners(&raw), "Fix GPU rendering");
        }
        // Arc and clock spinners.
        for prefix in ["◜", "◝", "◞", "◟", "◰", "◴", "◷"] {
            let raw = format!("{prefix} Thinking");
            assert_eq!(strip_agent_title_spinners(&raw), "Thinking");
        }
        // Gemini CLI / Codex / Pi Braille spinners (including blank Braille U+2800).
        for prefix in [
            "\u{2800}", "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "⠿",
        ] {
            let raw = format!(" {prefix} Refactor chrome parts ");
            assert_eq!(strip_agent_title_spinners(&raw), "Refactor chrome parts");
        }
        // Trailing spinners.
        assert_eq!(
            strip_agent_title_spinners("Running tests ⠋"),
            "Running tests"
        );
        assert_eq!(
            strip_agent_title_spinners("◐ Compiling crate ◓"),
            "Compiling crate"
        );
        // File paths, hyphens, slashes, backslashes, and ASCII ellipses are untouched.
        assert_eq!(
            strip_agent_title_spinners("/home/user/foo-bar..."),
            "/home/user/foo-bar..."
        );
        assert_eq!(
            strip_agent_title_spinners(r"C:\src\foo-bar\main.rs"),
            r"C:\src\foo-bar\main.rs"
        );
        assert_eq!(
            strip_agent_title_spinners("✳ /home/user/foo-bar..."),
            "/home/user/foo-bar..."
        );
        // Pure-spinner titles collapse cleanly to empty string.
        assert_eq!(strip_agent_title_spinners("⠋"), "");
        assert_eq!(strip_agent_title_spinners("  ◐ ✳ \u{2800}  "), "");
    }

    #[test]
    fn vertical_slack_anchors_bottom_row_above_input_bar_without_gap() {
        let m = Metrics {
            width: px(8.),
            height: px(19.),
            font_size: px(13.),
            ascent: px(14.),
            descent: px(5.),
        };
        // Across an entire row's worth of pane heights, the bottom of the
        // last row stays pinned within 1pt of `bounds_height - BOTTOM_PADDING`
        // when the input bar is shown (no 12..31pt dead gap).
        for h in 400..425 {
            let area = size(px(800.), px(h as f32));
            let (_, rows) = grid_size(area, m, true);
            let slack = vertical_slack(area.height, m.height, rows as usize, true);
            let bottom_of_last_row = px(PADDING) + slack + m.height * rows as f32;
            let gap = f32::from(area.height - bottom_of_last_row);
            assert!(
                (BOTTOM_PADDING..BOTTOM_PADDING + 1.0).contains(&gap),
                "height={h} rows={rows} slack={slack:?} gap={gap}"
            );
        }
        // Without the input bar (alt-screen / TUI), slack is split evenly
        // between top and bottom padding.
        let area = size(px(800.), px(422.)); // (422 - 24) / 19 = 20 rem 18
        let (_, rows) = grid_size(area, m, false);
        assert_eq!(rows, 20);
        let slack = vertical_slack(area.height, m.height, rows as usize, false);
        assert_eq!(slack, px(9.));
    }

    #[test]
    fn block_wash_meets_pane_edges_without_leaving_dark_strips() {
        // Middle block: stays between its own row borders.
        assert_eq!(
            block_wash_y(px(0.), px(600.), px(100.), px(220.), false, false),
            (px(100.), px(220.))
        );
        // Bottom block above the input bar: extends across bottom padding to
        // meet the input bar hairline.
        assert_eq!(
            block_wash_y(px(0.), px(600.), px(400.), px(592.), false, true),
            (px(400.), px(600.))
        );
        // Tall block continuing above the viewport: extends up to pane top
        // behind the sticky header.
        assert_eq!(
            block_wash_y(px(0.), px(600.), px(28.), px(592.), true, true),
            (px(0.), px(600.))
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod line_gap_tests {
    use super::line_gap;

    #[test]
    fn leading_comes_from_core_text_by_family() {
        // Menlo and SF Mono have none; a family CoreText lacks has no say.
        assert_eq!(line_gap("Menlo", 13.), Some(0.0));
        assert_eq!(line_gap(".AppleSystemUIFontMonospaced", 13.), Some(0.0));
        assert_eq!(line_gap("No Such Family 4f2a", 13.), None);
        // Times has one.
        assert!(line_gap("Times New Roman", 13.).is_some_and(|gap| gap > 0.0));
    }
}
