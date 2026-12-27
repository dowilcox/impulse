use super::*;

/// Where each row is drawn, below the padding: the blank lines a shell
/// prints around its prompt, between two blocks, shrink to one `BLOCK_GAP`
/// (the Swift renderer's `collapsedRows`), and a block's separator sits in
/// the middle of that gap, so every block has the same room above and
/// below. Swift only collapses rows between a block's end mark and the
/// next prompt mark; blank rows ending the block above (a shell printing
/// its spacer before Impulse's marks) or starting the block below (a
/// prompt that begins with a newline) count too, so the spacing is even
/// whichever way the shell prints it.
#[derive(Clone, Default)]
pub(crate) struct RowLayout {
    /// Each row's top, and the content's bottom edge last.
    pub(super) tops: Vec<Pixels>,
    pub(super) collapsed: Vec<bool>,
    pub(super) height: Pixels,
}

impl RowLayout {
    pub(super) fn new(height: Pixels, collapsed: Vec<bool>) -> Self {
        let mut tops = Vec::with_capacity(collapsed.len() + 1);
        let mut y = px(0.);
        let mut previous = false;
        for &gap in &collapsed {
            tops.push(y);
            // A run of collapsed rows takes one gap in all.
            y += match (gap, previous) {
                (false, _) => height,
                (true, false) => px(BLOCK_GAP),
                (true, true) => px(0.),
            };
            previous = gap;
        }
        tops.push(y);
        Self {
            tops,
            collapsed,
            height,
        }
    }

    /// The blank padding rows between blocks that collapse, among those
    /// up to `last`: the blank rows ending the block above, the rows
    /// between the two and the blank rows starting the block below, when
    /// there are at most `MAX_PADDING_ROWS` of them.
    /// Rows under an image (`covered`) aren't blank.
    pub(super) fn collapsed_rows(
        grid: &Grid,
        overlay: &BlockOverlay,
        last: i32,
        covered: &[bool],
    ) -> Vec<bool> {
        let mut collapsed = vec![false; grid.rows];
        if last < 0 {
            return collapsed;
        }
        let rows = grid.rows as i32;
        let blank = |row: i32| {
            row >= 0
                && row < rows
                && grid.is_blank_row(row as usize)
                && !covered.get(row as usize).copied().unwrap_or(false)
        };
        for pair in overlay.blocks.windows(2) {
            let (above, below) = (&pair[0], &pair[1]);
            // Each block keeps its first and last row.
            let mut from = above.end_row + 1;
            while from - 1 > above.start_row && blank(from - 1) {
                from -= 1;
            }
            let mut to = below.start_row;
            while to < below.end_row && blank(to) {
                to += 1;
            }
            if to <= from || to - from > MAX_PADDING_ROWS {
                continue;
            }
            for row in from.max(0)..to.min(last + 1) {
                if blank(row) {
                    collapsed[row as usize] = true;
                }
            }
        }
        collapsed
    }

    pub(super) fn is_collapsed(&self, row: usize) -> bool {
        self.collapsed.get(row).copied().unwrap_or(false)
    }

    /// A block's first and last rows that are drawn, from its rows
    /// `start..=end` (its blank padding may be collapsed).
    pub(super) fn first_shown(&self, start: usize, end: usize) -> usize {
        (start..=end)
            .find(|row| !self.is_collapsed(*row))
            .unwrap_or(start)
    }

    pub(super) fn last_shown(&self, start: usize, end: usize) -> usize {
        (start..=end)
            .rev()
            .find(|row| !self.is_collapsed(*row))
            .unwrap_or(end)
    }

    /// Row `row`'s top.
    pub(super) fn top(&self, row: usize) -> Pixels {
        match self.tops.len() {
            0 => self.height * row as f32,
            n if row < n => self.tops[row],
            n => self.tops[n - 1] + self.height * (row + 1 - n) as f32,
        }
    }

    /// What row `row` takes: nothing, or a run's one gap, when collapsed.
    pub(super) fn height_of(&self, row: usize) -> Pixels {
        self.top(row + 1) - self.top(row)
    }

    /// A block's top edge, where its separator goes: in the middle of the
    /// collapsed gap above it, if there is one.
    pub(super) fn border(&self, row: usize) -> Pixels {
        if row > 0 && self.is_collapsed(row - 1) {
            self.top(row) - px(BLOCK_GAP / 2.)
        } else {
            self.top(row)
        }
    }

    /// A block's bottom edge, when its last row is `row`: down to the
    /// middle of the collapsed gap below it, so its wash meets the next
    /// block's separator.
    pub(super) fn bottom(&self, row: usize) -> Pixels {
        let bottom = self.top(row) + self.height;
        if self.is_collapsed(row + 1) {
            bottom + px(BLOCK_GAP / 2.)
        } else {
            bottom
        }
    }

    /// The row drawn at `y`; a collapsed gap counts as the row below it.
    pub(super) fn row_at(&self, y: Pixels) -> usize {
        let rows = self.tops.len().saturating_sub(1);
        if rows == 0 {
            return (f32::from(y) / f32::from(self.height)).floor().max(0.) as usize;
        }
        let row = self.tops[..rows]
            .partition_point(|top| *top <= y)
            .saturating_sub(1);
        if self.is_collapsed(row) {
            (row..rows).find(|r| !self.is_collapsed(*r)).unwrap_or(row)
        } else if row + 1 == rows && y >= self.tops[rows] {
            // Below the content, rows keep their height.
            row + 1 + (f32::from(y - self.tops[rows]) / f32::from(self.height)).floor() as usize
        } else {
            row
        }
    }
}

