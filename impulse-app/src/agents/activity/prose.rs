//! What an agent wrote, as formatted Markdown in the detail: its last
//! message, a subagent's report, a message between agents and its reply.
//!
//! The text isn't trusted, and nothing it says is dropped:
//! [`markdown_blocks::parse_message`] gives HTML as the text that was typed
//! and writes out characters that would hide some of it. A picture is its description and is never loaded, code has no Run
//! button, and links go through [`crate::ui::links`]. Long code lines wrap, so
//! nothing here scrolls but the detail, a list whose rows are a text's parts:
//! only those on screen are laid out, however long it is.

use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, AnyElement, Div, FontWeight, Hsla, InteractiveText, SharedString,
    StyledText,
};
use impulse_kit::markdown_blocks::{self, Align, Block, Inlines};
use impulse_kit::markdown_page::PageText;

use crate::editor::markdown_view::{span_run, MarkdownColors, MONO};

/// The detail's text size and line height.
pub(super) const TEXT: f32 = 12.;
pub(super) const LINE: f32 = 1.45;
const CODE: f32 = 11.5;
const GAP: f32 = 8.;
/// Between a list's items.
const ITEM_GAP: f32 = 3.;

/// A text parsed once, kept while it's shown.
pub(super) struct Prose {
    source: SharedString,
    parts: Vec<Part>,
}

/// The same one: a text that changed is parsed into another.
impl PartialEq for Prose {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

/// A [`Block`] with its texts ready to draw.
enum Part {
    Heading(u8, PageText),
    Paragraph(PageText),
    /// A picture's description.
    Picture(SharedString),
    Code(SharedString),
    Quote(Vec<Part>),
    /// Each item's marker and what's in it, and whether it goes on with the
    /// list before it.
    List(Vec<(Marker, Vec<Part>)>, bool),
    /// The columns' sides, and the rows, the first of them a header.
    Table(Vec<Align>, Vec<Vec<PageText>>),
    Rule,
}

enum Marker {
    Text(SharedString),
    Task(bool),
}

impl Prose {
    pub(super) fn new(source: SharedString) -> Rc<Self> {
        // Each item of a list a part of its own.
        let parts = parts(markdown_blocks::parse_message(&source))
            .into_iter()
            .flat_map(|part| match part {
                Part::List(items, _) => items
                    .into_iter()
                    .enumerate()
                    .map(|(n, item)| Part::List(vec![item], n > 0))
                    .collect(),
                part => vec![part],
            })
            .collect();
        Rc::new(Self { source, parts })
    }

    pub(super) fn is_of(&self, source: &str) -> bool {
        self.source.as_ref() == source
    }

    pub(super) fn parts(&self) -> usize {
        self.parts.len()
    }

    /// The space over a part that isn't the first.
    pub(super) fn gap(&self, part: usize) -> f32 {
        match self.parts[part] {
            Part::List(_, true) => ITEM_GAP,
            _ => GAP,
        }
    }

    pub(super) fn part(&self, part: usize, color: Hsla, c: MarkdownColors) -> Div {
        let mut painter = Painter { c, texts: 0 };
        div()
            .text_size(px(TEXT))
            .line_height(gpui_kit::relative(LINE))
            .text_color(color)
            .child(painter.part(&self.parts[part], color))
    }

    /// What's drawn, one word to a block.
    #[cfg(debug_assertions)]
    pub(super) fn debug_parts(&self) -> Vec<&'static str> {
        self.parts
            .iter()
            .filter(|part| !matches!(part, Part::List(_, true)))
            .map(|part| match part {
                Part::Heading(..) => "heading",
                Part::Paragraph(_) => "paragraph",
                Part::Picture(_) => "picture",
                Part::Code(_) => "code",
                Part::Quote(_) => "quote",
                Part::List(..) => "list",
                Part::Table(..) => "table",
                Part::Rule => "rule",
            })
            .collect()
    }
}

