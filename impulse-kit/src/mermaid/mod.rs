//! Pure-Rust Mermaid diagram parser, layout engine and SVG renderer for
//! Impulse's Markdown preview.
//!
//! Supports the most common Mermaid diagram types offline with zero external
//! runtimes:
//! - `flowchart` / `graph` (`TD`/`TB`/`BT`/`LR`/`RL`, subgraphs, node shapes,
//!   edge styles and labels, `classDef`/`style`)
//! - `sequenceDiagram` (participants, actors, arrows, activations, notes,
//!   `loop`/`alt`/`opt`/`par`/`rect`, `autonumber`)
//! - `stateDiagram` / `stateDiagram-v2` (start/end pseudostates, transitions,
//!   descriptions, composite states, notes)
//! - `classDiagram` (classes, compartments, visibility, stereotypes, generics,
//!   relationships and cardinalities)
//! - `erDiagram` (entities, typed attributes with keys, crow's-foot relations)
//! - `pie` (titled pie charts with legend and `showData`)
//! - `gantt` (sections, dates, durations, `after`, status tags, milestones)
//!
//! Colors are derived from [`MarkdownThemeColors`] so diagrams match the active
//! dark or light theme. Input size, element counts and output dimensions are
//! bounded so malformed or huge diagrams fail fast and let the preview fall
//! back to the fenced source block.

mod class_diagram;
mod er;
mod flowchart;
mod gantt;
mod layout;
mod pie;
mod sequence;
mod state;
pub(crate) mod svg;
#[cfg(test)]
mod tests;

use std::fmt;

use crate::chrome::Rgba;
use crate::css_color::sanitize_css_color;
use crate::markdown_theme::MarkdownThemeColors;
use crate::theme::ResolvedTheme;

/// Maximum Mermaid source length in bytes before rendering is refused.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum number of lines in a single Mermaid block.
pub const MAX_LINES: usize = 1_000;
/// Maximum nodes in a graph-based diagram (flowchart, state, class, ER).
pub const MAX_NODES: usize = 200;
/// Maximum edges in a graph-based diagram.
pub const MAX_EDGES: usize = 400;
/// Maximum subgraphs or composite groups.
pub const MAX_SUBGRAPHS: usize = 50;
/// Maximum participants in a sequence diagram.
pub const MAX_PARTICIPANTS: usize = 40;
/// Maximum messages/statements in a sequence diagram.
pub const MAX_MESSAGES: usize = 200;
/// Maximum slices in a pie chart.
pub const MAX_SLICES: usize = 40;
/// Maximum tasks in a Gantt chart.
pub const MAX_TASKS: usize = 100;
/// Maximum rendered SVG side length (CSS pixels).
pub const MAX_SVG_DIM: f32 = 4096.0;
/// Maximum SVG area (`width * height`) in CSS pixels so 2x HiDPI rasterization
/// stays well within [`crate::svg_preview::MAX_SVG_PIXELS`].
pub const MAX_SVG_AREA: f32 = 7_500_000.0;

/// Supported Mermaid diagram kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagramKind {
    Flowchart,
    Sequence,
    State,
    Class,
    Er,
    Pie,
    Gantt,
}

impl DiagramKind {
    pub fn label(self) -> &'static str {
        match self {
            DiagramKind::Flowchart => "Flowchart",
            DiagramKind::Sequence => "Sequence diagram",
            DiagramKind::State => "State diagram",
            DiagramKind::Class => "Class diagram",
            DiagramKind::Er => "ER diagram",
            DiagramKind::Pie => "Pie chart",
            DiagramKind::Gantt => "Gantt chart",
        }
    }
}

/// Theme colors for rendering a Mermaid diagram to SVG.
///
/// Implements `Eq` and `Hash` so rendered diagrams can be cached by
/// `(source, theme)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MermaidTheme {
    pub bg: String,
    pub surface: String,
    pub surface_alt: String,
    pub fg: String,
    pub fg_muted: String,
    pub heading: String,
    pub border: String,
    pub edge: String,
    pub accent: String,
    pub palette: [String; 6],
    pub is_light: bool,
}

impl Default for MermaidTheme {
    fn default() -> Self {
        Self::from_markdown_colors(&MarkdownThemeColors::fallback())
    }
}

