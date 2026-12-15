//! The Markdown preview's text, as it's laid out and painted
//! (`markdown_view.rs` draws the rows it sits in).
//!
//! GPUI lays a text out at one size. Most paragraphs are that, and are
//! GPUI's `StyledText`; one with inline code is [`MixedText`]: the body
//! text and the code at 0.9em of it, shaped apart and broken into lines
//! together, each code span in its rounded background. Table cells that
//! aren't aligned left are too, as GPUI's hit testing takes every line to
//! start at the left.
//!
//! Each text painted says where its characters are ([`Painted`]), which the
//! preview's selection, links and pointer go by.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    fill, point, prelude::*, px, size, App, AvailableSpace, Bounds, Corners, Element, ElementId,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, Point, ShapedLine, SharedString,
    StyledText, TextAlign, TextLayout, TextRun, Window,
};

/// What the preview painted in its last frame.
#[derive(Default)]
pub(crate) struct Screen {
    pub texts: RefCell<Vec<Painted>>,
    /// Where its buttons are: a press on one doesn't select.
    pub buttons: RefCell<Vec<Bounds<Pixels>>>,
    /// The pointer is over a link.
    pub over_link: Cell<bool>,
}

impl Screen {
    pub fn clear(&self) {
        self.texts.borrow_mut().clear();
        self.buttons.borrow_mut().clear();
    }

    /// The text and byte offset nearest `position`: the text under it, else
    /// the one beside it, else the end of the last one above it.
    pub fn nearest(&self, position: Point<Pixels>) -> Option<(usize, usize)> {
        let texts = self.texts.borrow();
        let beside = texts
            .iter()
            .filter(|t| t.bounds.top() <= position.y && position.y < t.bounds.bottom())
            .min_by(|a, b| {
                let away = |t: &Painted| {
                    f32::from(t.bounds.left() - position.x)
                        .max(f32::from(position.x - t.bounds.right()))
                        .max(0.)
                };
                away(a).total_cmp(&away(b))
            });
        if let Some(text) = beside {
            return Some((text.text, text.start + text.nearest(position)));
        }
        let place = |t: &Painted| (t.text, t.start);
        match texts
            .iter()
            .filter(|t| t.bounds.bottom() <= position.y)
            .max_by_key(|t| place(t))
        {
            Some(above) => Some((above.text, above.start + above.len)),
            None => texts.iter().map(place).min(),
        }
    }

    /// The middle of the character at `offset` of `text`, if it was painted.
    #[cfg(debug_assertions)]
    pub fn place(&self, text: usize, offset: usize) -> Option<Point<Pixels>> {
        let texts = self.texts.borrow();
        let painted = texts
            .iter()
            .find(|t| t.text == text && (t.start..t.start + t.len).contains(&offset))?;
        painted.place(offset - painted.start)
    }

    /// The text and byte offset of the character at `position`.
    pub fn exactly(&self, position: Point<Pixels>) -> Option<(usize, usize)> {
        let texts = self.texts.borrow();
        let text = texts.iter().find(|t| t.bounds.contains(&position))?;
        Some((text.text, text.start + text.exactly(position)?))
    }
}

/// A text as it was painted: a whole one of the page, or some lines of a
/// code block.
pub(crate) struct Painted {
    /// Its index in the page, and where in it this starts.
    pub text: usize,
    pub start: usize,
    pub len: usize,
    pub bounds: Bounds<Pixels>,
    layout: Layout,
}

enum Layout {
    Plain(TextLayout),
    Mixed(Rc<MixedLines>),
}

impl Painted {
    fn nearest(&self, position: Point<Pixels>) -> usize {
        match &self.layout {
            Layout::Plain(layout) => nearest_in_plain(layout, position),
            Layout::Mixed(lines) => lines.nearest(position - self.bounds.origin, self.bounds),
        }
        .min(self.len)
    }

