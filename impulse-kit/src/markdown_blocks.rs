//! Markdown as blocks and styled inline spans, for the native preview (the
//! Swift app renders comrak's HTML in a web view; the Rust app draws these
//! with the same page's styles). Parsed with `comrak` as
//! `markdown_preview::render_html_body` does: GitHub tables,
//! strikethrough and task lists, raw HTML left out.

use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};

use crate::hidden_text::{has_right_to_left, revealed, revealed_prose, revealed_prose_with_rtl};

/// One run of text and how it looks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    /// Inline code.
    pub code: bool,
    /// A link's target.
    pub link: Option<String>,
}

/// A paragraph's (or heading's, or cell's) text.
pub type Inlines = Vec<Span>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    /// A task item: checked or not.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        text: Inlines,
    },
    Paragraph(Inlines),
    /// A fenced or indented code block; `language` is the info string's
    /// first word.
    Code {
        language: String,
        text: String,
    },
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: usize,
        items: Vec<ListItem>,
    },
    Table {
        aligns: Vec<Align>,
        header: Vec<Inlines>,
        rows: Vec<Vec<Inlines>>,
    },
    /// An image on its own line (inside text, an image shows its alt text).
    Image {
        url: String,
        alt: String,
    },
    Rule,
}

/// The shells a code block's language names: these get a Run button.
pub fn is_shell(language: &str) -> bool {
    matches!(
        language,
        "bash" | "sh" | "shell" | "zsh" | "fish" | "console" | "shell-session" | "terminal"
    )
}

/// Whether a code block's language names a Mermaid diagram, which the
/// Markdown preview renders natively to SVG.
pub fn is_mermaid(language: &str) -> bool {
    crate::mermaid::is_mermaid_language(language)
}

/// A shell block's command for its Run button: `$ ` prompts stripped, and
/// when a block has any, only the prompted lines.
pub fn shell_command(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let prompted: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.trim_start().strip_prefix("$ "))
        .collect();
    if prompted.is_empty() {
        lines.join("\n")
    } else {
        prompted.join("\n")
    }
}

/// How deep blocks (quotes in quotes, lists in lists) and inline styles
/// nest before the rest is shown as plain text: each level is a call, and
/// a crafted file could nest deep enough to overflow the stack.
pub const MAX_DEPTH: usize = 64;

/// `source` as blocks; a note instead past
/// [`crate::markdown_preview::MAX_MARKDOWN_SIZE`].
pub fn parse(source: &str) -> Vec<Block> {
    if source.len() > crate::markdown_preview::MAX_MARKDOWN_SIZE {
        return vec![Block::Paragraph(vec![Span {
            text: "This file is too large to preview.".into(),
            ..Span::default()
        }])];
    }
    let arena = comrak::Arena::new();
    blocks(document(&arena, source), 0)
}

/// A message someone typed or an agent wrote, as blocks: as [`parse`] reads
/// it, but with nothing it says left out. A line's end stays one, as in the
/// terminal it was written for; HTML, comments included, is the text that
/// was typed; and characters that would hide or reorder what it says are
/// written out ([`crate::hidden_text::revealed_prose`]). One too large to
/// parse is a single paragraph of what it says.
pub fn parse_message(source: &str) -> Vec<Block> {
    let typed = || {
        let normalized = source.replace("\r\n", "\n");
        vec![Block::Paragraph(vec![Span {
            text: revealed_prose(normalized.trim()),
            ..Span::default()
        }])]
    };
    if source.len() > crate::markdown_preview::MAX_MARKDOWN_SIZE {
        return typed();
    }
    let arena = comrak::Arena::new();
    let root = document(&arena, source);
    let nodes: Vec<_> = root.descendants().collect();
    for node in nodes {
        // Compute RTL context at the enclosing paragraph/heading/cell level
        // before mutating so styled spans like "שלום **C++\u{200E}** עולם"
        // keep valid direction marks.
        let rtl = node_needs_rtl_check(node) && container_rtl(node);
        let mut html = None;
        {
            let value = &mut node.data_mut().value;
            match value {
                NodeValue::SoftBreak => *value = NodeValue::LineBreak,
                NodeValue::Text(text) => {
                    let shown = revealed_prose_with_rtl(text, rtl);
                    if shown != **text {
                        *value = NodeValue::Text(shown.into());
                    }
                }
                NodeValue::Code(code) => {
                    code.literal = revealed_prose_with_rtl(&code.literal, rtl);
                }
                NodeValue::CodeBlock(code) => {
                    let normalized = code.literal.replace("\r\n", "\n");
                    code.literal = revealed_prose(&normalized);
                }
                NodeValue::HtmlInline(html) => {
                    let normalized = html.replace("\r\n", "\n");
                    let typed = revealed_prose_with_rtl(&normalized, rtl);
                    *value = NodeValue::Text(typed.into());
                }
                NodeValue::HtmlBlock(block) => {
                    let typed = block.literal.replace("\r\n", "\n");
                    html = Some(revealed_prose(typed.trim_end_matches('\n')));
                    *value = NodeValue::Paragraph;
                }
                _ => {}
            }
        }
        if let Some(html) = html {
            node.append(arena.alloc(NodeValue::Text(html.into()).into()));
        }
    }
    let mut blocks = blocks(root, 0);
    reveal_block_metadata(&mut blocks);
    // Link definitions alone, empty-label links, or invisible blocks make no
    // visible text: show what was typed instead.
    if !source.trim().is_empty() && !has_visible_text(&blocks) {
        return typed();
    }
    blocks
}

