//! A Markdown document as the rows its preview draws (`markdown_view.rs` in
//! the app): [`crate::markdown_blocks`]' blocks flattened, so a list can
//! draw the few on screen and skip the rest. List items, table rows and
//! stretches of a long code block are rows of their own, each carrying the
//! quotes and list items it sits in ([`Wrap`]) and the space around it.
//!
//! Text is kept apart from the rows ([`PageText`]): a paragraph, heading,
//! table cell or code block is one text wherever its rows end, which is
//! what selecting, double-clicking and copying go by. They work on
//! positions in the document ([`At`]), so on rows that aren't drawn too.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use unicode_width::UnicodeWidthChar;

use crate::markdown_blocks::{self, Align, Block, Inlines};

/// The page's text size, in points; its margins are in ems of it.
pub const BODY: f32 = 15.;
/// The page's line height, in ems.
pub const LINE_HEIGHT: f32 = 1.6;
/// The page's padding above the first block and below the last.
pub const PAGE_PADDING: f32 = 24.;
/// The most lines of a code block one row holds.
pub const CODE_ROW_LINES: usize = 8;

/// A heading's text size.
pub fn heading_size(level: u8) -> f32 {
    BODY * match level {
        1 => 2.,
        2 => 1.5,
        3 => 1.25,
        4 => 1.,
        5 => 0.83,
        _ => 0.67,
    }
}

/// How a stretch of a [`PageText`] looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PageSpan {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// A link's target.
    pub link: Option<String>,
}

/// One text of the page: a paragraph, heading, table cell or code block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageText {
    pub text: Arc<str>,
    /// Its spans, in order, covering all of it; none for a code block.
    pub spans: Vec<PageSpan>,
}

impl PageText {
    pub fn new(inlines: Inlines) -> Self {
        let mut text = String::new();
        let mut spans = Vec::with_capacity(inlines.len());
        for span in inlines {
            let start = text.len();
            text.push_str(&span.text);
            spans.push(PageSpan {
                range: start..text.len(),
                bold: span.bold,
                italic: span.italic,
                strike: span.strike,
                code: span.code,
                link: span.link,
            });
        }
        PageText {
            text: text.into(),
            spans,
        }
    }

    /// Whether it holds inline code, set smaller in a background of its own.
    pub fn has_code(&self) -> bool {
        self.spans.iter().any(|span| span.code)
    }

    /// The span at byte `offset`.
    pub fn span_at(&self, offset: usize) -> Option<&PageSpan> {
        let after = self.spans.partition_point(|s| s.range.end <= offset);
        self.spans.get(after).filter(|s| s.range.contains(&offset))
    }

    /// What copying `range` gives: the text, except that a hard break in a
    /// paragraph with inline code copies as a space.
    fn copy(&self, range: Range<usize>) -> String {
        let text = &self.text[range];
        if self.has_code() {
            text.replace('\n', " ")
        } else {
            text.to_string()
        }
    }
}

/// Something a row sits in, with the space above and below it: only the
/// first row in it has the space above, and only the last the one below.
#[derive(Clone, Debug, PartialEq)]
pub struct Wrap {
    pub kind: WrapKind,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WrapKind {
    Quote,
    /// A list item, its marker on its first row.
    Item(Option<Marker>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Marker {
    Bullet,
    Number(usize),
    /// A task: done or not.
    Task(bool),
}

/// A row of the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// What it sits in, outermost first.
    pub wraps: Vec<Wrap>,
    /// The space above and below it, inside `wraps`.
    pub top: f32,
    pub bottom: f32,
    pub content: Content,
}

/// What a row shows; texts and code blocks by index in their [`Page`].
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Nothing: an empty quote or list item.
    Empty,
    Paragraph {
        text: usize,
    },
    Heading {
        level: u8,
        text: usize,
    },
    /// Lines of a code block: `range` of its text, without the last line's
    /// newline.
    Code {
        code: usize,
        range: Range<usize>,
        first: bool,
        last: bool,
    },
    /// A fenced `mermaid` diagram block: rendered natively to SVG in the
    /// preview (falling back to the source in `texts[text]` on error or
    /// when toggled to source view).
    Mermaid {
        text: usize,
    },
    TableRow {
        aligns: Arc<[Align]>,
        /// Its cells, one text each.
        cells: Range<usize>,
        head: bool,
        /// The table's first row, with its top border.
        first: bool,
    },
    Image {
        url: String,
        alt: String,
    },
    Rule,
}

/// A code block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageCode {
    pub text: usize,
    pub language: String,
    /// Its widest line, by columns: what it scrolls sideways to.
    pub widest: Range<usize>,
}