fn parts(blocks: Vec<Block>) -> Vec<Part> {
    blocks
        .into_iter()
        .map(|block| match block {
            Block::Heading { level, text } => Part::Heading(level, linked(text)),
            Block::Paragraph(text) => Part::Paragraph(linked(text)),
            Block::Image { url, alt } => {
                let address = || impulse_kit::hidden_text::revealed_prose(&url);
                Part::Picture(
                    if alt.trim().is_empty() {
                        address()
                    } else {
                        alt
                    }
                    .into(),
                )
            }
            Block::Code { text, .. } => Part::Code(text.into()),
            Block::Quote(blocks) => Part::Quote(parts(blocks)),
            Block::List {
                ordered,
                start,
                items,
            } => Part::List(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(n, item)| {
                        let marker = match item.task {
                            Some(done) => Marker::Task(done),
                            None if ordered => {
                                Marker::Text(format!("{}.", start.saturating_add(n)).into())
                            }
                            None => Marker::Text("\u{2022}".into()),
                        };
                        (marker, parts(item.blocks))
                    })
                    .collect(),
                false,
            ),
            Block::Table {
                aligns,
                header,
                rows,
            } => Part::Table(
                aligns,
                std::iter::once(header)
                    .chain(rows)
                    .map(|cells| cells.into_iter().map(linked).collect())
                    .collect(),
            ),
            Block::Rule => Part::Rule,
        })
        .collect()
}

/// `inlines` with only the links a click can do something with: a path has
/// no folder here to start from.
fn linked(mut inlines: Inlines) -> PageText {
    for span in &mut inlines {
        span.link = span.link.take().filter(|url| crate::ui::links::is_url(url));
    }
    PageText::new(inlines)
}

fn flow(gap: f32) -> Div {
    div().flex().flex_col().min_w_0().gap(px(gap))
}

struct Painter {
    c: MarkdownColors,
    /// How many texts so far: each with links needs an id.
    texts: usize,
}

impl Painter {
    fn parts(&mut self, parts: &[Part], color: Hsla) -> Vec<AnyElement> {
        parts.iter().map(|part| self.part(part, color)).collect()
    }

    fn part(&mut self, part: &Part, color: Hsla) -> AnyElement {
        let c = self.c;
        match part {
            Part::Heading(level, text) => div()
                .min_w_0()
                .pt(px(2.))
                .text_size(px(if *level <= 2 { TEXT + 1.5 } else { TEXT }))
                .child(self.text(text, c.heading, true))
                .into_any_element(),
            Part::Paragraph(text) => div()
                .min_w_0()
                .child(self.text(text, color, false))
                .into_any_element(),
            Part::Picture(alt) => div()
                .min_w_0()
                .text_color(c.quote)
                .child(alt.clone())
                .into_any_element(),
            Part::Code(text) => div()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(5.))
                .border_1()
                .border_color(c.border)
                .bg(c.code_bg)
                .font_family(MONO)
                .font_features(gpui_kit::FontFeatures::disable_ligatures())
                .text_size(px(CODE))
                .text_color(c.fg)
                .child(text.clone())
                .into_any_element(),
            Part::Quote(parts) => flow(GAP)
                .pl(px(10.))
                .border_l(px(2.))
                .border_color(c.border)
                .text_color(c.quote)
                .children(self.parts(parts, c.quote))
                .into_any_element(),
            Part::List(items, _) => flow(ITEM_GAP)
                .children(items.iter().map(|(marker, parts)| {
                    div()
                        .flex()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .min_w(px(14.))
                                .justify_end()
                                .child(self.marker(marker)),
                        )
                        .child(flow(4.).flex_1().children(self.parts(parts, color)))
                }))
                .into_any_element(),
            Part::Table(aligns, rows) => div()
                .flex()
                .flex_col()
                .min_w_0()
                .border_t_1()
                .border_l_1()
                .border_color(c.border)
                .children(rows.iter().enumerate().map(|(n, cells)| {
                    let head = n == 0;
                    div()
                        .flex()
                        .min_w_0()
                        .border_b_1()
                        .border_color(c.border)
                        .when(head, |d| d.bg(c.code_bg))
                        .children(cells.iter().enumerate().map(|(column, text)| {
                            let align = aligns.get(column).copied().unwrap_or(Align::None);
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(4.))
                                .border_r_1()
                                .border_color(c.border)
                                .when(align == Align::Center, |d| d.text_center())
                                .when(align == Align::Right, |d| d.text_right())
                                .child(self.text(text, color, head))
                        }))
                }))
                .into_any_element(),
            Part::Rule => div().h(px(1.)).bg(c.border).into_any_element(),
        }
    }

    fn marker(&self, marker: &Marker) -> AnyElement {
        let c = self.c;
        match marker {
            Marker::Text(text) => div().text_color(c.quote).child(text.clone()).into_any(),
            Marker::Task(done) => div()
                .mt(px(3.))
                .size(px(11.))
                .rounded(px(3.))
                .border_1()
                .border_color(c.quote)
                .when(*done, |d| {
                    d.bg(c.link)
                        .child(crate::workbench::chrome::icon("check", 9., c.link_text))
                })
                .into_any(),
        }
    }

    fn text(&mut self, text: &PageText, color: Hsla, bold: bool) -> AnyElement {
        let c = self.c;
        let runs = text
            .spans
            .iter()
            .map(|span| {
                let mut run = span_run(span, c, color, bold);
                if bold {
                    run.font.weight = FontWeight::SEMIBOLD;
                }
                run.background_color = span.code.then_some(c.code_bg);
                run
            })
            .collect();
        let styled = StyledText::new(SharedString::from(text.text.clone())).with_runs(runs);
        let (ranges, urls): (Vec<_>, Vec<_>) = text
            .spans
            .iter()
            .filter_map(|span| Some((span.range.clone(), span.link.clone()?)))
            .unzip();
        if urls.is_empty() {
            return styled.into_any_element();
        }
        let tip_ranges = ranges.clone();
        let tip_urls = urls.clone();
        self.texts += 1;
        InteractiveText::new(("prose-text", self.texts), styled)
            .on_click(ranges, move |n, window, cx| {
                crate::ui::links::open(&urls[n], "An agent's text", window, cx)
            })
            .tooltip(move |index, window, cx| {
                let shown = link_tooltip(index, &tip_ranges, &tip_urls)?;
                Some(crate::workbench::chrome::tooltip(shown)(window, cx))
            })
            .into_any_element()
    }
}