fn has_direction_mark(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}'))
}

fn node_needs_rtl_check<'a>(node: &'a AstNode<'a>) -> bool {
    match &node.data().value {
        NodeValue::Text(text) => has_direction_mark(text),
        NodeValue::Code(code) => has_direction_mark(&code.literal),
        NodeValue::HtmlInline(html) => has_direction_mark(html),
        _ => false,
    }
}

fn container_rtl<'a>(node: &'a AstNode<'a>) -> bool {
    let container = node
        .ancestors()
        .find(|ancestor| {
            matches!(
                ancestor.data().value,
                NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::TableCell
            )
        })
        .unwrap_or(node);
    container
        .descendants()
        .any(|desc| match &desc.data().value {
            NodeValue::Text(t) => has_right_to_left(t),
            NodeValue::Code(c) => has_right_to_left(&c.literal),
            NodeValue::HtmlInline(h) => has_right_to_left(h),
            _ => false,
        })
}

fn reveal_block_metadata(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Code { language, .. } => *language = revealed(language),
            Block::Image { url, .. } => *url = revealed(url),
            Block::Quote(inner) => reveal_block_metadata(inner),
            Block::List { items, .. } => {
                for item in items {
                    reveal_block_metadata(&mut item.blocks);
                }
            }
            _ => {}
        }
    }
}

fn has_visible_text(blocks: &[Block]) -> bool {
    let inlines_visible = |spans: &Inlines| spans.iter().any(|s| !s.text.trim().is_empty());
    blocks.iter().any(|block| match block {
        Block::Heading { text, .. } | Block::Paragraph(text) => inlines_visible(text),
        Block::Code { text, .. } => !text.trim().is_empty(),
        Block::Image { url, alt } => !alt.trim().is_empty() || !url.trim().is_empty(),
        Block::Quote(inner) => has_visible_text(inner),
        Block::List { items, .. } => items.iter().any(|item| has_visible_text(&item.blocks)),
        Block::Table { header, rows, .. } => header
            .iter()
            .chain(rows.iter().flatten())
            .any(inlines_visible),
        Block::Rule => false,
    })
}

/// How much of a message [`message_text`] reads: enough for a preview of a
/// couple of hundred characters in any script, however long the message.
const PREVIEWED: usize = 1024;

/// What the start of a message says without its Markdown's marks, a line to
/// each block: headings, emphasis, bullets, quotes, fences and where links
/// lead are gone, and the words, code and HTML as typed are there. Read as
/// [`parse_message`] does; and whether the message goes on past it.
pub fn message_text(source: &str) -> (String, bool) {
    let source = source.trim_start_matches(['\r', '\n']).trim_end();
    let start = &source[..source.floor_char_boundary(PREVIEWED)];
    let mut text = String::with_capacity(start.len());
    push_text(&mut text, &parse_message(start));
    (text, start.len() < source.len())
}