/// A place in the page's text: a text, and a byte offset in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct At {
    pub text: usize,
    pub offset: usize,
}

/// What changed from one page to the next, in its rows or its texts: the
/// first `same_above` of them and the last `same_below` are as they were.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub same_above: usize,
    pub same_below: usize,
    /// How many there were, and are.
    pub before: usize,
    pub after: usize,
}

impl Change {
    fn between(old: &[u64], new: &[u64]) -> Self {
        let same_above = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let same_below = old[same_above..]
            .iter()
            .rev()
            .zip(new[same_above..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        Change {
            same_above,
            same_below,
            before: old.len(),
            after: new.len(),
        }
    }

    /// Where the one that was at `index` is: `None` when it changed.
    pub fn moved(&self, index: usize) -> Option<usize> {
        if index < self.same_above {
            Some(index)
        } else if index < self.before && index >= self.before - self.same_below {
            Some(index + self.after - self.before)
        } else {
            None
        }
    }
}

/// A document ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub texts: Vec<PageText>,
    pub codes: Vec<PageCode>,
    pub rows: Vec<Row>,
    /// Each top-level heading's anchor and row
    /// ([`markdown_blocks::heading_slugs`]).
    pub anchors: Vec<(String, usize)>,
    /// What each row and text shows, hashed, for [`Page::rows_changed`].
    row_keys: Vec<u64>,
    text_keys: Vec<u64>,
}

impl Page {
    /// `source` parsed and flattened.
    pub fn parse(source: &str) -> Self {
        Self::new(markdown_blocks::parse(source))
    }

    pub fn new(blocks: Vec<Block>) -> Self {
        let slugs = markdown_blocks::heading_slugs(&blocks);
        let mut flattener = Flattener::default();
        let starts = flattener.flow(blocks, Flow::Page);
        let mut page = flattener.page;
        page.anchors = slugs
            .into_iter()
            .map(|(block, slug)| (slug, starts[block]))
            .collect();
        page.text_keys = page
            .texts
            .iter()
            .map(|text| key(|h| text.hash(h)))
            .collect();
        page.row_keys = page.rows.iter().map(|row| page.row_key(row)).collect();
        page
    }

    /// The row an `#anchor` names.
    pub fn anchor(&self, slug: &str) -> Option<usize> {
        self.anchors
            .iter()
            .find(|(anchor, _)| anchor == slug)
            .map(|(_, row)| *row)
    }

    /// The rows that differ from `old`'s.
    pub fn rows_changed(&self, old: &Page) -> Change {
        Change::between(&old.row_keys, &self.row_keys)
    }

    /// The texts that differ from `old`'s.
    pub fn texts_changed(&self, old: &Page) -> Change {
        Change::between(&old.text_keys, &self.text_keys)
    }

    /// The whole page's text, as Select All takes it.
    pub fn everything(&self) -> Option<(At, At)> {
        let last = self.texts.len().checked_sub(1)?;
        Some((
            At::default(),
            At {
                text: last,
                offset: self.texts[last].text.len(),
            },
        ))
    }

    /// The part of `text` between `start` and `end`, which are in order.
    /// An offset past the text's end or inside a character is taken back to
    /// the nearest one before it that isn't.
    pub fn selected(&self, text: usize, start: At, end: At) -> Option<Range<usize>> {
        if !(start.text..=end.text).contains(&text) {
            return None;
        }
        let source = &self.texts.get(text)?.text;
        let within = |offset: usize| {
            let mut offset = offset.min(source.len());
            while !source.is_char_boundary(offset) {
                offset -= 1;
            }
            offset
        };
        let from = if text == start.text {
            within(start.offset)
        } else {
            0
        };
        let to = if text == end.text {
            within(end.offset)
        } else {
            source.len()
        };
        (from < to).then_some(from..to)
    }