/// Everything a frame paints, worked out before painting.
pub(super) struct Frame {
    pub(super) grid: Option<Rc<Grid>>,
    pub(super) overlay: BlockOverlay,
    pub(super) mode: TerminalMode,
    pub(super) metrics: Metrics,
    pub(super) font: Font,
    pub(super) theme: ResolvedTheme,
    pub(super) accent: KitRgba,
    pub(super) selection: KitRgba,
    pub(super) focused: bool,
    pub(super) hide_cursor: bool,
    pub(super) bar_shown: bool,
    pub(super) blink_on: bool,
    pub(super) cursor_shape: String,
    pub(super) marked: Option<String>,
    /// Block decorations are on and no program owns the grid.
    pub(super) decorate: bool,
    /// Rows drawn: those above the prompt the input bar stands in for.
    pub(super) draw_rows: usize,
    pub(super) base_offset: Pixels,
    pub(super) y_offset: Pixels,
    /// The screen's rows, when the view is scrolled by a part of one.
    pub(super) cut_to: Option<usize>,
    pub(super) layout: RowLayout,
    /// Blocks moved to or selected (accent wash and stripe).
    pub(super) emphasized: HashSet<u64>,
    pub(super) bookmarks: HashSet<u64>,
    pub(super) hovered: Option<u64>,
    pub(super) hover_link: Option<HoverLink>,
    /// Hint targets: row, columns, label, and whether it fits what's typed.
    pub(super) hints: Vec<(usize, usize, usize, String, bool)>,
    /// The 16 ANSI colors, when bold text in one of the first 8 takes its
    /// bright twin (`terminal_bold_is_bright`).
    pub(super) bright_bold: Option<[RgbColor; 16]>,
    /// Minimum WCAG contrast ratio (1.0–21.0) enforced on rendered cells after
    /// BOLD-is-bright, INVERSE, and DIM.
    pub(super) minimum_contrast: f32,
    /// Images programs show, when there are any.
    pub(super) images: Option<FrameImages>,
    /// Image textures no longer shown, to give back to the GPU.
    pub(super) stale_images: Vec<std::sync::Arc<gpui_kit::RenderImage>>,
}

impl Frame {
    /// Whether blocks are marked out.
    pub(super) fn decorates(&self) -> bool {
        self.decorate && !self.overlay.alt_screen && !self.mode.contains(TerminalMode::ALT_SCREEN)
    }