fn push_text(out: &mut String, blocks: &[Block]) {
    fn push_line(out: &mut String, inlines: &Inlines) {
        for span in inlines {
            out.push_str(&span.text);
        }
        out.push('\n');
    }
    for block in blocks {
        match block {
            Block::Heading { text, .. } | Block::Paragraph(text) => push_line(out, text),
            Block::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Block::Image { url, alt } => {
                out.push_str(if alt.trim().is_empty() { url } else { alt });
                out.push('\n');
            }
            Block::Quote(blocks) => push_text(out, blocks),
            Block::List { items, .. } => {
                for item in items {
                    push_text(out, &item.blocks);
                }
            }
            Block::Table { header, rows, .. } => {
                for cell in header.iter().chain(rows.iter().flatten()) {
                    push_line(out, cell);
                }
            }
            Block::Rule => {}
        }
    }
}

fn document<'a>(arena: &'a comrak::Arena<'a>, source: &str) -> &'a AstNode<'a> {
    let mut options = comrak::Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    comrak::parse_document(arena, source, &options)
}

fn blocks<'a>(parent: &'a AstNode<'a>, depth: usize) -> Vec<Block> {
    if depth >= MAX_DEPTH {
        // Too deep: what's left, as one paragraph of plain text.
        let text = flat_text(parent);
        return if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![Block::Paragraph(vec![Span {
                text,
                ..Span::default()
            }])]
        };
    }
    parent
        .children()
        .filter_map(|node| block(node, depth + 1))
        .collect()
}

/// The text under `node`, without walking it by recursion.
fn flat_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut text = String::new();
    for descendant in node.descendants() {
        match &descendant.data().value {
            NodeValue::Text(t) => text.push_str(t),
            NodeValue::Code(code) => text.push_str(&code.literal),
            NodeValue::CodeBlock(code) => text.push_str(&code.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => text.push(' '),
            NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::Item(_)
                if !text.is_empty() && !text.ends_with(' ') =>
            {
                text.push(' ');
            }
            _ => {}
        }
    }
    text
}

fn block<'a>(node: &'a AstNode<'a>, depth: usize) -> Option<Block> {
    let value = node.data().value.clone();
    Some(match value {
        NodeValue::Heading(heading) => Block::Heading {
            level: heading.level,
            text: inlines(node),
        },
        NodeValue::Paragraph => {
            // An image alone in its paragraph is drawn as an image.
            let children: Vec<_> = node.children().collect();
            if let [only] = children.as_slice() {
                if let NodeValue::Image(link) = &only.data().value {
                    return Some(Block::Image {
                        url: link.url.clone(),
                        alt: plain_text(only),
                    });
                }
            }
            Block::Paragraph(inlines(node))
        }
        NodeValue::CodeBlock(code) => Block::Code {
            language: code
                .info
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_lowercase(),
            text: code.literal.trim_end_matches('\n').to_string(),
        },
        NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) | NodeValue::Alert(_) => {
            Block::Quote(blocks(node, depth))
        }
        NodeValue::List(list) => Block::List {
            ordered: list.list_type == ListType::Ordered,
            start: list.start.max(1),
            items: node
                .children()
                .map(|item| {
                    let task = match &item.data().value {
                        NodeValue::TaskItem(task) => Some(task.symbol.is_some()),
                        _ => None,
                    };
                    ListItem {
                        task,
                        blocks: blocks(item, depth + 1),
                    }
                })
                .collect(),
        },
        NodeValue::Table(table) => {
            let aligns = table
                .alignments
                .iter()
                .map(|a| match a {
                    TableAlignment::Left => Align::Left,
                    TableAlignment::Center => Align::Center,
                    TableAlignment::Right => Align::Right,
                    TableAlignment::None => Align::None,
                })
                .collect();
            let mut header = Vec::new();
            let mut rows = Vec::new();
            for row in node.children() {
                let cells: Vec<Inlines> = row.children().map(inlines).collect();
                match row.data().value {
                    NodeValue::TableRow(true) => header = cells,
                    _ => rows.push(cells),
                }
            }
            Block::Table {
                aligns,
                header,
                rows,
            }
        }
        NodeValue::ThematicBreak => Block::Rule,
        // Raw HTML is left out (cmark-gfm's safe mode in the Swift app).
        _ => return None,
    })
}