    /// The text between `start` and `end`, which are in order: each
    /// paragraph, cell and code block a line apart, blank ones left out.
    pub fn copy(&self, start: At, end: At) -> String {
        let mut out = String::new();
        for text in start.text..=end.text.min(self.texts.len().saturating_sub(1)) {
            let Some(range) = self.selected(text, start, end) else {
                continue;
            };
            let part = self.texts[text].copy(range);
            if part.trim().is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&part);
        }
        out
    }

    /// About how tall the rows are on average, drawn `width` points wide:
    /// what the rows not drawn yet count for in the scrollbar.
    pub fn average_height(&self, width: f32) -> f32 {
        if self.rows.is_empty() {
            return 0.;
        }
        let total: f32 = self.rows.iter().map(|row| self.height(row, width)).sum();
        (total + 2. * PAGE_PADDING) / self.rows.len() as f32
    }

    fn height(&self, row: &Row, width: f32) -> f32 {
        let line = BODY * LINE_HEIGHT;
        let mut inner = width;
        let mut height = row.top + row.bottom;
        for wrap in &row.wraps {
            height += wrap.top + wrap.bottom;
            inner -= match wrap.kind {
                WrapKind::Quote => 19.,
                WrapKind::Item(_) => 2. * BODY,
            };
        }
        // A letter of the UI font is about half an em wide.
        let lines = |text: usize, size: f32, width: f32| {
            let letters = self.texts[text].text.len() as f32;
            (letters * size * 0.5 / width.max(size)).ceil().max(1.)
        };
        height
            + match &row.content {
                Content::Empty => 0.,
                Content::Paragraph { text } => lines(*text, BODY, inner) * line,
                Content::Heading { level, text } => {
                    let size = heading_size(*level);
                    lines(*text, size, inner) * size * 1.3
                }
                Content::Code {
                    code,
                    range,
                    first,
                    last,
                } => {
                    let text = &self.texts[self.codes[*code].text].text[range.clone()];
                    let count = text.matches('\n').count() + 1;
                    let edges = usize::from(*first) + usize::from(*last);
                    count as f32 * line + edges as f32 * 15.
                }
                Content::TableRow { cells, .. } => {
                    let cell = inner / cells.len().max(1) as f32 - 25.;
                    let most = cells
                        .clone()
                        .map(|text| lines(text, BODY, cell))
                        .fold(1., f32::max);
                    most * line + 17.
                }
                // Not known until it's loaded.
                Content::Mermaid { .. } => 12. * line,
                Content::Image { .. } => 10. * line,
                Content::Rule => 1.,
            }
    }

    fn row_key(&self, row: &Row) -> u64 {
        key(|h| {
            for wrap in &row.wraps {
                (&wrap.kind, wrap.top.to_bits(), wrap.bottom.to_bits()).hash(h);
            }
            (row.top.to_bits(), row.bottom.to_bits()).hash(h);
            std::mem::discriminant(&row.content).hash(h);
            match &row.content {
                Content::Empty | Content::Rule => {}
                Content::Paragraph { text } => self.text_keys[*text].hash(h),
                Content::Heading { level, text } => (level, self.text_keys[*text]).hash(h),
                Content::Code {
                    code,
                    range,
                    first,
                    last,
                } => {
                    let code = &self.codes[*code];
                    let text = &self.texts[code.text].text[range.clone()];
                    (&code.language, text, first, last).hash(h);
                }
                Content::Mermaid { text } => self.text_keys[*text].hash(h),
                Content::TableRow {
                    aligns,
                    cells,
                    head,
                    first,
                } => {
                    (aligns, head, first).hash(h);
                    self.text_keys[cells.clone()].hash(h);
                }
                Content::Image { url, alt } => (url, alt).hash(h),
            }
        })
    }
}

fn key(hash: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash(&mut hasher);
    hasher.finish()
}