    /// The sticky header: "❯ command" (cut to fit) and the block's status
    /// on a bar over the top row, with the failed or running stripe.
    pub(super) fn paint_sticky_header(
        &self,
        block: &impulse_terminal::BlockOverlayRegion,
        command: &str,
        bounds: Bounds<Pixels>,
        (muted, red): (KitRgba, KitRgba),
        window: &mut Window,
        cx: &mut App,
    ) {
        let m = self.metrics;
        let bar_height = header_height(m.height);
        let top = bounds.origin.y;
        window.paint_quad(fill(
            Bounds::new(bounds.origin, size(bounds.size.width, bar_height)),
            cell_hsla(rgb_color(&self.theme.terminal_bg)),
        ));
        window.paint_quad(fill(
            Bounds::new(
                point(bounds.origin.x, top + bar_height - px(1.)),
                size(bounds.size.width, px(1.)),
            ),
            rgba(muted.opacity(0.28)),
        ));
        if block.failed || block.is_running {
            let color = if block.failed { red } else { self.accent };
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.origin.x + px(3.), top),
                    size(px(3.), bar_height),
                ),
                rgba(color),
            ));
        }
        let shape = |text: String, font_size: Pixels, color: Hsla, window: &mut Window| {
            let text: SharedString = text.into();
            let run = TextRun {
                len: text.len(),
                font: self.font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text, font_size, &[run], None)
        };
        // The command and its status share the bar's baseline, a row's
        // text's distance down.
        let baseline = top + px(3.) + m.ascent;
        let mut status_width = px(0.);
        if let Some(status) = block_chip_text(block.exit_code, block.duration_ms) {
            let color: Hsla = if block.failed {
                rgba(red).into()
            } else {
                rgba(muted).into()
            };
            let line = shape(status, chip_font_size(m.font_size), color, window);
            status_width = line.width;
            let x = bounds.origin.x + bounds.size.width - px(PADDING) - line.width;
            paint_on_baseline(&line, point(x, baseline), window, cx);
        }
        let room = bounds.size.width - px(PADDING * 2.) - status_width - px(16.);
        // No more of the command is shaped than could fit, its characters
        // half a cell wide; then it's cut where the shaped text runs out of
        // room.
        let most = ((room / m.width).max(1.) * 2.) as usize + 3;
        let full: String = ['\u{276F}', ' ']
            .into_iter()
            .chain(command.chars())
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(most)
            .collect();
        let whole = full.chars().count() < most;
        let mut line = shape(full.clone(), m.font_size, rgba(muted).into(), window);
        if !whole || line.width > room {
            let end = header_cut(&full, room - m.width, |index| line.x_for_index(index));
            let cut = format!("{}\u{2026}", &full[..end]);
            line = shape(cut, m.font_size, rgba(muted).into(), window);
        }
        paint_on_baseline(
            &line,
            point(bounds.origin.x + px(PADDING), baseline),
            window,
            cx,
        );
    }

    /// Painted in layers, one over the other: backgrounds, images under the
    /// text, matches and the selection, the text, its underlines, images
    /// over it, then the cursor, chips, the sticky header and hints. Outside
    /// a layer GPUI looks up what each glyph overlaps on its own, which
    /// costs a full grid several milliseconds. In one it draws quads, then
    /// paths, then glyphs, then images, whatever order they were painted
    /// in, so what must cover text needs a layer after the text's.
    pub(super) fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let bg = rgb_color(&self.theme.terminal_bg);
        let Some(grid) = &self.grid else {
            window.paint_quad(fill(bounds, cell_hsla(bg)));
            return;
        };
        // Scrolled by a part of a row, the first and last rows are cut off
        // where whole ones end.
        let Some(screen) = self.cut_to else {
            self.paint_rows(grid, bounds, window, cx);
            return self.paint_pinned(grid, bounds, window, cx);
        };
        window.paint_quad(fill(bounds, cell_hsla(bg)));
        let rows = gpui_kit::ContentMask {
            bounds: Bounds::new(
                bounds.origin + point(px(0.), px(PADDING) + self.base_offset),
                size(bounds.size.width, self.metrics.height * screen as f32),
            ),
        };
        window.with_content_mask(Some(rows), |window| {
            self.paint_rows(grid, bounds, window, cx)
        });
        self.paint_pinned(grid, bounds, window, cx)
    }

    pub(super) fn paint_rows(
        &self,
        grid: &Grid,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bg = rgb_color(&self.theme.terminal_bg);
        let rows = self.draw_rows.min(grid.rows);
        let m = self.metrics;
        let origin = bounds.origin + point(px(PADDING), px(PADDING) + self.y_offset);
        let layout = &self.layout;
        let cell_origin =
            |row: usize, col: usize| origin + point(m.width * col as f32, layout.top(row));
        // A block's whole height, separator to separator; blocks continuing
        // past the top edge meet the sticky header/pane top, and the bottom
        // block above the input bar meets its top hairline cleanly.
        let bounds_bottom = bounds.origin.y + bounds.size.height;
        let block_bounds = |start: usize, end: usize, extends_top: bool, extends_bottom: bool| {
            let (top, bottom) = block_wash_y(
                bounds.origin.y,
                bounds_bottom,
                origin.y + layout.border(start),
                origin.y + layout.bottom(end),
                extends_top,
                extends_bottom,
            );
            Bounds::new(
                point(bounds.origin.x, top),
                size(bounds.size.width, (bottom - top).max(px(0.))),
            )
        };
        let muted = KitRgba::from_hex(&self.theme.fg_muted);
        let red = KitRgba::from_hex(&self.theme.red);
        let fg = KitRgba::from_hex(&self.theme.fg);
        let decorate = self.decorates();
        let block_rows = |start: i32, end: i32| {
            let start = start.max(0) as usize;
            let end = (end.max(0) as usize).min(rows.saturating_sub(1));
            (start < rows).then_some(start..=end)
        };

        window.paint_layer(bounds, |window| {
            window.paint_quad(fill(bounds, cell_hsla(bg)));

            // Block washes under everything: the hovered block, the one moved
            // to or selected, failed ones.
            if decorate {
                for block in &self.overlay.blocks {
                    let emphasized = self.emphasized.contains(&block.id);
                    let color = if emphasized {
                        self.accent.opacity(0.09)
                    } else if block.failed {
                        red.opacity(0.07)
                    } else if self.hovered == Some(block.id) {
                        fg.opacity(0.05)
                    } else {
                        continue;
                    };
                    if let Some(range) = block_rows(block.start_row, block.end_row) {
                        let (start, end) = (*range.start(), *range.end());
                        let extends_top = block.start_row < 0;
                        let extends_bottom = self.cut_to.is_none()
                            && ((self.bar_shown && end + 1 == rows)
                                || block.end_row >= rows as i32);
                        window.paint_quad(fill(
                            block_bounds(
                                layout.first_shown(start, end),
                                layout.last_shown(start, end),
                                extends_top,
                                extends_bottom,
                            ),
                            rgba(color),
                        ));
                    }
                }
            }

            // Cell backgrounds, in runs.
            for row in (0..rows).filter(|r| !layout.is_collapsed(*r)) {
                let mut col = 0;
                while col < grid.cols {
                    let cell = grid.cell(row, col);
                    let span = if cell.flags.contains(CellFlags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    };
                    let cell_bg = resolve_cell_pair(cell, self.bright_bold.as_ref()).1;
                    if cell.flags.contains(CellFlags::WIDE_CHAR_SPACER) || cell_bg == bg {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    col += span;
                    while col < grid.cols {
                        let next = grid.cell(row, col);
                        let next_bg = resolve_cell_pair(next, self.bright_bold.as_ref()).1;
                        if next_bg != cell_bg {
                            break;
                        }
                        col += 1;
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            cell_origin(row, start),
                            size(m.width * (col - start) as f32, m.height),
                        ),
                        cell_hsla(cell_bg),
                    ));
                }
            }
        });

        // Images under the text (a negative z-index).
        let cell = (f32::from(m.width), f32::from(m.height));
        // A viewport row's top, rows above the viewport included.
        let row_top = |row: i32| {
            if row < 0 {
                origin.y + layout.top(0) + m.height * row as f32
            } else {
                origin.y + layout.top(row as usize)
            }
        };
        // From the first row drawn to the last: what's scrolled out of
        // view stays out, even where the rows are anchored to the bar.
        let image_clip = Bounds::from_corners(
            point(bounds.origin.x, origin.y),
            point(
                bounds.origin.x + bounds.size.width,
                origin.y + layout.top(rows),
            ),
        );
        let paint_placements = |under: bool, window: &mut Window| {
            let Some(images) = &self.images else { return };
            for p in images
                .layer
                .placements
                .iter()
                .filter(|p| (p.z < 0) == under)
            {
                let at = point(origin.x + m.width * p.col as f32, row_top(p.row));
                // A layer each: in one, overlapping images are drawn in
                // the order of their textures, not their z-index.
                window.paint_layer(bounds, |window| {
                    terminal_images::paint_placement(p, images, at, cell, image_clip, window)
                });
            }
        };
        paint_placements(true, window);

        // Search matches, then the selection.
        let paint_spans = |spans: &[Span], color: Hsla, window: &mut Window| {
            for span in spans
                .iter()
                .filter(|s| s.row < rows && !layout.is_collapsed(s.row))
            {
                let end = span.end.min(grid.cols.saturating_sub(1));
                if end < span.start {
                    continue;
                }
                window.paint_quad(fill(
                    Bounds::new(
                        cell_origin(span.row, span.start),
                        size(m.width * (end - span.start + 1) as f32, m.height),
                    ),
                    color,
                ));
            }
        };
        let yellow = KitRgba::from_hex(&self.theme.yellow);
        window.paint_layer(bounds, |window| {
            paint_spans(&grid.matches, rgba(yellow.opacity(0.35)).into(), window);
            paint_spans(&grid.selection, rgba(self.selection).into(), window);

            // Block separators, stripes and bookmark ribbons.
            if decorate {
                for block in &self.overlay.blocks {
                    if let Some(range) =
                        block_rows(block.start_row, block.end_row).filter(|_| block.start_row > 0)
                    {
                        // A hairline just above the block's top edge.
                        let row = layout.first_shown(*range.start(), *range.end());
                        let y = px(f32::from(origin.y + layout.border(row)).round()) - px(1.);
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.))),
                            rgba(muted.opacity(0.28)),
                        ));
                    }
                    let emphasized = self.emphasized.contains(&block.id);
                    if block.failed || block.is_running || emphasized {
                        let color = if block.failed { red } else { self.accent };
                        if let Some(range) = block_rows(block.start_row, block.end_row) {
                            let (start, end) = (
                                layout.first_shown(*range.start(), *range.end()),
                                layout.last_shown(*range.start(), *range.end()),
                            );
                            let stripe_top = if block.start_row < 0 {
                                bounds.origin.y
                            } else {
                                origin.y + layout.top(start)
                            };
                            let stripe_bottom = origin.y + layout.top(end) + m.height;
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(bounds.origin.x + px(3.), stripe_top),
                                    size(px(3.), (stripe_bottom - stripe_top).max(px(0.))),
                                ),
                                rgba(color),
                            ));
                        }
                    }
                    if self.bookmarks.contains(&block.id)
                        && block.start_row >= 0
                        && (block.start_row as usize) < rows
                    {
                        // A ribbon hanging from the block's top edge in the
                        // right margin.
                        let end = (block.end_row.max(0) as usize).min(rows.saturating_sub(1));
                        let row = layout.first_shown(block.start_row as usize, end);
                        let top = origin.y + layout.border(row);
                        let width = px(7.0f32.min((PADDING - 2.).max(4.)));
                        let left = bounds.origin.x + bounds.size.width - (px(PADDING) + width) / 2.;
                        let mut ribbon = gpui_kit::PathBuilder::fill();
                        ribbon.move_to(point(left, top));
                        ribbon.line_to(point(left + width, top));
                        ribbon.line_to(point(left + width, top + m.height));
                        ribbon.line_to(point(left + width / 2., top + m.height - px(4.)));
                        ribbon.line_to(point(left, top + m.height));
                        ribbon.close();
                        if let Ok(path) = ribbon.build() {
                            window.paint_path(path, rgba(self.accent));
                        }
                    }
                }
            }
        });

        // Text: each row shaped once, each glyph painted at its own cell
        // on the row's baseline (Swift's `drawTextRun`), whatever the
        // font's advances; then underlines and strikethroughs, cell by
        // cell. Lines and blocks are drawn, so neighbouring cells meet.
        window.paint_layer(bounds, |window| {
            let mut shaped = ShapedRow::default();
            for row in (0..rows).filter(|r| !layout.is_collapsed(*r)) {
                for col in 0..grid.cols {
                    let cell = grid.cell(row, col);
                    if crate::terminal::glyphs::is_geometric(cell.ch) {
                        crate::terminal::glyphs::paint(
                            cell.ch,
                            Bounds::new(cell_origin(row, col), size(m.width, m.height)),
                            cell_color(cell, self.bright_bold.as_ref(), self.minimum_contrast),
                            window,
                        );
                    }
                }
                self.paint_text(&mut shaped, grid, row, 0..grid.cols, None, origin, window);
            }
        });
        window.paint_layer(bounds, |window| {
            for row in (0..rows).filter(|r| !layout.is_collapsed(*r)) {
                self.paint_decorations(grid, row, origin, bounds, window);
            }
        });

        // Images over the text: placeholder cells' parts of them, then the
        // direct placements.
        if let Some(images) = self.images.as_ref().filter(|_| !grid.images.is_empty()) {
            window.paint_layer(bounds, |window| {
                let mut cells = Vec::with_capacity(grid.cols);
                for row in (0..rows).filter(|r| !layout.is_collapsed(*r)) {
                    cells.clear();
                    cells.extend((0..grid.cols).map(|col| grid.image_cell(row, col)));
                    for (col, len, first) in terminal_images::placeholder_runs(&cells) {
                        let at = cell_origin(row, col);
                        terminal_images::paint_placeholders(
                            &first, len, images, at, cell, image_clip, window,
                        );
                    }
                }
            });
        }
        paint_placements(false, window);

        window.paint_layer(bounds, |window| {
            // The link under the pointer, underlined in the cursor color.
            if let Some(link) = self.hover_link.as_ref().filter(|l| l.row < rows) {
                let at = cell_origin(link.row, link.start_col) + point(px(0.), m.height - px(1.));
                window.paint_quad(fill(
                    Bounds::new(
                        at,
                        size(m.width * (link.end_col - link.start_col) as f32, px(1.)),
                    ),
                    cell_hsla(rgb_color(&self.theme.cursor)),
                ));
            }

            // The cursor: a block behind its character (drawn above as the
            // background color), a beam or underline, as the settings say,
            // focused or not (Swift's renderer has no hollow cursor); it blinks
            // only where typing goes. None while the input bar stands in for
            // the prompt.
            if let Some((row, col, _)) = grid
                .cursor
                .filter(|(r, c, _)| !self.hide_cursor && *r < rows && *c < grid.cols)
            {
                let cursor_rgba = KitRgba::from_hex(&self.theme.cursor);
                let cursor: Hsla = rgba(cursor_rgba).into();
                let at = cell_origin(row, col);
                let wide = grid.cell(row, col).flags.contains(CellFlags::WIDE_CHAR);
                let width = if wide { m.width * 2. } else { m.width };
                if self.blink_on || !self.focused {
                    match self.cursor_shape.as_str() {
                        "beam" => {
                            window.paint_quad(fill(Bounds::new(at, size(px(2.), m.height)), cursor))
                        }
                        "underline" => window.paint_quad(fill(
                            Bounds::new(at + point(px(0.), m.height - px(2.)), size(width, px(2.))),
                            cursor,
                        )),
                        _ => {
                            window.paint_quad(fill(Bounds::new(at, size(width, m.height)), cursor));
                            // Paint the glyph under a solid block cursor with
                            // a contrast-safe text color against the cursor
                            // fill rather than raw `cell.bg`, which can clash
                            // with accent cursors or inverse cells.
                            let cell = grid.cell(row, col);
                            if !cell.flags.contains(CellFlags::HIDDEN) {
                                let color = block_cursor_text_color(cursor_rgba);
                                if crate::terminal::glyphs::is_geometric(cell.ch) {
                                    crate::terminal::glyphs::paint(
                                        cell.ch,
                                        Bounds::new(at, size(m.width, m.height)),
                                        color,
                                        window,
                                    );
                                } else {
                                    let mut shaped = ShapedRow::default();
                                    self.paint_text(
                                        &mut shaped,
                                        grid,
                                        row,
                                        col..col + 1,
                                        Some(color),
                                        origin,
                                        window,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        });

        // Text an input method is composing, underlined at the cursor, even
        // where the program hides it (TUIs such as Claude Code do).
        let (row, col) = grid.cursor_at;
        if let Some(marked) = self
            .marked
            .as_ref()
            .filter(|t| !t.is_empty() && !self.hide_cursor && row < rows && col < grid.cols)
        {
            let at = cell_origin(row, col);
            let text: SharedString = marked.clone().into();
            let color = cell_hsla(rgb_color(&self.theme.terminal_fg));
            let run = TextRun {
                len: text.len(),
                font: self.font.clone(),
                color,
                background_color: Some(cell_hsla(bg)),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text, m.font_size, &[run], None);
            window.paint_layer(bounds, |window| {
                let _ = line.paint(at, m.height, TextAlign::Left, None, window, cx);
            });
        }

        // Exit status and duration at the right of each block's first row
        // (the hovered block shows its toolbar there instead), unless
        // glyphs are already there.
        if decorate {
            window.paint_layer(bounds, |window| {
                for block in &self.overlay.blocks {
                    if block.start_row < 0
                        || block.start_row as usize >= rows
                        || self.hovered == Some(block.id)
                    {
                        continue;
                    }
                    let Some(chip) = block_chip_text(block.exit_code, block.duration_ms) else {
                        continue;
                    };
                    let color: Hsla = if block.failed {
                        rgba(red).into()
                    } else {
                        rgba(muted.opacity(0.75)).into()
                    };
                    let text: SharedString = chip.into();
                    let run = TextRun {
                        len: text.len(),
                        font: self.font.clone(),
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(
                        text,
                        chip_font_size(m.font_size),
                        &[run],
                        None,
                    );
                    let span = (f32::from(line.width) / f32::from(m.width)).ceil() as usize + 2;
                    let end = (block.end_row.max(0) as usize).min(rows.saturating_sub(1));
                    let row = layout.first_shown(block.start_row as usize, end);
                    if span >= grid.cols / 2
                        || (grid.cols - span..grid.cols).any(|col| {
                            let ch = grid.cell(row, col).ch;
                            ch != ' ' && ch != '\0'
                        })
                    {
                        continue;
                    }
                    let x = bounds.origin.x + bounds.size.width - px(PADDING) - line.width;
                    let baseline = origin.y + layout.top(row) + m.ascent;
                    paint_on_baseline(&line, point(x, baseline), window, cx);
                }
            });
        }
    }

    /// What lies over the rows where they are: the sticky header, hints.
    pub(super) fn paint_pinned(
        &self,
        grid: &Grid,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bg = rgb_color(&self.theme.terminal_bg);
        let rows = self.draw_rows.min(grid.rows);
        let m = self.metrics;
        let origin = bounds.origin + point(px(PADDING), px(PADDING) + self.y_offset);
        let layout = &self.layout;
        let muted = KitRgba::from_hex(&self.theme.fg_muted);
        let red = KitRgba::from_hex(&self.theme.red);
        let decorate = self.decorates();
        // Warp-style sticky header: when a block starts above the viewport,
        // its command stays along the top edge so you know whose output
        // you're reading.
        if let Some((block, command)) = sticky_block(&self.overlay, rows).filter(|_| decorate) {
            window.paint_layer(bounds, |window| {
                self.paint_sticky_header(block, command, bounds, (muted, red), window, cx)
            });
        }

        // Hints: each target underlined, its label in a pill over its start
        // and over the hint before it, so a layer each.
        for (row, start, end, label, fits) in &self.hints {
            if *row >= rows {
                continue;
            }
            window.paint_layer(bounds, |window| {
                let top = origin.y + layout.top(*row);
                let x = origin.x + m.width * *start as f32;
                window.paint_quad(fill(
                    Bounds::new(
                        point(x, top + m.height - px(1.5)),
                        size(m.width * (end - start) as f32, px(1.5)),
                    ),
                    rgba(self.accent.opacity(if *fits { 0.9 } else { 0.25 })),
                ));
                if !fits {
                    return;
                }
                let text: SharedString = label.to_uppercase().into();
                let run = TextRun {
                    len: text.len(),
                    font: Font {
                        weight: FontWeight::BOLD,
                        ..self.font.clone()
                    },
                    color: cell_hsla(bg),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(text, m.font_size * 0.85, &[run], None);
                let pill = Bounds::new(
                    point(x - px(1.), top + px(1.)),
                    size(line.width + px(8.), m.height - px(2.)),
                );
                window.paint_quad(fill(pill, rgba(self.accent)).corner_radii(px(3.)));
                let _ = line.paint(
                    point(pill.origin.x + px(4.), top),
                    m.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        }
    }
}

impl Frame {
    /// Paint the text of `row`'s cells in `cols`: shaped as one line in
    /// runs by font (GPUI picks fallback fonts and emoji glyph by glyph),
    /// each glyph then put at its own cell's origin on the row's baseline
    /// (a wide character at its first cell), and a combining mark at its
    /// shaped offset from its base. In each cell's color, or in `color`
    /// (the character under a block cursor).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_text(
        &self,
        shaped: &mut ShapedRow,
        grid: &Grid,
        row: usize,
        cols: Range<usize>,
        color: Option<Hsla>,
        origin: Point<Pixels>,
        window: &mut Window,
    ) {
        if !shaped.gather(grid, row, cols, &self.font) {
            return;
        }
        let m = self.metrics;
        let line = window
            .text_system()
            .layout_line(&shaped.text, m.font_size, &shaped.runs, None);
        // Each cell's own character's x in the shaped line, which its
        // marks are placed from (bidirectional text can put a mark's glyph
        // before its base's).
        shaped.base_x.clear();
        shaped.base_x.resize(grid.cols, None);
        for run in &line.runs {
            for glyph in &run.glyphs {
                if let Some((col, true)) = shaped.column(glyph.index) {
                    shaped.base_x[col].get_or_insert(glyph.position.x);
                }
            }
        }
        let color_flags = CellFlags::BOLD | CellFlags::INVERSE | CellFlags::DIM | CellFlags::HIDDEN;
        let baseline = origin.y + self.layout.top(row) + m.ascent;
        for run in &line.runs {
            for glyph in &run.glyphs {
                let Some((col, _)) = shaped.column(glyph.index) else {
                    continue;
                };
                let offset = shaped.base_x[col].map_or(px(0.), |x| glyph.position.x - x);
                let at = point(
                    origin.x + m.width * col as f32 + offset,
                    baseline + glyph.position.y,
                );
                let _ = if glyph.is_emoji {
                    window.paint_emoji(at, run.font_id, glyph.id, m.font_size)
                } else {
                    let color = color.unwrap_or_else(|| {
                        let cell = grid.cell(row, col);
                        let key = (cell.fg, cell.bg, cell.flags & color_flags);
                        match shaped.last_color {
                            Some((cached_key, cached_color)) if cached_key == key => cached_color,
                            _ => {
                                let computed = cell_color(
                                    cell,
                                    self.bright_bold.as_ref(),
                                    self.minimum_contrast,
                                );
                                shaped.last_color = Some((key, computed));
                                computed
                            }
                        }
                    });
                    window.paint_glyph(at, run.font_id, glyph.id, m.font_size, color)
                };
            }
        }
    }

    /// `row`'s underlines and strikethroughs, a run of cells at a time,
    /// where Swift draws them: an underline a point above the bottom of
    /// the descent, in the style SGR 4 gave it and SGR 58's color when
    /// set; a strikethrough through the middle of the row.
    pub(super) fn paint_decorations(
        &self,
        grid: &Grid,
        row: usize,
        origin: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let cells = grid.row_cells(row);
        let bright = self.bright_bold.as_ref();
        let min_contrast = self.minimum_contrast;
        let m = self.metrics;
        let top = origin.y + self.layout.top(row);
        let x = |col: usize| origin.x + m.width * col as f32;
        let underlines = line_spans(cells, |cell| {
            let kind = underline_kind(cell.flags)?;
            let color = cell_color(cell, bright, min_contrast);
            let color = cell.underline.map_or(color, |c| Hsla {
                a: color.a,
                ..cell_hsla(c)
            });
            Some((kind, color))
        });
        let y = (top + m.ascent + m.descent - px(1.)).min(top + m.height - px(1.5));
        for (start, end, (kind, color)) in underlines {
            paint_underline(kind, x(start)..x(end), y, bounds.origin.x, color, window);
        }
        let strikes = line_spans(cells, |cell| {
            cell.flags
                .contains(CellFlags::STRIKETHROUGH)
                .then(|| cell_color(cell, bright, min_contrast))
        });
        for (start, end, color) in strikes {
            window.paint_quad(fill(
                Bounds::new(
                    point(x(start), top + m.height / 2. - px(0.5)),
                    size(x(end) - x(start), px(1.)),
                ),
                color,
            ));
        }
    }
}

/// One row's text to shape: the cells with something to draw as text
/// (blank, hidden and drawn cells left out), each with its combining
/// marks, in runs by font. Its buffers are kept from row to row.
#[derive(Default)]
pub(super) struct ShapedRow {
    pub(super) text: String,
    pub(super) runs: Vec<TextRun>,
    /// Where each cell's text starts, and its column, in text order.
    pub(super) starts: Vec<(usize, usize)>,
    /// Each column's own character's x in the shaped line.
    pub(super) base_x: Vec<Option<Pixels>>,
    /// One-entry cache of `(fg, bg, color_flags) -> Hsla` across glyphs and
    /// rows in a frame so repeated low-contrast text avoids re-running the
    /// OKLCH contrast search on every glyph.
    pub(super) last_color: Option<((RgbColor, RgbColor, CellFlags), Hsla)>,
}

impl ShapedRow {
    /// Gather the text of `row`'s cells in `cols`; false when none of
    /// them draws any.
    pub(super) fn gather(
        &mut self,
        grid: &Grid,
        row: usize,
        cols: Range<usize>,
        font: &Font,
    ) -> bool {
        self.text.clear();
        self.runs.clear();
        self.starts.clear();
        for col in cols.start..cols.end.min(grid.cols) {
            let cell = grid.cell(row, col);
            let marks = grid.combining(row, col);
            if cell
                .flags
                .intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::HIDDEN)
                || (cell.ch == ' ' || cell.ch == '\0') && marks.is_none()
                || crate::terminal::glyphs::is_geometric(cell.ch)
            {
                continue;
            }
            let start = self.text.len();
            self.text.push(if cell.ch == '\0' { ' ' } else { cell.ch });
            if let Some(marks) = marks {
                self.text.push_str(marks);
            }
            self.starts.push((start, col));
            let len = self.text.len() - start;
            let weight = if cell.flags.contains(CellFlags::BOLD) {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            };
            let style = if cell.flags.contains(CellFlags::ITALIC) {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            };
            match self.runs.last_mut() {
                Some(run) if run.font.weight == weight && run.font.style == style => run.len += len,
                // One color for every run: glyphs are painted in their
                // cells' colors, so a color change doesn't shape the row
                // again.
                _ => self.runs.push(TextRun {
                    len,
                    font: Font {
                        weight,
                        style,
                        ..font.clone()
                    },
                    color: gpui_kit::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }),
            }
        }
        !self.text.is_empty()
    }

    /// The column whose text holds byte `index`, and whether it's where
    /// the cell's own character starts (not one of its marks).
    pub(super) fn column(&self, index: usize) -> Option<(usize, bool)> {
        let i = self
            .starts
            .partition_point(|(start, _)| *start <= index)
            .checked_sub(1)?;
        let (start, col) = self.starts[i];
        Some((col, start == index))
    }
}

/// Contrast-safe glyph color over a solid block cursor fill.
pub(super) fn block_cursor_text_color(cursor: KitRgba) -> Hsla {
    rgba(cursor.readable_text()).into()
}

/// Selection wash derived from `theme.selection` instead of the chrome accent.
///
/// Terminal selection is painted behind text without recoloring cell glyphs,
/// so opaque `#rrggbb` custom values are mapped to a translucent wash (25%
/// light / 35% dark), alpha is bounded to `[0.14, 0.55]` (boosted slightly for
/// Increase Contrast), and if compositing over `terminal_bg` would drop
/// `terminal_fg` below the target contrast (`min(base, 3.5)`, or `4.5` with
/// Increase Contrast), alpha is reduced until selected text stays legible.
pub(super) fn terminal_selection_color(theme: &ResolvedTheme, increase_contrast: bool) -> KitRgba {
    let raw = KitRgba::from_hex(&theme.selection);
    let base_alpha = if raw.a >= 0.99 {
        if theme.is_light {
            0.25
        } else {
            0.35
        }
    } else {
        raw.a.clamp(0.14, 0.55)
    };
    let mut alpha = if increase_contrast {
        (base_alpha + 0.10).min(0.55)
    } else {
        base_alpha
    };
    let bg = KitRgba::from_hex(&theme.terminal_bg);
    let fg = KitRgba::from_hex(&theme.terminal_fg);
    let min_ratio = fg
        .contrast_ratio(bg)
        .min(if increase_contrast { 4.5 } else { 3.5 });
    let contrast_at = |a: f32| fg.contrast_ratio(bg.mix(raw, a));
    if contrast_at(alpha) < min_ratio {
        let (mut lo, mut hi) = (0.0f32, alpha);
        for _ in 0..12 {
            let mid = 0.5 * (lo + hi);
            if contrast_at(mid) >= min_ratio {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        alpha = lo;
    }
    raw.opacity(alpha)
}

/// Composite `fg` over opaque `bg` at `alpha` in sRGB.
pub(super) fn blend_over(fg: RgbColor, bg: RgbColor, alpha: f32) -> RgbColor {
    let mix = |f: u8, b: u8| {
        (f as f32 * alpha + b as f32 * (1.0 - alpha))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    RgbColor::new(mix(fg.r, bg.r), mix(fg.g, bg.g), mix(fg.b, bg.b))
}

/// Resolve a cell's painted `(fg, bg)` pair in order:
/// 1. `BOLD` + `terminal_bold_is_bright` upgrades ANSI 0–7 foregrounds to 8–15.
/// 2. `INVERSE` swaps fg and bg.
pub(super) fn resolve_cell_pair(
    cell: &Cell,
    bright_bold: Option<&[RgbColor; 16]>,
) -> (RgbColor, RgbColor) {
    let f = cell.flags;
    let mut fg = cell.fg;
    if let Some(palette) = bright_bold.filter(|_| f.contains(CellFlags::BOLD)) {
        if let Some(i) = palette[..8].iter().position(|c| *c == fg) {
            fg = palette[i + 8];
        }
    }
    if f.contains(CellFlags::INVERSE) {
        (cell.bg, fg)
    } else {
        (fg, cell.bg)
    }
}

/// A cell's text color, applying `BOLD`-is-bright, `INVERSE`, `DIM`, and
/// `minimum_contrast` in order so contrast is evaluated on the actual rendered
/// foreground over the actual rendered background.
pub(super) fn cell_color(
    cell: &Cell,
    bright_bold: Option<&[RgbColor; 16]>,
    minimum_contrast: f32,
) -> Hsla {
    let f = cell.flags;
    let (fg, bg) = resolve_cell_pair(cell, bright_bold);
    if f.contains(CellFlags::HIDDEN) {
        return Hsla {
            a: 0.0,
            ..cell_hsla(fg)
        };
    }
    if f.contains(CellFlags::DIM) {
        let dimmed = blend_over(fg, bg, 0.6);
        if minimum_contrast > 1.0
            && fg != bg
            && TerminalBackend::contrast_ratio(dimmed, bg) < minimum_contrast
        {
            let seed = if dimmed == bg { fg } else { dimmed };
            return cell_hsla(TerminalBackend::apply_minimum_contrast(
                seed,
                bg,
                minimum_contrast,
            ));
        }
        return Hsla {
            a: 0.6,
            ..cell_hsla(fg)
        };
    }
    cell_hsla(TerminalBackend::apply_minimum_contrast(
        fg,
        bg,
        minimum_contrast,
    ))
}

/// SGR 4's underline styles (4:1 to 4:5). An OSC 8 link isn't one: it's
/// underlined only under the pointer, as in Swift.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum UnderlineKind {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

pub(super) fn underline_kind(flags: CellFlags) -> Option<UnderlineKind> {
    Some(if flags.contains(CellFlags::UNDERCURL) {
        UnderlineKind::Curly
    } else if flags.contains(CellFlags::DOTTED_UNDERLINE) {
        UnderlineKind::Dotted
    } else if flags.contains(CellFlags::DASHED_UNDERLINE) {
        UnderlineKind::Dashed
    } else if flags.contains(CellFlags::DOUBLE_UNDERLINE) {
        UnderlineKind::Double
    } else if flags.contains(CellFlags::UNDERLINE) {
        UnderlineKind::Single
    } else {
        return None;
    })
}

/// Runs of neighbouring cells drawing the same line: (first column,
/// column after the last, the line). A wide character's spacer goes with
/// it.
pub(super) fn line_spans<T: PartialEq>(
    cells: &[Cell],
    line: impl Fn(&Cell) -> Option<T>,
) -> Vec<(usize, usize, T)> {
    let mut spans: Vec<(usize, usize, T)> = Vec::new();
    for (col, cell) in cells.iter().enumerate() {
        if cell.flags.contains(CellFlags::WIDE_CHAR_SPACER) {
            if let Some(last) = spans.last_mut().filter(|s| s.1 == col) {
                last.1 = col + 1;
            }
            continue;
        }
        let Some(value) = line(cell) else {
            continue;
        };
        match spans.last_mut() {
            Some(last) if last.1 == col && last.2 == value => last.1 = col + 1,
            _ => spans.push((col, col + 1, value)),
        }
    }
    spans
}

/// One run of cells' underline, a point thick and centred on `y`, as
/// Swift's `drawUnderline` strokes it: a second line 2 points above for
/// double; dots, dashes and the wave laid out from the view's left edge
/// (`x0`), so they carry on across runs.
pub(super) fn paint_underline(
    kind: UnderlineKind,
    span: Range<Pixels>,
    y: Pixels,
    x0: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let line = |l: Pixels, r: Pixels, y: Pixels, window: &mut Window| {
        window.paint_quad(fill(
            Bounds::new(point(l, y - px(0.5)), size(r - l, px(1.))),
            color,
        ))
    };
    match kind {
        UnderlineKind::Single => line(span.start, span.end, y, window),
        UnderlineKind::Double => {
            line(span.start, span.end, y, window);
            line(span.start, span.end, y - px(2.), window);
        }
        UnderlineKind::Dotted | UnderlineKind::Dashed => {
            let (on, period) = if kind == UnderlineKind::Dotted {
                (1., 3.)
            } else {
                (4., 6.)
            };
            let (l, r) = (f32::from(span.start - x0), f32::from(span.end - x0));
            for (l, r) in dashes(l..r, on, period) {
                line(x0 + px(l), x0 + px(r), y, window);
            }
        }
        UnderlineKind::Curly => {
            // Half waves 2 points long, 1.25 points high, clipped to the run.
            const AMPLITUDE: f32 = 1.25;
            const HALF: f32 = 2.;
            let mut x = x0 + px((f32::from(span.start - x0) / (HALF * 2.)).floor() * HALF * 2.);
            let mut wave = gpui_kit::PathBuilder::stroke(px(1.));
            wave.move_to(point(x, y));
            let mut up = true;
            while x < span.end {
                let peak = if up { -AMPLITUDE } else { AMPLITUDE } * 2.;
                wave.curve_to(
                    point(x + px(HALF), y),
                    point(x + px(HALF / 2.), y + px(peak)),
                );
                x += px(HALF);
                up = !up;
            }
            let clip = Bounds::new(
                point(span.start, y - px(AMPLITUDE + 1.)),
                size(span.end - span.start, px(AMPLITUDE * 2. + 2.)),
            );
            if let Ok(path) = wave.build() {
                window.with_content_mask(Some(gpui_kit::ContentMask { bounds: clip }), |window| {
                    window.paint_path(path, color)
                });
            }
        }
    }
}

/// A dash pattern's dashes, `on` long every `period` from 0, clipped to
/// `span`.
pub(super) fn dashes(span: Range<f32>, on: f32, period: f32) -> impl Iterator<Item = (f32, f32)> {
    let first = (span.start / period).floor() * period;
    (0..)
        .map(move |i| first + i as f32 * period)
        .take_while(move |dash| *dash < span.end)
        .filter_map(move |dash| {
            let (l, r) = (dash.max(span.start), (dash + on).min(span.end));
            (l < r).then_some((l, r))
        })
}

/// A block status chip's font size: 85% of the terminal's, in whole
/// points (Swift's `chipFont`).
pub(super) fn chip_font_size(font_size: Pixels) -> Pixels {
    px((f32::from(font_size) * 0.85).round())
}

/// Where to cut the sticky header's `text` to fit in `room`, never before
/// its third character: `x` is where the character starting at a byte does.
pub(super) fn header_cut(text: &str, room: Pixels, x: impl Fn(usize) -> Pixels) -> usize {
    let ends: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .skip(1)
        .chain([text.len()])
        .collect();
    let fit = ends.partition_point(|end| x(*end) <= room);
    ends[fit.saturating_sub(1).max(2).min(ends.len() - 1)]
}

/// Vertical bounds of a block's translucent wash: blocks continuing above the
/// viewport extend to `bounds_top` (behind any sticky header) and the
/// bottommost block above the input bar (or clipped below the viewport)
/// extends to `bounds_bottom` so no un-tinted gap sits above the input bar's
/// hairline border.
pub(super) fn block_wash_y(
    bounds_top: Pixels,
    bounds_bottom: Pixels,
    row_top: Pixels,
    row_bottom: Pixels,
    extends_top: bool,
    extends_bottom: bool,
) -> (Pixels, Pixels) {
    let top = if extends_top {
        row_top.min(bounds_top)
    } else {
        row_top
    };
    let bottom = if extends_bottom {
        row_bottom.max(bounds_bottom)
    } else {
        row_bottom
    };
    (top, bottom)
}

/// Paint `line` with its baseline at `at.y`: with a line height of just
/// its ascent plus descent, GPUI puts the baseline `ascent` down.
pub(super) fn paint_on_baseline(
    line: &ShapedLine,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let height = line.ascent + line.descent;
    let _ = line.paint(
        point(at.x, at.y - line.ascent),
        height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}