/// The text of `node`'s inline children as styled spans.
fn inlines<'a>(node: &'a AstNode<'a>) -> Inlines {
    let mut spans = Vec::new();
    collect(node, &Span::default(), &mut spans, 0);
    // Neighbours that look the same join up.
    let mut merged: Inlines = Vec::new();
    for span in spans {
        match merged.last_mut() {
            Some(last)
                if (last.bold, last.italic, last.strike, last.code, &last.link)
                    == (span.bold, span.italic, span.strike, span.code, &span.link) =>
            {
                last.text.push_str(&span.text)
            }
            _ if !span.text.is_empty() => merged.push(span),
            _ => {}
        }
    }
    merged
}

fn collect<'a>(node: &'a AstNode<'a>, style: &Span, out: &mut Inlines, depth: usize) {
    if depth >= MAX_DEPTH {
        out.push(Span {
            text: flat_text(node),
            ..style.clone()
        });
        return;
    }
    for child in node.children() {
        let value = child.data().value.clone();
        let text = |text: &str| Span {
            text: text.to_string(),
            ..style.clone()
        };
        match value {
            NodeValue::Text(t) => out.push(text(&t)),
            NodeValue::SoftBreak => out.push(text(" ")),
            NodeValue::LineBreak => out.push(text("\n")),
            NodeValue::Code(code) => out.push(Span {
                text: code.literal.clone(),
                code: true,
                ..style.clone()
            }),
            NodeValue::Emph => collect(
                child,
                &Span {
                    italic: true,
                    ..style.clone()
                },
                out,
                depth + 1,
            ),
            NodeValue::Strong => collect(
                child,
                &Span {
                    bold: true,
                    ..style.clone()
                },
                out,
                depth + 1,
            ),
            NodeValue::Strikethrough => collect(
                child,
                &Span {
                    strike: true,
                    ..style.clone()
                },
                out,
                depth + 1,
            ),
            NodeValue::Link(link) => collect(
                child,
                &Span {
                    link: Some(link.url.clone()),
                    ..style.clone()
                },
                out,
                depth + 1,
            ),
            // Inside text an image is its alt text.
            NodeValue::Image(_) => collect(child, style, out, depth + 1),
            NodeValue::HtmlInline(_) | NodeValue::Raw(_) => {}
            _ => collect(child, style, out, depth + 1),
        }
    }
}

fn plain_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut spans = Vec::new();
    collect(node, &Span::default(), &mut spans, 0);
    spans.into_iter().map(|s| s.text).collect()
}

/// Where a link in the preview goes.
#[derive(Debug, PartialEq)]
pub enum LinkTarget {
    /// A web or mail link, for the browser.
    Web(String),
    /// A `#section` of the page (`heading_slugs` names them).
    Anchor(String),
    /// A file, relative to the Markdown file's folder or absolute.
    File(std::path::PathBuf),
    /// Anything else, which stays put (as the Swift preview's other schemes).
    Other,
}

/// What clicking `href` in a preview of a file in `folder` does: web and
/// mail links open in the browser, `#anchors` scroll the page, and paths
/// (decoded, without their own `#fragment`) open in the editor.
pub fn resolve_link(href: &str, folder: &std::path::Path) -> LinkTarget {
    if let Some(fragment) = href.strip_prefix('#') {
        let decoded = url::form_urlencoded::parse(format!("x={fragment}").as_bytes())
            .next()
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        return LinkTarget::Anchor(decoded.to_lowercase());
    }
    let lower = href.to_ascii_lowercase();
    if ["http://", "https://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return LinkTarget::Web(href.to_string());
    }
    // The address alone: a query can attach a file (attach=) or fill in the
    // message, which the file's author shouldn't choose.
    if lower.starts_with("mailto:") {
        let address = href.split(['?', '#']).next().unwrap_or(href);
        return LinkTarget::Web(address.to_string());
    }
    let Ok(base) = url::Url::from_directory_path(folder) else {
        return LinkTarget::Other;
    };
    match base.join(href) {
        Ok(url) if url.scheme() == "file" => url
            .to_file_path()
            .map(LinkTarget::File)
            .unwrap_or(LinkTarget::Other),
        _ => LinkTarget::Other,
    }
}