/// Where blocks are laid out: their margins and paragraphs' differ.
#[derive(Clone, Copy, PartialEq)]
enum Flow {
    /// The page: the first block's top margin and the last's bottom one
    /// stay (the body's padding keeps them from collapsing).
    Page,
    /// Inside a quote: the outer margins collapse into the quote's.
    Nested,
    /// A list item: tight, its paragraphs without margins.
    Item,
}

/// A block's top and bottom margins, the page's CSS (`h1` 1.2em and
/// 0.4em of its size, `p` 0.6em, `pre`, `blockquote` and `table` 0.8em,
/// `hr` 1.5em).
fn margins(block: &Block, flow: Flow) -> (f32, f32) {
    match block {
        Block::Heading { level, .. } => {
            let size = heading_size(*level);
            (size * 1.2, size * 0.4)
        }
        Block::Paragraph(_) if flow == Flow::Item => (0., 0.),
        Block::Paragraph(_) | Block::List { .. } | Block::Image { .. } => (BODY * 0.6, BODY * 0.6),
        Block::Code { .. } | Block::Quote(_) | Block::Table { .. } => (BODY * 0.8, BODY * 0.8),
        Block::Rule => (BODY * 1.5, BODY * 1.5),
    }
}

/// A list item's margins above and below.
const ITEM_MARGIN: f32 = BODY * 0.2;

#[derive(Default)]
struct Flattener {
    page: Page,
    /// What the next row sits in, with the space above each not used yet.
    wraps: Vec<Wrap>,
}

impl Flattener {
    /// `blocks`, each spaced from the one before by the larger of the two
    /// margins between them (CSS's collapsing margins), not their sum: each
    /// one's first row.
    fn flow(&mut self, blocks: Vec<Block>, flow: Flow) -> Vec<usize> {
        let mut starts = Vec::with_capacity(blocks.len());
        let mut above: Option<f32> = None;
        let count = blocks.len();
        for (i, block) in blocks.into_iter().enumerate() {
            let (top, bottom) = margins(&block, flow);
            let gap = match above {
                Some(above) => above.max(top),
                None if flow == Flow::Page => top,
                None => 0.,
            };
            above = Some(bottom);
            starts.push(self.page.rows.len());
            self.block(block, gap);
            if i + 1 == count && flow == Flow::Page {
                if let Some(row) = self.page.rows.last_mut() {
                    match row.wraps.first_mut() {
                        Some(wrap) => wrap.bottom += bottom,
                        None => row.bottom += bottom,
                    }
                }
            }
        }
        starts
    }

    fn row(&mut self, top: f32, content: Content) {
        self.page.rows.push(Row {
            wraps: self.wraps.clone(),
            top,
            bottom: 0.,
            content,
        });
        // The rows after it in the same wraps have neither their space
        // above nor their marker.
        for wrap in &mut self.wraps {
            wrap.top = 0.;
            if let WrapKind::Item(marker) = &mut wrap.kind {
                *marker = None;
            }
        }
    }

    /// `blocks` inside a quote or list item.
    fn wrapped(&mut self, kind: WrapKind, top: f32, bottom: f32, blocks: Vec<Block>, flow: Flow) {
        let depth = self.wraps.len();
        self.wraps.push(Wrap {
            kind,
            top,
            bottom: 0.,
        });
        let before = self.page.rows.len();
        self.flow(blocks, flow);
        if self.page.rows.len() == before {
            self.row(0., Content::Empty);
        }
        self.wraps.pop();
        if let Some(row) = self.page.rows.last_mut() {
            row.wraps[depth].bottom += bottom;
        }
    }

    fn text(&mut self, inlines: Inlines) -> usize {
        self.page.texts.push(PageText::new(inlines));
        self.page.texts.len() - 1
    }