    #[cfg(debug_assertions)]
    fn place(&self, offset: usize) -> Option<Point<Pixels>> {
        match &self.layout {
            Layout::Plain(layout) => {
                Some(layout.position_for_index(offset)? + point(px(2.), layout.line_height() / 2.))
            }
            Layout::Mixed(lines) => {
                let line = lines.lines.iter().find(|l| l.range.contains(&offset))?;
                let piece = line.pieces.iter().find(|p| p.range.contains(&offset))?;
                let x = lines.inset(line, self.bounds.size.width)
                    + piece.x
                    + piece.shaped.x_for_index(offset - piece.range.start);
                Some(self.bounds.origin + point(x + px(2.), line.top + line.height / 2.))
            }
        }
    }

    fn exactly(&self, position: Point<Pixels>) -> Option<usize> {
        match &self.layout {
            Layout::Plain(layout) => layout.index_for_position(position).ok(),
            Layout::Mixed(lines) => lines.exactly(position - self.bounds.origin, self.bounds),
        }
    }
}

/// The character boundary nearest `position` (`TextLayout`'s own
/// `index_for_position` gives the character it's over).
fn nearest_in_plain(layout: &TextLayout, position: Point<Pixels>) -> usize {
    let at = position - layout.bounds().origin;
    if at.y < px(0.) {
        return 0;
    }
    let height = layout.line_height();
    let (mut top, mut start) = (px(0.), 0);
    for line in layout.line_layouts() {
        let bottom = top + line.size(height).height;
        if at.y < bottom {
            return start
                + match line.closest_index_for_position(point(at.x, at.y - top), height) {
                    Ok(index) | Err(index) => index,
                };
        }
        top = bottom;
        start += line.len() + 1;
    }
    layout.len()
}

