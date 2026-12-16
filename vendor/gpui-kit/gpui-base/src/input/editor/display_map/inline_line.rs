//! A visual row whose offsets remain in source UTF-8 bytes.
use gpui::{
    App, Hsla, Pixels, Point, ShapedLine, SharedString, TextAlign, UnderlineStyle, Window, point,
    px,
};
use std::ops::Range;

pub(crate) struct InlineFragment {
    pub(crate) range: Range<usize>,
    pub(crate) x: Pixels,
    pub(crate) width: Pixels,
    pub(crate) text: Option<ShapedLine>,
    /// Impulse: an inlay hint's label, drawn in a fragment with an empty
    /// range (no text of the buffer's), so the offset it sits at lands after
    /// it and a click on it lands at that offset.
    pub(crate) inlay: Option<InlayLabel>,
    /// Impulse: a tab, as wide as it is to the next of the [`TabStops`],
    /// which nothing is shaped for.
    ///
    /// [`TabStops`]: super::TabStops
    pub(crate) tab: Option<TabRun>,
}

/// Impulse: what's drawn where a tab is, as for the text around it.
#[derive(Default)]
pub(crate) struct TabRun {
    pub(crate) background: Option<Hsla>,
    /// With the ascent and descent of the font it's under.
    pub(crate) underline: Option<(UnderlineStyle, Pixels, Pixels)>,
}

/// Impulse: an inlay hint as a line draws it: its label, how far into the
/// fragment it starts (the room before it), and what's behind it.
pub(crate) struct InlayLabel {
    pub(crate) label: ShapedLine,
    pub(crate) x: Pixels,
    pub(crate) background: Option<Hsla>,
}

/// Impulse: a row longer than this is shaped in pieces ([`row_pieces`]).
pub(crate) const LONG_ROW: usize = 1000;

/// Impulse: where to cut a long row to shape it piece by piece, so that a
/// key in a minified file shapes a few hundred characters again and not all
/// of them. The text on either side decides a cut, not its place in the row:
/// the pieces after an edit are the ones before it, and still cached. Cuts
/// are between letters no font joins, or after a space. `None` for a row
/// that has to be shaped whole: a short one, or one with right-to-left text,
/// whose pieces would come in the wrong order.
pub(crate) fn row_pieces(text: &str) -> Option<Vec<Range<usize>>> {
    const MIN: usize = 128;
    const FEW_CUTS: usize = 1024;
    const MAX: usize = 4096;
    let right_to_left = |c: char| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fefc}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}');
    if text.len() <= LONG_ROW || (!text.is_ascii() && text.chars().any(right_to_left)) {
        return None;
    }
    let bytes = text.as_bytes();
    let alone = |b: u8| {
        b.is_ascii_alphabetic()
            && !matches!(
                b.to_ascii_lowercase(),
                b'f' | b'i' | b'j' | b'l' | b'w' | b'x'
            )
    };
    let mut pieces = Vec::with_capacity(bytes.len() / 256 + 1);
    let mut start = 0;
    let mut ix = MIN;
    while ix < bytes.len() {
        let (before, after) = (bytes[ix - 1], bytes[ix]);
        let cut = if ix - start >= MAX {
            unicode_segmentation::GraphemeCursor::new(ix, bytes.len(), true)
                .is_boundary(text, 0)
                .unwrap_or(true)
        } else if ix - start >= FEW_CUTS && before == b' ' {
            text.is_char_boundary(ix)
        } else if alone(after) && (before == b' ' || alone(before)) {
            let mut near = [0; 8];
            near.copy_from_slice(&bytes[ix - 8..ix]);
            u64::from_le_bytes(near).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58 == 0
        } else {
            false
        };
        if cut {
            pieces.push(start..ix);
            start = ix;
            ix += MIN;
        } else {
            ix += 1;
        }
    }
    pieces.push(start..bytes.len());
    Some(pieces)
}