    fn block(&mut self, block: Block, top: f32) {
        match block {
            Block::Heading { level, text } => {
                let text = self.text(text);
                self.row(top, Content::Heading { level, text });
            }
            Block::Paragraph(text) => {
                let text = self.text(text);
                self.row(top, Content::Paragraph { text });
            }
            Block::Code { language, text } if markdown_blocks::is_mermaid(&language) => {
                self.mermaid(text, top);
            }
            Block::Code { language, text } => self.code(language, text, top),
            Block::Quote(blocks) => self.wrapped(WrapKind::Quote, top, 0., blocks, Flow::Nested),
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (n, item) in items.into_iter().enumerate() {
                    let marker = match item.task {
                        Some(done) => Marker::Task(done),
                        None if ordered => Marker::Number(start.saturating_add(n)),
                        None => Marker::Bullet,
                    };
                    self.wrapped(
                        WrapKind::Item(Some(marker)),
                        ITEM_MARGIN + if n == 0 { top } else { 0. },
                        ITEM_MARGIN,
                        item.blocks,
                        Flow::Item,
                    );
                }
            }
            Block::Table {
                aligns,
                header,
                rows,
            } => {
                let aligns: Arc<[Align]> = aligns.into();
                let mut first = true;
                let head = (!header.is_empty()).then_some(header);
                let has_head = head.is_some();
                for (n, cells) in head.into_iter().chain(rows).enumerate() {
                    let from = self.page.texts.len();
                    for cell in cells {
                        self.text(cell);
                    }
                    let content = Content::TableRow {
                        aligns: aligns.clone(),
                        cells: from..self.page.texts.len(),
                        head: has_head && n == 0,
                        first,
                    };
                    self.row(if first { top } else { 0. }, content);
                    first = false;
                }
            }
            Block::Image { url, alt } => self.row(top, Content::Image { url, alt }),
            Block::Rule => self.row(top, Content::Rule),
        }
    }

    /// A Mermaid diagram block: one row whose source stays in `texts` so
    /// selecting and copying across the page still includes it.
    fn mermaid(&mut self, source: String, top: f32) {
        self.page.texts.push(PageText {
            text: source.into(),
            spans: Vec::new(),
        });
        let text = self.page.texts.len() - 1;
        self.row(top, Content::Mermaid { text });
    }

    /// A code block, a few lines to a row.
    fn code(&mut self, language: String, source: String, top: f32) {
        let columns = |line: &str| -> usize {
            line.chars()
                .map(|c| if c == '\t' { 4 } else { c.width().unwrap_or(0) })
                .sum()
        };
        let mut widest = (0, 0..0);
        // Each row's lines, without the last one's newline.
        let mut rows: Vec<Range<usize>> = Vec::new();
        let mut start = 0;
        for (n, line) in source.split('\n').enumerate() {
            let end = start + line.len();
            let wide = columns(line);
            if wide > widest.0 {
                widest = (wide, start..end);
            }
            match rows.last_mut() {
                Some(row) if n % CODE_ROW_LINES != 0 => row.end = end,
                _ => rows.push(start..end),
            }
            start = end + 1;
        }
        self.page.texts.push(PageText {
            text: source.into(),
            spans: Vec::new(),
        });
        self.page.codes.push(PageCode {
            text: self.page.texts.len() - 1,
            language,
            widest: widest.1,
        });
        let code = self.page.codes.len() - 1;
        let count = rows.len();
        for (n, range) in rows.into_iter().enumerate() {
            let content = Content::Code {
                code,
                range,
                first: n == 0,
                last: n + 1 == count,
            };
            self.row(if n == 0 { top } else { 0. }, content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(page: &Page) -> Vec<&str> {
        page.texts.iter().map(|t| &*t.text).collect()
    }

    fn at(text: usize, offset: usize) -> At {
        At { text, offset }
    }

    #[test]
    fn margins_collapse_between_blocks_and_into_quotes() {
        let page = Page::parse("# Title\n\nOne\n\nTwo\n\n> quoted\n>\n> more\n\nLast\n");
        let space: Vec<(f32, f32)> = page.rows.iter().map(|r| (r.top, r.bottom)).collect();
        assert_eq!(
            space,
            [
                (36., 0.),
                (12., 0.),
                (9., 0.),
                // The quote's space is above its rule, not inside it.
                (0., 0.),
                (9., 0.),
                (12., 9.),
            ]
        );
        assert_eq!(page.rows[3].wraps[0].top, 12.);
        assert_eq!(page.rows[4].wraps[0].top, 0.);
    }

    #[test]
    fn list_items_are_rows_with_their_marker_on_the_first() {
        let page = Page::parse("3. three\n\n   more\n4. four\n   - [x] done\n   - \n");
        let markers: Vec<Vec<Option<Marker>>> = page
            .rows
            .iter()
            .map(|r| {
                r.wraps
                    .iter()
                    .map(|w| match &w.kind {
                        WrapKind::Item(marker) => marker.clone(),
                        WrapKind::Quote => None,
                    })
                    .collect()
            })
            .collect();
        assert_eq!(
            markers,
            [
                vec![Some(Marker::Number(3))],
                vec![None],
                vec![Some(Marker::Number(4))],
                vec![None, Some(Marker::Task(true))],
                vec![None, Some(Marker::Bullet)],
            ]
        );
        assert_eq!(page.rows[4].content, Content::Empty);
        // The first item's own margin and the list's above it.
        assert_eq!(page.rows[0].wraps[0].top, 12.);
        assert_eq!(page.rows[0].wraps[0].bottom, 0.);
        assert_eq!(page.rows[1].wraps[0].bottom, 3.);
        // The last row ends its own item, the outer one and the list.
        assert_eq!(page.rows[4].wraps[1].bottom, 3.);
        assert_eq!(page.rows[4].wraps[0].bottom, 12.);
    }

    #[test]
    fn long_code_splits_into_rows_of_one_text() {
        let code: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
        let code = code.join("\n");
        let page = Page::parse(&format!("```rust\n{code}\n```\n"));
        assert_eq!(texts(&page), [code.as_str()]);
        let rows: Vec<(&str, bool, bool)> = page
            .rows
            .iter()
            .map(|row| match &row.content {
                Content::Code {
                    range, first, last, ..
                } => (&code[range.clone()], *first, *last),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].0.starts_with("line 0\n") && rows[0].0.ends_with("line 7"));
        assert!(rows[1].0.starts_with("line 8\n") && rows[2].0.ends_with("line 19"));
        assert_eq!(
            rows.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>(),
            [(true, false), (false, false), (false, true)]
        );
        assert_eq!(&code[page.codes[0].widest.clone()], "line 10");
        // Copied across its rows, it's the code as written.
        let (start, end) = page.everything().unwrap();
        assert_eq!(page.copy(start, end), code);
    }

    #[test]
    fn an_empty_code_block_is_one_row() {
        let page = Page::parse("```\n```\n");
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.copy(at(0, 0), at(0, 0)), "");
    }

    #[test]
    fn tables_are_a_row_each() {
        let page = Page::parse("| A | B |\n|---|--:|\n| 1 | 2 |\n| 3 | 4 |\n");
        assert_eq!(texts(&page), ["A", "B", "1", "2", "3", "4"]);
        let rows: Vec<(Range<usize>, bool, bool)> = page
            .rows
            .iter()
            .map(|row| match &row.content {
                Content::TableRow {
                    cells, head, first, ..
                } => (cells.clone(), *head, *first),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            rows,
            [
                (0..2, true, true),
                (2..4, false, false),
                (4..6, false, false)
            ]
        );
    }

    #[test]
    fn copies_texts_a_line_apart() {
        let page =
            Page::parse("# Title\n\nSome `code` here  \nand on\n\n| A | |\n|---|---|\n| 1 | 2 |\n");
        let (start, end) = page.everything().unwrap();
        // An empty cell is left out, and a hard break beside inline code is
        // a space.
        assert_eq!(
            page.copy(start, end),
            "Title\nSome code here and on\nA\n1\n2"
        );
        assert_eq!(page.copy(at(0, 3), at(1, 4)), "le\nSome");
        assert_eq!(page.copy(at(1, 5), at(1, 9)), "code");
        assert_eq!(page.copy(at(1, 5), at(1, 5)), "");
        // Without inline code, the break stays one.
        let page = Page::parse("one  \ntwo\n");
        let (start, end) = page.everything().unwrap();
        assert_eq!(page.copy(start, end), "one\ntwo");
        assert_eq!(Page::parse("").everything(), None);
        assert_eq!(Page::parse("").copy(at(0, 0), at(3, 9)), "");
    }

    #[test]
    fn copies_with_offsets_the_text_no_longer_has() {
        let page = Page::parse("caf\u{e9}\n\nend\n");
        // Inside the é, past the end, and in a text that's gone.
        assert_eq!(page.copy(at(0, 1), at(0, 4)), "af");
        assert_eq!(page.copy(at(0, 99), at(1, 99)), "end");
        assert_eq!(page.copy(at(1, 1), at(9, 2)), "nd");
        assert_eq!(page.selected(9, at(0, 0), at(9, 2)), None);
    }

    #[test]
    fn anchors_name_rows() {
        let page = Page::parse("- one\n- two\n\n## Get Started\n\ntext\n\n## Get Started\n");
        assert_eq!(page.anchor("get-started"), Some(2));
        assert_eq!(page.anchor("get-started-1"), Some(4));
        assert_eq!(page.anchor("missing"), None);
    }

    #[test]
    fn an_edit_changes_only_its_rows() {
        let old = Page::parse("# One\n\ntext\n\n- a\n- b\n\nlast\n");
        let new = Page::parse("# One\n\ntext\n\n- a\n- new\n- b\n\nlast\n");
        assert_eq!(
            new.rows_changed(&old),
            Change {
                same_above: 3,
                same_below: 2,
                before: 5,
                after: 6
            }
        );
        assert_eq!(
            old.rows_changed(&old),
            Change {
                same_above: 5,
                same_below: 0,
                before: 5,
                after: 5
            }
        );
        // What's kept for a text stays with it.
        let texts = new.texts_changed(&old);
        assert_eq!(texts.moved(1), Some(1));
        assert_eq!(texts.moved(4), Some(5));
        let edited = Page::parse("# One\n\ntexts\n\n- a\n- b\n\nlast\n").texts_changed(&old);
        assert_eq!(edited.moved(1), None);
        assert_eq!(edited.moved(4), Some(4));
        assert_eq!(edited.moved(5), None);
    }

    #[test]
    fn finds_the_span_at_an_offset() {
        let page = Page::parse("a [link](https://x.dev) `b`\n");
        let text = &page.texts[0];
        assert_eq!(text.span_at(1).unwrap().link, None);
        assert_eq!(
            text.span_at(2).unwrap().link.as_deref(),
            Some("https://x.dev")
        );
        assert!(text.span_at(7).unwrap().code);
        assert_eq!(text.span_at(8), None);
        assert!(text.has_code());
    }

    #[test]
    fn deep_nesting_flattens() {
        let page = Page::parse(&format!("{}deep", "> ".repeat(20_000)));
        assert!(page.rows.iter().all(|r| r.wraps.len() <= 130));
        assert!(page.average_height(600.) > 0.);
    }

    #[test]
    fn mermaid_fences_flatten_as_one_row_and_copy_their_source() {
        let diagram = (0..12)
            .map(|i| format!("    N{i} --> N{}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        let source = format!("flowchart TD\n{diagram}");
        let md = format!("Before\n\n```mermaid\n{source}\n```\n\nAfter\n");
        let page = Page::parse(&md);

        assert_eq!(page.rows.len(), 3);
        assert!(page.codes.is_empty());
        assert_eq!(page.rows[1].content, Content::Mermaid { text: 1 });
        assert_eq!(&*page.texts[1].text, source);

        // Selecting across the diagram copies its underlying Mermaid source.
        let (start, end) = page.everything().unwrap();
        assert_eq!(page.copy(start, end), format!("Before\n{source}\nAfter"));

        // Editing the diagram splices only its row.
        let edited = Page::parse("Before\n\n```mermaid\npie\n\"A\" : 1\n```\n\nAfter\n");
        assert_eq!(
            edited.rows_changed(&page),
            Change {
                same_above: 1,
                same_below: 1,
                before: 3,
                after: 3,
            }
        );

        // Agent prose (`parse_message`) keeps mermaid as a plain code block.
        let msg_blocks = markdown_blocks::parse_message(&md);
        assert!(msg_blocks.iter().any(|b| matches!(
            b,
            Block::Code { language, text } if language == "mermaid" && text == &source
        )));
    }
}