impl MermaidTheme {
    /// Derives cohesive diagram colors from Impulse's [`MarkdownThemeColors`].
    pub fn from_markdown_colors(colors: &MarkdownThemeColors) -> Self {
        let fallback = MarkdownThemeColors::fallback();
        let hex = |s: &str, fb: &str| sanitize_css_color(s, fb);

        let bg_hex = hex(&colors.bg, &fallback.bg);
        let fg_hex = hex(&colors.fg, &fallback.fg);
        let heading_hex = hex(&colors.heading, &fallback.heading);
        let link_hex = hex(&colors.link, &fallback.link);
        let code_bg_hex = hex(&colors.code_bg, &fallback.code_bg);
        let border_hex = hex(&colors.border, &fallback.border);
        let muted_hex = hex(&colors.blockquote_fg, &fallback.blockquote_fg);

        let bg = Rgba::from_hex(&bg_hex);
        let fg = Rgba::from_hex(&fg_hex);
        let code_bg = Rgba::from_hex(&code_bg_hex);
        let border = Rgba::from_hex(&border_hex);
        let is_light = bg.relative_luminance() > 0.45;

        // Distinct node surface slightly lifted from the diagram canvas.
        let surface = if is_light {
            bg.mix(code_bg, 0.55).mix(fg, 0.02)
        } else {
            bg.mix(fg, 0.07)
        };
        let surface_alt = if is_light {
            bg.mix(code_bg, 0.85)
        } else {
            code_bg.mix(bg, 0.35)
        };

        // Ensure borders stay crisp against both canvas and node surface.
        let border = if border.contrast_ratio(bg) < 1.6 || border.contrast_ratio(surface) < 1.35 {
            bg.mix(fg, if is_light { 0.30 } else { 0.28 })
        } else {
            border
        };

        // Connector lines clearly visible without overpowering labels.
        let edge = bg.mix(fg, if is_light { 0.58 } else { 0.62 });

        let palette = [
            link_hex.clone(),
            hex(&colors.hljs_string, &fallback.hljs_string),
            hex(&colors.hljs_keyword, &fallback.hljs_keyword),
            hex(&colors.hljs_number, &fallback.hljs_number),
            heading_hex.clone(),
            hex(&colors.hljs_type, &fallback.hljs_type),
        ];

        Self {
            bg: bg_hex,
            surface: rgba_to_hex(surface),
            surface_alt: rgba_to_hex(surface_alt),
            fg: fg_hex,
            fg_muted: muted_hex,
            heading: heading_hex,
            border: rgba_to_hex(border),
            edge: rgba_to_hex(edge),
            accent: link_hex,
            palette,
            is_light,
        }
    }

    /// Derives diagram colors directly from a [`ResolvedTheme`].
    pub fn from_theme(theme: &ResolvedTheme) -> Self {
        Self::from_markdown_colors(&crate::markdown_theme::theme_to_markdown_colors(theme))
    }

    /// High-contrast text color (`#14141a` or `#ffffff`) for labels drawn on
    /// top of a colored fill (pie slices, Gantt bars, badges).
    pub(crate) fn readable_on(&self, fill_color: &str) -> &'static str {
        let rgba = parse_css_rgba(fill_color).unwrap_or_else(|| Rgba::from_hex(&self.surface));
        let text = rgba.readable_text();
        if text.relative_luminance() > 0.5 {
            "#ffffff"
        } else {
            "#14141a"
        }
    }
}

/// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, or `rgba(...)` into
/// [`Rgba`], returning `None` for unrecognized formats.
pub(crate) fn parse_css_rgba(color: &str) -> Option<Rgba> {
    let s = color.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let mut expanded = String::with_capacity(7);
            expanded.push('#');
            for c in hex.chars() {
                expanded.push(c);
                expanded.push(c);
            }
            return Some(Rgba::from_hex(&expanded));
        }
        if (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(Rgba::from_hex(s));
        }
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|rest| rest.strip_suffix(')'))?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let channel = |part: &str| -> Option<f32> {
        if let Some(pct) = part.strip_suffix('%') {
            let v: f32 = pct.trim().parse().ok()?;
            Some((v / 100.0).clamp(0.0, 1.0))
        } else {
            let v: f32 = part.parse().ok()?;
            Some((v / 255.0).clamp(0.0, 1.0))
        }
    };
    Some(Rgba::new(
        channel(parts[0])?,
        channel(parts[1])?,
        channel(parts[2])?,
        1.0,
    ))
}

pub(crate) fn rgba_to_hex(c: Rgba) -> String {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", ch(c.r), ch(c.g), ch(c.b))
}

/// A rendered Mermaid SVG along with its logical dimensions in CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedDiagram {
    pub kind: DiagramKind,
    pub svg: String,
    pub width: f32,
    pub height: f32,
}

/// Reasons a Mermaid block could not be rendered (triggering graceful fallback
/// to the fenced code block).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MermaidError {
    Empty,
    TooLarge,
    TooComplex(&'static str),
    UnsupportedDiagram(String),
    ParseError(String),
}