/// Each top-level heading's index in `blocks` and its anchor, as GitHub
/// names them: lowercased, punctuation dropped, spaces as hyphens, and a
/// repeated name numbered (`-1`, `-2`).
pub fn heading_slugs(blocks: &[Block]) -> Vec<(usize, String)> {
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            Block::Heading { text, .. } => Some((index, text)),
            _ => None,
        })
        .map(|(index, text)| {
            let words: String = text.iter().map(|span| span.text.as_str()).collect();
            let base: String = words
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let count = seen.entry(base.clone()).or_insert(0);
            let slug = match *count {
                0 => base.clone(),
                n => format!("{base}-{n}"),
            };
            *count += 1;
            (index, slug)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depth(blocks: &[Block]) -> usize {
        blocks
            .iter()
            .map(|b| match b {
                Block::Quote(inner) => 1 + depth(inner),
                Block::List { items, .. } => {
                    1 + items.iter().map(|i| depth(&i.blocks)).max().unwrap_or(0)
                }
                _ => 1,
            })
            .max()
            .unwrap_or(0)
    }

    /// Every text in `blocks`, a line to each.
    fn texts(blocks: &[Block]) -> Vec<String> {
        let joined = |spans: &Inlines| spans.iter().map(|s| s.text.as_str()).collect::<String>();
        blocks
            .iter()
            .flat_map(|block| match block {
                Block::Heading { text, .. } | Block::Paragraph(text) => vec![joined(text)],
                Block::Code { text, .. } => vec![text.clone()],
                Block::Quote(inner) => texts(inner),
                Block::List { items, .. } => items.iter().flat_map(|i| texts(&i.blocks)).collect(),
                Block::Table { header, rows, .. } => header
                    .iter()
                    .chain(rows.iter().flatten())
                    .map(joined)
                    .collect(),
                Block::Image { alt, .. } => vec![alt.clone()],
                Block::Rule => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn a_message_shows_html_as_typed_and_the_preview_leaves_it_out() {
        let line = "Use the <Button> component with Vec<String> here. <!-- secret note --> Done.";
        assert_eq!(texts(&parse_message(line)), [line]);
        assert_eq!(
            texts(&parse(line)),
            ["Use the  component with Vec here.  Done."]
        );

        // Blocks, their lines kept, and nothing in them read as Markdown.
        for html in [
            "<!-- one\n\ntwo -->",
            "<script>\nalert(\"**x**\")\n</script>",
            "<div onclick=\"x\">\n  <b>hi</b>\n</div>",
        ] {
            assert_eq!(texts(&parse_message(html)), [html]);
            assert_eq!(parse(html), []);
        }
        assert_eq!(
            texts(&parse_message("One <b>line</b>\nand **another**")),
            ["One <b>line</b>\nand another"]
        );
    }

    #[test]
    fn a_message_shows_html_wherever_it_is() {
        let source = "# A <h> heading\n\n- item <i>\n- <!-- in a list -->\n\n\
                      > quote <q>\n>\n> <div>\n> in it\n> </div>\n\n\
                      | a <th> | b |\n|--|--|\n| Vec<u8> | c |\n\n\
                      [a <link>](https://a.example)\n\n![a <picture>](p.png)\n\n\
                      **bold <em>**";
        assert_eq!(
            texts(&parse_message(source)),
            [
                "A <h> heading",
                "item <i>",
                "<!-- in a list -->",
                "quote <q>",
                "<div>\nin it\n</div>",
                "a <th>",
                "b",
                "Vec<u8>",
                "c",
                "a <link>",
                "a <picture>",
                "bold <em>"
            ]
        );
        assert!(!format!("{:?}", parse(source)).contains('<'));
    }

    #[test]
    fn a_message_writes_out_what_hides_text() {
        assert_eq!(
            texts(&parse_message(
                "a\u{200B}b `c\u{202E}d` &#x202E;e\n\n```\nf\u{2066}\n```\n\n<g\u{200B}>"
            )),
            [
                "a\\u{200B}b c\\u{202E}d \\u{202E}e",
                "f\\u{2066}",
                "<g\\u{200B}>"
            ]
        );
        // Nothing but a link's definition, which makes no text.
        let hidden = "[//]: # (a note)";
        assert_eq!(texts(&parse_message(hidden)), [hidden]);
        assert_eq!(parse_message(" \n"), []);
    }

    #[test]
    fn parse_message_handles_rtl_spans_crlf_empty_links_and_metadata() {
        // Styled span inside an RTL paragraph keeps its valid direction mark.
        let rtl = "שלום **C++\u{200E}** עולם";
        assert_eq!(texts(&parse_message(rtl)), ["שלום C++\u{200E} עולם"]);
        // An English paragraph still escapes stray direction marks.
        assert_eq!(
            texts(&parse_message("Hello **C++\u{200E}** world")),
            ["Hello C++\\u{200E} world"]
        );

        // Empty-label link produces no visible text, so falls back to typed().
        assert_eq!(
            texts(&parse_message("[](https://a.example)")),
            ["[](https://a.example)"]
        );
        // CRLF in fallback typed() is normalized rather than escaped as \u{D}.
        assert_eq!(
            texts(&parse_message("[//]: # (one)\r\n[//]: # (two)")),
            ["[//]: # (one)\n[//]: # (two)"]
        );

        // Image URL and Code language escape hidden characters.
        let parsed = parse_message("![](https://a.example/\u{202E}x.png)");
        assert_eq!(
            parsed,
            vec![Block::Image {
                url: "https://a.example/\\u{202E}x.png".into(),
                alt: String::new(),
            }]
        );
        // message_text / push_text falls back to the escaped URL when alt is empty.
        assert_eq!(
            message_text("![](https://a.example/\u{202E}x.png)")
                .0
                .trim_end(),
            "https://a.example/\\u{202E}x.png"
        );
        let code = parse_message("```rust\u{202E}x\nlet a = 1;\n```");
        assert_eq!(
            code,
            vec![Block::Code {
                language: "rust\\u{202E}x".into(),
                text: "let a = 1;".into(),
            }]
        );
    }

    #[test]
    fn a_messages_text_has_its_words_without_the_marks() {
        let text = |source: &str| message_text(source).0.trim_end().to_string();
        assert_eq!(
            text("## How the cache works\n\nEach forecast is kept for **ten** *minutes* by `id`."),
            "How the cache works\nEach forecast is kept for ten minutes by id."
        );
        assert_eq!(
            text("- one\n- [ ] two\n  1. three\n\n> four"),
            "one\ntwo\nthree\nfour"
        );
        assert_eq!(
            text("```rust\nlet v: Vec<u8>;\n```\n---\nend"),
            "let v: Vec<u8>;\nend"
        );
        assert_eq!(
            text("See [the docs](https://a.example/x) ![a chart](c.png)"),
            "See the docs a chart"
        );
        assert_eq!(text("| a | b |\n|--|--|\n| 1 | 2 |"), "a\nb\n1\n2");
        // Nothing here is Markdown.
        for plain in [
            "Renamed last_turn_message to my_name_2 in src/*.rs",
            "Vec<String> <!-- note --> 2 * 3 * 4 ~/x #12",
        ] {
            assert_eq!(text(plain), plain);
        }
    }

    #[test]
    fn only_the_start_of_a_long_message_is_read() {
        let long = "é **word** ".repeat(100_000);
        let (text, more) = message_text(&long);
        assert!(more && text.len() <= PREVIEWED && text.starts_with("é word é word"));
        assert_eq!(message_text("short\n\n"), ("short\n".into(), false));
    }

    #[test]
    fn deep_nesting_is_cut_short_not_followed() {
        // Quotes in quotes, lists in lists, emphasis in emphasis: on a
        // test thread's small stack.
        let quotes = format!("{}deep", "> ".repeat(20_000));
        let parsed = parse(&quotes);
        assert!(depth(&parsed) <= MAX_DEPTH + 1);
        assert!(format!("{parsed:?}").contains("deep"));
        let lists: String = (0..5_000)
            .map(|i| format!("{}- x\n", "  ".repeat(i)))
            .collect();
        assert!(depth(&parse(&lists)) <= 2 * MAX_DEPTH + 2);
        let emphasis = format!("{}x{}", "*_".repeat(5_000), "_*".repeat(5_000));
        let _ = parse(&emphasis);
        let links = format!("{}x{}", "[".repeat(10_000), "](u)".repeat(10_000));
        let _ = parse(&links);
        // Past the size limit: a note.
        let big = "x".repeat(crate::markdown_preview::MAX_MARKDOWN_SIZE + 1);
        assert_eq!(parse(&big).len(), 1);
    }

    fn span(text: &str) -> Span {
        Span {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_headings_paragraphs_and_inline_styles() {
        let blocks = parse("# Title\n\nSome **bold** and `code`, a [link](https://x.dev).\n");
        assert_eq!(
            blocks[0],
            Block::Heading {
                level: 1,
                text: vec![span("Title")]
            }
        );
        let Block::Paragraph(text) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(text[0], span("Some "));
        assert!(text[1].bold && text[1].text == "bold");
        assert!(text[3].code && text[3].text == "code");
        assert_eq!(text[5].link.as_deref(), Some("https://x.dev"));
    }

    #[test]
    fn reads_tables_lists_code_and_rules() {
        let source = "| A | B |\n|---|--:|\n| 1 | 2 |\n\n- [x] done\n- todo\n\n3. three\n\n```sh\n$ npm test\nok\n```\n\n---\n";
        let blocks = parse(source);
        let Block::Table {
            aligns,
            header,
            rows,
        } = &blocks[0]
        else {
            panic!("{blocks:?}")
        };
        assert_eq!(aligns, &vec![Align::None, Align::Right]);
        assert_eq!(header[1], vec![span("B")]);
        assert_eq!(rows[0][0], vec![span("1")]);
        let Block::List { ordered, items, .. } = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert!(!ordered);
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[1].task, None);
        assert!(matches!(
            blocks[2],
            Block::List {
                ordered: true,
                start: 3,
                ..
            }
        ));
        assert_eq!(
            blocks[3],
            Block::Code {
                language: "sh".into(),
                text: "$ npm test\nok".into()
            }
        );
        assert_eq!(blocks[4], Block::Rule);
    }

    #[test]
    fn leaves_raw_html_out_and_takes_lone_images() {
        let blocks = parse("<div>raw</div>\n\n![logo](img/logo.png)\n\ntext <b>bold</b>\n");
        assert_eq!(
            blocks[0],
            Block::Image {
                url: "img/logo.png".into(),
                alt: "logo".into()
            }
        );
        assert_eq!(blocks[1], Block::Paragraph(vec![span("text bold")]));
    }

    #[test]
    fn shell_blocks_run_their_prompted_lines() {
        assert!(is_shell("sh") && is_shell("zsh") && !is_shell("rust"));
        assert_eq!(
            shell_command("npm install\nnpm run dev\n"),
            "npm install\nnpm run dev"
        );
        assert_eq!(shell_command("$ npm test\nok\n  $ ls\n"), "npm test\nls");
    }

    #[test]
    fn links_resolve_as_the_preview_follows_them() {
        let folder = std::path::Path::new("/repo/docs");
        assert_eq!(
            resolve_link("https://example.com", folder),
            LinkTarget::Web("https://example.com".into())
        );
        assert_eq!(
            resolve_link("#Get%20Started", folder),
            LinkTarget::Anchor("get started".into())
        );
        assert_eq!(
            resolve_link("guide%20one.md#setup", folder),
            LinkTarget::File("/repo/docs/guide one.md".into())
        );
        assert_eq!(
            resolve_link("../README.md", folder),
            LinkTarget::File("/repo/README.md".into())
        );
        assert_eq!(
            resolve_link("javascript:alert(1)", folder),
            LinkTarget::Other
        );
        assert_eq!(
            resolve_link("mailto:x@example.com?attach=/etc/passwd&body=hi", folder),
            LinkTarget::Web("mailto:x@example.com".into())
        );
    }

    #[test]
    fn headings_get_github_anchors() {
        let blocks = vec![
            Block::Heading {
                level: 1,
                text: vec![span("Get Started!")],
            },
            Block::Paragraph(vec![span("x")]),
            Block::Heading {
                level: 2,
                text: vec![span("Get Started")],
            },
        ];
        assert_eq!(
            heading_slugs(&blocks),
            vec![
                (0, "get-started".to_string()),
                (2, "get-started-1".to_string())
            ]
        );
    }
}