/// The rectangles a selection from `start` to `end` fills in a text in
/// `bounds`: full width on the lines between, and to the right edge on the
/// last one where the selection `continues` past it.
fn selection_quads(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line: Pixels,
    continues: bool,
) -> Vec<Bounds<Pixels>> {
    let right = if continues { bounds.right() } else { end.x };
    if start.y == end.y {
        return vec![Bounds::from_corners(start, point(right, end.y + line))];
    }
    let mut quads = vec![Bounds::from_corners(
        start,
        point(bounds.right(), start.y + line),
    )];
    if end.y > start.y + line {
        quads.push(Bounds::from_corners(
            point(bounds.left(), start.y + line),
            point(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        point(bounds.left(), end.y),
        point(right, end.y + line),
    ));
    quads
}

/// A stretch of a [`MixedText`]: its length, how it's drawn and whether
/// it's inline code.
pub(crate) struct MixedRun {
    pub run: TextRun,
    pub code: bool,
}

/// Text at two sizes: inline code at `code_size`, padded at its ends by
/// `pad` in a rounded background. Keep it between frames: it remembers how
/// it was broken into lines.
pub(crate) struct MixedText {
    text: SharedString,
    runs: Vec<MixedRun>,
    size: Pixels,
    code_size: Pixels,
    code_line: f32,
    pad: Pixels,
    code_background: Hsla,
    /// Its lines at the last few widths (a table asks for several).
    laid_out: RefCell<Vec<(Option<Pixels>, Pixels, Rc<MixedLines>)>>,
}

/// A [`MixedText`] broken into lines.
pub(crate) struct MixedLines {
    lines: Vec<MixedLine>,
    width: Pixels,
    height: Pixels,
    len: usize,
    align: TextAlign,
}

struct MixedLine {
    range: Range<usize>,
    top: Pixels,
    height: Pixels,
    width: Pixels,
    pieces: Vec<Piece>,
}

/// A run of one size on a line.
struct Piece {
    range: Range<usize>,
    /// Where its text starts, and where its background does and ends.
    x: Pixels,
    left: Pixels,
    right: Pixels,
    height: Pixels,
    shaped: ShapedLine,
    /// For code: whether it starts and ends its span here, rounded there.
    code: Option<(bool, bool)>,
}

/// Stretches of one size: body text of any styles, or one code span.
struct Segment {
    range: Range<usize>,
    runs: Range<usize>,
    code: bool,
    shaped: ShapedLine,
}

/// Whether a line may break between any two such characters: Chinese,
/// Japanese and Korean text has no spaces to break at.
fn breaks_anywhere(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF
        | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// The places a line may break in `text`, whose spans start at `starts`:
/// after whitespace, and between characters that need none.
fn breaks(text: &str, starts: &[usize]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut previous: Option<char> = None;
    let mut starts = starts.iter().copied().peekable();
    for (i, c) in text.char_indices() {
        while starts.peek().is_some_and(|s| *s < i) {
            starts.next();
        }
        if let Some(p) = previous {
            let after_space =
                p.is_whitespace() && (!c.is_whitespace() || starts.peek() == Some(&i));
            let dense = !c.is_whitespace() && (breaks_anywhere(p) && breaks_anywhere(c));
            if after_space || dense {
                out.push(i);
            }
        }
        previous = Some(c);
    }
    out.push(text.len());
    out
}

impl MixedText {
    pub fn new(
        text: SharedString,
        runs: Vec<MixedRun>,
        size: f32,
        pad: f32,
        code_background: Hsla,
    ) -> Self {
        let code_size = size * 0.9;
        MixedText {
            text,
            runs,
            size: px(size),
            code_size: px(code_size),
            code_line: code_size * 1.5,
            pad: px(code_size * pad),
            code_background,
            laid_out: RefCell::default(),
        }
    }

    /// The text in lines no wider than `width`, body text `line` high.
    fn lines(
        &self,
        width: Option<Pixels>,
        line: Pixels,
        align: TextAlign,
        window: &Window,
    ) -> Rc<MixedLines> {
        if let Some((_, _, lines)) = self
            .laid_out
            .borrow()
            .iter()
            .find(|(w, l, _)| *w == width && *l == line)
        {
            return lines.clone();
        }
        let lines = Rc::new(self.lay_out(width, line, align, window));
        let mut kept = self.laid_out.borrow_mut();
        if kept.len() >= 4 {
            kept.remove(0);
        }
        kept.push((width, line, lines.clone()));
        lines
    }

    fn shape(
        &self,
        range: Range<usize>,
        runs: Range<usize>,
        code: bool,
        window: &Window,
    ) -> ShapedLine {
        // A hard break takes a space's room at the end of its line.
        let text = self.text[range.clone()].replace('\n', " ");
        let mut at: usize = self.runs[..runs.start].iter().map(|r| r.run.len).sum();
        let mut own = Vec::with_capacity(runs.len());
        for run in &self.runs[runs] {
            let (start, end) = (at.max(range.start), (at + run.run.len).min(range.end));
            at += run.run.len;
            if start < end {
                let mut run = run.run.clone();
                run.len = end - start;
                own.push(run);
            }
        }
        let size = if code { self.code_size } else { self.size };
        window
            .text_system()
            .shape_line(text.into(), size, &own, None)
    }

    fn segments(&self, window: &Window) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        let mut bounds: Vec<(Range<usize>, Range<usize>, bool)> = Vec::new();
        let mut at = 0;
        for (i, run) in self.runs.iter().enumerate() {
            let end = at + run.run.len;
            match bounds.last_mut() {
                Some((range, runs, false)) if !run.code => {
                    range.end = end;
                    runs.end = i + 1;
                }
                _ => bounds.push((at..end, i..i + 1, run.code)),
            }
            at = end;
        }
        for (range, runs, code) in bounds {
            out.push(Segment {
                shaped: self.shape(range.clone(), runs.clone(), code, window),
                range,
                runs,
                code,
            });
        }
        out
    }

    fn lay_out(
        &self,
        width: Option<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        window: &Window,
    ) -> MixedLines {
        let segments = self.segments(window);
        let code_height = window.pixel_snap(px(self.code_line));
        let mut starts = Vec::with_capacity(self.runs.len());
        let mut at = 0;
        for run in &self.runs {
            starts.push(at);
            at += run.run.len;
        }
        // How wide `range` is, with the padding of the code ends in it.
        let measure = |range: Range<usize>, first: &mut usize| -> Pixels {
            while segments
                .get(*first)
                .is_some_and(|s| s.range.end <= range.start)
            {
                *first += 1;
            }
            let mut wide = px(0.);
            for segment in &segments[*first..] {
                if segment.range.start >= range.end {
                    break;
                }
                let start = range.start.max(segment.range.start);
                let end = range.end.min(segment.range.end);
                let base = segment.range.start;
                wide += segment.shaped.x_for_index(end - base)
                    - segment.shaped.x_for_index(start - base);
                if segment.code {
                    if start == segment.range.start {
                        wide += self.pad;
                    }
                    if end == segment.range.end {
                        wide += self.pad;
                    }
                }
            }
            wide
        };
        // Rounding in layout can take a hair off the width it was given.
        let limit = width.map(|w| w + px(0.05));
        let mut ranges: Vec<Range<usize>> = Vec::new();
        let (mut line, mut used) = (0..0, px(0.));
        let mut first = 0;
        let mut word = 0;
        for end in breaks(&self.text, &starts) {
            let wide = measure(word..end, &mut first);
            let fits = |wide: Pixels| limit.is_none_or(|limit| wide <= limit);
            if !line.is_empty() && !fits(used + wide) {
                ranges.push(line.clone());
                (line, used) = (word..word, px(0.));
            }
            if fits(wide) {
                used += wide;
            } else {
                // Wider than a whole line: broken between characters.
                let mut from = first;
                for (i, c) in self.text[word..end].char_indices() {
                    let (i, next) = (word + i, word + i + c.len_utf8());
                    let wide = measure(i..next, &mut from);
                    if i > line.start && !fits(used + wide) {
                        ranges.push(line.start..i);
                        (line, used) = (i..i, px(0.));
                    }
                    used += wide;
                }
            }
            line.end = end;
            // A hard break (code spans hold none).
            if self.text[word..end].contains('\n') {
                ranges.push(line.clone());
                (line, used) = (end..end, px(0.));
            }
            word = end;
        }
        if !line.is_empty() || ranges.is_empty() {
            ranges.push(line);
        }

        let mut lines = Vec::with_capacity(ranges.len());
        let (mut top, mut widest) = (px(0.), px(0.));
        let mut first = 0;
        for range in ranges {
            while segments
                .get(first)
                .is_some_and(|s| s.range.end <= range.start)
            {
                first += 1;
            }
            let mut pieces = Vec::new();
            let mut x = px(0.);
            let mut height = px(0.);
            for segment in &segments[first..] {
                if segment.range.start >= range.end {
                    break;
                }
                let piece = range.start.max(segment.range.start)..range.end.min(segment.range.end);
                let shaped = if piece == segment.range {
                    segment.shaped.clone()
                } else {
                    self.shape(piece.clone(), segment.runs.clone(), segment.code, window)
                };
                let ends = segment.code.then(|| {
                    (
                        piece.start == segment.range.start,
                        piece.end == segment.range.end,
                    )
                });
                let padding = |at: bool| if at { self.pad } else { px(0.) };
                let (before, after) =
                    ends.map_or((px(0.), px(0.)), |(a, b)| (padding(a), padding(b)));
                let left = x;
                let right = left + before + shaped.width() + after;
                let own = if segment.code {
                    code_height
                } else {
                    line_height
                };
                height = height.max(own);
                pieces.push(Piece {
                    range: piece,
                    x: left + before,
                    left,
                    right,
                    height: own,
                    shaped,
                    code: ends,
                });
                x = right;
            }
            if pieces.is_empty() {
                height = line_height;
            }
            widest = widest.max(x);
            lines.push(MixedLine {
                range,
                top,
                height,
                width: x,
                pieces,
            });
            top += height;
        }
        MixedLines {
            lines,
            width: widest,
            height: top,
            len: self.text.len(),
            align,
        }
    }
}

impl MixedLine {
    fn x_of(&self, offset: usize) -> Pixels {
        for piece in &self.pieces {
            if offset <= piece.range.start {
                return piece.left;
            }
            if offset < piece.range.end {
                return piece.x + piece.shaped.x_for_index(offset - piece.range.start);
            }
        }
        self.width
    }
}

impl MixedLines {
    /// Where `line` starts in a text `width` wide.
    fn inset(&self, line: &MixedLine, width: Pixels) -> Pixels {
        let room = (width - line.width).max(px(0.));
        match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => room / 2.,
            TextAlign::Right => room,
        }
    }

    fn nearest(&self, at: Point<Pixels>, bounds: Bounds<Pixels>) -> usize {
        if at.y < px(0.) {
            return 0;
        }
        let Some(line) = self.lines.iter().find(|l| at.y < l.top + l.height) else {
            return self.len;
        };
        let x = at.x - self.inset(line, bounds.size.width);
        for piece in &line.pieces {
            if x < piece.right {
                return piece.range.start
                    + piece
                        .shaped
                        .closest_index_for_x((x - piece.x).max(px(0.)))
                        .min(piece.range.len());
            }
        }
        line.range.end
    }

    fn exactly(&self, at: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<usize> {
        let line = self
            .lines
            .iter()
            .find(|l| l.top <= at.y && at.y < l.top + l.height)?;
        let x = at.x - self.inset(line, bounds.size.width);
        let piece = line.pieces.iter().find(|p| p.left <= x && x < p.right)?;
        let index = piece
            .shaped
            .index_for_x((x - piece.x).max(px(0.)))
            .unwrap_or(piece.range.len().saturating_sub(1));
        Some(piece.range.start + index)
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        selected: Option<&Range<usize>>,
        colors: (Hsla, Hsla),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (selection, code_background) = colors;
        let shown = window.content_mask().bounds;
        for line in &self.lines {
            let top = bounds.top() + line.top;
            if top + line.height < shown.top() || top > shown.bottom() {
                continue;
            }
            let left = bounds.left() + self.inset(line, bounds.size.width);
            let middle = |piece: &Piece| top + (line.height - piece.height) / 2.;
            for piece in &line.pieces {
                let Some((starts, ends)) = piece.code else {
                    continue;
                };
                let round = |at: bool| if at { px(4.) } else { px(0.) };
                let y = middle(piece);
                let quad = fill(
                    Bounds::from_corners(
                        point(left + piece.left, y),
                        point(left + piece.right, y + piece.height),
                    ),
                    code_background,
                );
                window.paint_quad(quad.corner_radii(Corners {
                    top_left: round(starts),
                    bottom_left: round(starts),
                    top_right: round(ends),
                    bottom_right: round(ends),
                }));
            }
            if let Some(selected) = selected {
                let start = selected.start.max(line.range.start);
                let end = selected.end.min(line.range.end);
                if start < end {
                    // To the edge where it goes on to the next line.
                    let right = if selected.end > line.range.end {
                        bounds.right()
                    } else {
                        left + line.x_of(end)
                    };
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            point(left + line.x_of(start), top),
                            point(right, top + line.height),
                        ),
                        selection,
                    ));
                }
            }
            for piece in &line.pieces {
                let origin = point(left + piece.x, middle(piece));
                let _ = piece
                    .shaped
                    .paint(origin, piece.height, TextAlign::Left, None, window, cx);
            }
        }
    }
}