/// The revealed target URL for hovering byte `index` inside an interactive
/// text's clickable link `ranges`.
fn link_tooltip(
    index: usize,
    ranges: &[std::ops::Range<usize>],
    urls: &[String],
) -> Option<String> {
    let n = ranges.iter().position(|r| r.contains(&index))?;
    Some(impulse_kit::hidden_text::revealed(&urls[n]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_is_text_and_pictures_are_their_descriptions() {
        let prose = Prose::new(
            "<script>x</script>\n\nSee ![a chart](https://example.com/c.png) <b>now</b>.\n\n\
             ![alone](file:///etc/passwd)\n\n![](/tmp/c.png)"
                .into(),
        );
        assert_eq!(
            prose.debug_parts(),
            ["paragraph", "paragraph", "picture", "picture"]
        );
        let (Part::Paragraph(script), Part::Paragraph(text)) = (&prose.parts[0], &prose.parts[1])
        else {
            unreachable!()
        };
        assert_eq!(&*script.text, "<script>x</script>");
        assert_eq!(&*text.text, "See a chart <b>now</b>.");
        let Part::Picture(alone) = &prose.parts[2] else {
            unreachable!()
        };
        assert_eq!(alone, "alone");
    }

    #[test]
    fn only_links_that_lead_somewhere_are_links() {
        let prose = Prose::new(
            "[a](https://a.example) [b](src/b.rs) [c](src/c.rs:12) [d](Makefile:12)".into(),
        );
        let Part::Paragraph(text) = &prose.parts[0] else {
            unreachable!()
        };
        assert_eq!(&*text.text, "a b c d");
        let links: Vec<_> = text
            .spans
            .iter()
            .filter_map(|s| s.link.as_deref())
            .collect();
        assert_eq!(links, ["https://a.example"]);
    }

    #[test]
    fn link_tooltip_reveals_hidden_characters_and_ignores_plain_text() {
        let ranges = [4..10, 14..20];
        let urls = [
            "https://a.example/\u{202E}file".to_string(),
            "https://b.example/ok".to_string(),
        ];
        assert_eq!(link_tooltip(0, &ranges, &urls), None);
        assert_eq!(
            link_tooltip(5, &ranges, &urls).as_deref(),
            Some("https://a.example/\\u{202E}file")
        );
        assert_eq!(link_tooltip(10, &ranges, &urls), None);
        assert_eq!(
            link_tooltip(15, &ranges, &urls).as_deref(),
            Some("https://b.example/ok")
        );
    }
}