impl fmt::Display for MermaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MermaidError::Empty => write!(f, "empty diagram"),
            MermaidError::TooLarge => write!(f, "diagram exceeds size limit"),
            MermaidError::TooComplex(reason) => write!(f, "diagram too complex: {reason}"),
            MermaidError::UnsupportedDiagram(kind) => {
                if kind.is_empty() {
                    write!(f, "unsupported diagram type")
                } else {
                    write!(f, "unsupported diagram type \"{kind}\"")
                }
            }
            MermaidError::ParseError(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for MermaidError {}

/// Whether a fenced code block's language identifies Mermaid.
pub fn is_mermaid_language(language: &str) -> bool {
    language.eq_ignore_ascii_case("mermaid")
}

/// Parses, lays out and renders a Mermaid diagram source to a self-contained,
/// theme-aware SVG.
pub fn render(source: &str, theme: &MermaidTheme) -> Result<RenderedDiagram, MermaidError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(MermaidError::TooLarge);
    }
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let raw_lines: Vec<&str> = normalized.lines().collect();
    if raw_lines.len() > MAX_LINES {
        return Err(MermaidError::TooLarge);
    }

    let body_lines = strip_frontmatter_and_directives(&raw_lines);
    let Some((first_idx, first_line)) = body_lines
        .iter()
        .enumerate()
        .find(|(_, line)| !is_ignored_line(line))
    else {
        return Err(MermaidError::Empty);
    };

    let header = first_line.trim();
    let rest = &body_lines[first_idx + 1..];

    let rendered = if is_keyword_line(header, "flowchart") || is_keyword_line(header, "graph") {
        flowchart::render(header, rest, theme)?
    } else if is_keyword_line(header, "sequenceDiagram") {
        sequence::render(header, rest, theme)?
    } else if is_keyword_line(header, "stateDiagram-v2") || is_keyword_line(header, "stateDiagram")
    {
        state::render(header, rest, theme)?
    } else if is_keyword_line(header, "classDiagram") || is_keyword_line(header, "classDiagram-v2")
    {
        class_diagram::render(header, rest, theme)?
    } else if is_keyword_line(header, "erDiagram") {
        er::render(header, rest, theme)?
    } else if is_keyword_line(header, "pie") {
        pie::render(header, rest, theme)?
    } else if is_keyword_line(header, "gantt") {
        gantt::render(header, rest, theme)?
    } else {
        let token = header.split_whitespace().next().unwrap_or("");
        return Err(MermaidError::UnsupportedDiagram(token.to_string()));
    };

    if !rendered.width.is_finite()
        || !rendered.height.is_finite()
        || rendered.width <= 0.0
        || rendered.height <= 0.0
        || rendered.width > MAX_SVG_DIM
        || rendered.height > MAX_SVG_DIM
        || rendered.width * rendered.height > MAX_SVG_AREA
    {
        return Err(MermaidError::TooComplex("rendered diagram too large"));
    }

    Ok(rendered)
}

/// Checks if `line` starts with `keyword` followed by end-of-line or
/// whitespace/punctuation (case-sensitive for Mermaid camelCase keywords,
/// case-insensitive for single-word lowercase keywords like `flowchart`/`pie`).
fn is_keyword_line(line: &str, keyword: &str) -> bool {
    let Some(head) = line.get(..keyword.len()) else {
        return false;
    };
    let rest = &line[keyword.len()..];
    let matched = if keyword.chars().all(|c| c.is_ascii_lowercase()) {
        head.eq_ignore_ascii_case(keyword)
    } else {
        head == keyword
    };
    matched
        && (rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || c == ':' || c == ';'))
}

/// Strips an ASCII keyword prefix (case-insensitive) when followed by
/// end-of-string or whitespace, safely handling arbitrary UTF-8.
pub(crate) fn strip_keyword_ci<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let head = s.get(..kw.len())?;
    let tail = &s[kw.len()..];
    if head.eq_ignore_ascii_case(kw) && (tail.is_empty() || tail.starts_with(char::is_whitespace)) {
        Some(tail)
    } else {
        None
    }
}

/// Strips an ASCII keyword prefix (case-insensitive) when followed by
/// end-of-string, whitespace, or `:`, safely handling arbitrary UTF-8.
pub(crate) fn strip_keyword_ci_colon<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let head = s.get(..kw.len())?;
    let tail = &s[kw.len()..];
    if head.eq_ignore_ascii_case(kw)
        && (tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace() || c == ':'))
    {
        Some(tail)
    } else {
        None
    }
}

/// Strips optional leading YAML frontmatter (`--- ... ---`), `%%{...}%%`
/// directive lines, and returns the remaining lines.
fn strip_frontmatter_and_directives<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut start = 0;
    while start < lines.len() && lines[start].trim().is_empty() {
        start += 1;
    }
    if lines.get(start).is_some_and(|l| l.trim() == "---") {
        if let Some(end_rel) = lines[start + 1..].iter().position(|l| l.trim() == "---") {
            start = start + 1 + end_rel + 1;
        }
    }

    let mut out = Vec::with_capacity(lines.len().saturating_sub(start));
    let mut in_directive = false;
    for &line in &lines[start..] {
        let trimmed = line.trim();
        if in_directive {
            if trimmed.contains("}%%") {
                in_directive = false;
            }
            continue;
        }
        if trimmed.starts_with("%%{") {
            if !trimmed.contains("}%%") {
                in_directive = true;
            }
            continue;
        }
        out.push(line);
    }
    out
}

pub(crate) fn is_ignored_line(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with("%%") || t.starts_with("accTitle") || t.starts_with("accDescr")
}

/// Strips a trailing `%% ...` comment from a line when not inside quotes.
pub(crate) fn strip_inline_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && i + 1 < bytes.len() && bytes[i] == b'%' && bytes[i + 1] == b'%' {
            return &line[..i];
        }
        i += 1;
    }
    line
}