/// A text of the page (or lines of a code block), selected in part.
pub(crate) struct PageText {
    body: Body,
    text: usize,
    start: usize,
    len: usize,
    /// The selected part, from this text's start, and whether the selection
    /// goes on in lines after it.
    selected: Option<(Range<usize>, bool)>,
    selection: Hsla,
    screen: Rc<Screen>,
}

enum Body {
    Plain(StyledText),
    Mixed(Rc<MixedText>, Rc<RefCell<Option<Rc<MixedLines>>>>),
}

impl PageText {
    /// `content` in `runs`, starting at byte `start` of the page's `text`.
    pub fn plain(
        text: usize,
        start: usize,
        content: SharedString,
        runs: Vec<TextRun>,
        screen: &Rc<Screen>,
    ) -> Self {
        PageText {
            text,
            start,
            len: content.len(),
            body: Body::Plain(StyledText::new(content).with_runs(runs)),
            selected: None,
            selection: Hsla::default(),
            screen: screen.clone(),
        }
    }

    /// The whole of the page's `text`, at two sizes.
    pub fn mixed(text: usize, content: Rc<MixedText>, screen: &Rc<Screen>) -> Self {
        PageText {
            text,
            start: 0,
            len: content.text.len(),
            body: Body::Mixed(content, Rc::default()),
            selected: None,
            selection: Hsla::default(),
            screen: screen.clone(),
        }
    }