pub(crate) struct InputLine {
    pub(crate) len: usize,
    pub(crate) width: Pixels,
    pub(crate) text: SharedString,
    content: Content,
}
// Keep the ordinary shaped row inline: boxing it would add an allocation to
// every existing plain-text row. Only token rows allocate fragment storage.
#[allow(clippy::large_enum_variant)]
enum Content {
    Text(ShapedLine),
    Inline(Vec<InlineFragment>),
}
impl From<ShapedLine> for InputLine {
    fn from(line: ShapedLine) -> Self {
        Self {
            len: line.len,
            width: line.width,
            text: line.text.clone(),
            content: Content::Text(line),
        }
    }
}
impl InputLine {
    pub(crate) fn inline(text: SharedString, fragments: Vec<InlineFragment>) -> Self {
        let width = fragments.last().map_or(px(0.), |f| f.x + f.width);
        Self {
            len: text.len(),
            text,
            width,
            content: Content::Inline(fragments),
        }
    }
    pub(crate) fn x_for_index(&self, ix: usize) -> Pixels {
        match &self.content {
            Content::Text(line) => line.x_for_index(ix),
            Content::Inline(fragments) => {
                // Impulse: a long row has thousands of pieces.
                let first = fragments.partition_point(|f| f.range.end <= ix);
                for f in &fragments[first..] {
                    if ix < f.range.end {
                        return f.x
                            + f.text.as_ref().map_or(
                                if ix <= f.range.start { px(0.) } else { f.width },
                                |line| line.x_for_index(ix.saturating_sub(f.range.start)),
                            );
                    }
                }
                self.width
            }
        }
    }
    pub(crate) fn closest_index_for_x(&self, x: Pixels) -> usize {
        match &self.content {
            Content::Text(line) => line.closest_index_for_x(x),
            Content::Inline(fragments) => {
                let first = fragments.partition_point(|f| f.x + f.width < x);
                for f in &fragments[first..] {
                    if x <= f.x + f.width {
                        return f.text.as_ref().map_or(
                            if x - f.x < f.width / 2. {
                                f.range.start
                            } else {
                                f.range.end
                            },
                            |line| f.range.start + line.closest_index_for_x(x - f.x),
                        );
                    }
                }
                self.len
            }
        }
    }
    pub(crate) fn index_for_x(&self, x: Pixels) -> Option<usize> {
        match &self.content {
            Content::Text(line) => line.index_for_x(x),
            // Impulse: a long row's pieces, and the parts between tabs,
            // answer as the whole row does.
            Content::Inline(fragments)
                if fragments
                    .iter()
                    .all(|f| f.text.is_some() || f.tab.is_some()) =>
            {
                let f = fragments.iter().find(|f| x < f.x + f.width)?;
                let ix = match &f.text {
                    Some(line) => line.index_for_x(x - f.x)?,
                    None => 0,
                };
                (x >= f.x).then_some(f.range.start + ix)
            }
            Content::Inline(_) => {
                (x >= px(0.) && x <= self.width).then(|| self.closest_index_for_x(x))
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, false, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_background(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, true, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    fn paint_pass(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        background: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Impulse: a long line wraps into thousands of rows, or is one of
        // thousands of pieces; only those in sight are painted. A row's
        // height to each side leaves room for a glyph that reaches out.
        let sight = window.content_mask().bounds;
        if pos.y > sight.bottom() + height || pos.y + height * 2. < sight.top() {
            return;
        }
        let paint = |line: &ShapedLine, pos, align, width, window: &mut Window, cx: &mut App| {
            if background {
                let _ = line.paint_background(pos, height, align, width, window, cx);
            } else {
                let _ = line.paint(pos, height, align, width, window, cx);
            }
        };
        match &self.content {
            Content::Text(line) => paint(line, pos, align, width, window, cx),
            Content::Inline(fragments) => {
                let remaining = (width.unwrap_or(self.width) - self.width).max(px(0.));
                let offset = match align {
                    TextAlign::Right => remaining,
                    TextAlign::Center => remaining / 2.,
                    _ => px(0.),
                };
                for f in fragments {
                    let left = pos.x + offset + f.x;
                    if left > sight.right() + height || left + f.width + height < sight.left() {
                        continue;
                    }
                    if let Some(line) = &f.text {
                        paint(
                            line,
                            pos + point(offset + f.x, px(0.)),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    if let Some(tab) = &f.tab {
                        let origin = pos + point(offset + f.x, px(0.));
                        if let Some(color) = tab.background.filter(|_| background) {
                            let size = gpui::size(f.width, height);
                            window.paint_quad(gpui::fill(gpui::Bounds::new(origin, size), color));
                        }
                        if let Some((style, ascent, descent)) =
                            tab.underline.as_ref().filter(|_| !background)
                        {
                            let y = gpui::underline_y_offset(height, *ascent, *descent);
                            window.paint_underline(origin + point(px(0.), y), f.width, style);
                        }
                    }
                    // Impulse: an inlay hint's label over its background,
                    // the height of its glyphs, as Monaco's span.
                    if let Some(inlay) = f.inlay.as_ref().filter(|_| !background) {
                        let origin = pos + point(offset + f.x + inlay.x, px(0.));
                        if let Some(color) = inlay.background {
                            let glyphs = inlay.label.ascent + inlay.label.descent;
                            let top = ((height - glyphs) / 2.).max(px(0.));
                            window.paint_quad(gpui::fill(
                                gpui::Bounds::new(
                                    origin + point(px(0.), top),
                                    gpui::size(inlay.label.width, glyphs.min(height)),
                                ),
                                color,
                            ));
                        }
                        let _ =
                            inlay
                                .label
                                .paint(origin, height, TextAlign::Left, None, window, cx);
                    }
                }
            }
        }
    }
}