    /// The part of the page's text that's selected, if any.
    pub fn selected(mut self, range: Option<Range<usize>>, color: Hsla) -> Self {
        let end = self.start + self.len;
        self.selected = range.and_then(|range| {
            let own = range.start.max(self.start)..range.end.min(end);
            (own.start < own.end).then(|| {
                (
                    own.start - self.start..own.end - self.start,
                    range.end > end,
                )
            })
        });
        self.selection = color;
        self
    }
}

impl IntoElement for PageText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PageText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = match &mut self.body {
            Body::Plain(text) => text.request_layout(id, inspector, window, cx).0,
            Body::Mixed(text, laid_out) => {
                let style = window.text_style();
                let line = window.pixel_snap(
                    style
                        .line_height
                        .to_pixels(text.size.into(), window.rem_size()),
                );
                let (text, laid_out, align) = (text.clone(), laid_out.clone(), style.text_align);
                window.request_measured_layout(
                    Default::default(),
                    move |known, available, window, _| {
                        let width = known.width.or(match available.width {
                            AvailableSpace::Definite(width) => Some(width),
                            _ => None,
                        });
                        let lines = text.lines(width, line, align, window);
                        let wide = known.width.unwrap_or(lines.width);
                        let tall = lines.height;
                        *laid_out.borrow_mut() = Some(lines);
                        size(wide, tall)
                    },
                )
            }
        };
        (layout, ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Body::Plain(text) = &mut self.body {
            text.prepaint(id, inspector, bounds, &mut (), window, cx);
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = match &mut self.body {
            Body::Plain(text) => {
                let layout = text.layout().clone();
                if let Some((range, continues)) = &self.selected {
                    let place = |at: usize| layout.position_for_index(at);
                    if let (Some(start), Some(end)) = (place(range.start), place(range.end)) {
                        let line = layout.line_height();
                        for quad in selection_quads(start, end, bounds, line, *continues) {
                            window.paint_quad(fill(quad, self.selection));
                        }
                    }
                }
                text.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
                Layout::Plain(layout)
            }
            Body::Mixed(text, laid_out) => {
                let Some(lines) = laid_out.borrow().clone() else {
                    return;
                };
                lines.paint(
                    bounds,
                    self.selected.as_ref().map(|(range, _)| range),
                    (self.selection, text.code_background),
                    window,
                    cx,
                );
                Layout::Mixed(lines)
            }
        };
        self.screen.texts.borrow_mut().push(Painted {
            text: self.text,
            start: self.start,
            len: self.len,
            bounds,
            layout,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words<'a>(text: &'a str, starts: &[usize]) -> Vec<&'a str> {
        let mut from = 0;
        breaks(text, starts)
            .into_iter()
            .map(|end| &text[std::mem::replace(&mut from, end)..end])
            .collect()
    }

    #[test]
    fn lines_break_after_whitespace() {
        assert_eq!(words("a  b\nc", &[0]), ["a  ", "b\n", "c"]);
        // Code and the punctuation after it stay together.
        assert_eq!(
            words("run `x`, then", &[0, 4, 7]),
            ["run ", "`x`, ", "then"]
        );
        // Code that starts with a space isn't broken inside it.
        assert_eq!(words("a  b", &[0, 2]), ["a ", " ", "b"]);
    }

    #[test]
    fn lines_break_between_characters_that_need_no_spaces() {
        assert_eq!(words("日本 ab", &[0]), ["日", "本 ", "ab"]);
        assert_eq!(words("x日本", &[0]), ["x日", "本"]);
    }

    #[test]
    fn a_selection_fills_the_lines_between() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(60.)));
        let line = px(20.);
        let corners = |quads: Vec<Bounds<Pixels>>| -> Vec<(f32, f32, f32, f32)> {
            quads
                .iter()
                .map(|q| {
                    (
                        q.left().into(),
                        q.top().into(),
                        q.right().into(),
                        q.bottom().into(),
                    )
                })
                .collect()
        };
        let start = point(px(40.), px(20.));
        assert_eq!(
            corners(selection_quads(
                start,
                point(px(30.), px(60.)),
                bounds,
                line,
                false
            )),
            [
                (40., 20., 110., 40.),
                (10., 40., 110., 60.),
                (10., 60., 30., 80.)
            ]
        );
        // On to the edge when it goes on after this text.
        assert_eq!(
            corners(selection_quads(
                start,
                point(px(60.), px(20.)),
                bounds,
                line,
                true
            )),
            [(40., 20., 110., 40.)]
        );
    }
}
