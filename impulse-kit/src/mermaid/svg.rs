//! Shared SVG primitives, XML escaping and text-size measurement for Mermaid
//! diagram renderers.
//!
//! Emits pure SVG 1.1 elements (`<rect>`, `<circle>`, `<ellipse>`, `<polygon>`,
//! `<path>`, `<line>`, `<text>`, `<tspan>`) with explicit presentation
//! attributes and no `<foreignObject>`, scripts or external references so
//! `resvg`/`usvg` rasterizes diagrams deterministically across macOS and Linux.

use std::fmt::Write as _;

use unicode_width::UnicodeWidthChar;

/// Default sans-serif stack recognized by GPUI's `SvgRenderer` font resolver.
pub(crate) const FONT_SANS: &str = "sans-serif";
/// Default monospace stack for code/type identifiers in class & ER diagrams.
pub(crate) const FONT_MONO: &str = "monospace";

/// Escapes text for XML element bodies and double-quoted attribute values.
pub(crate) fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Drop ASCII control chars except tab/newline which are invalid in XML 1.0.
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Cleans a Mermaid node/edge/participant label:
/// - strips matching surrounding double quotes (`"..."`)
/// - converts `<br>`, `<br/>`, `<br />`, and literal `\n` to newlines
/// - decodes common HTML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `#quot;`)
/// - strips simple inline HTML formatting tags (`<b>`, `<i>`, `<em>`, etc.)
pub(crate) fn clean_label(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s = s[1..s.len() - 1].to_string();
    }
    // Convert HTML line breaks and escaped \n into real newlines.
    for br in ["<br/>", "<br />", "<br>", "<BR/>", "<BR />", "<BR>", "\\n"] {
        s = s.replace(br, "\n");
    }
    // Strip basic inline formatting tags without touching mathematical `<` / `>`.
    for tag in [
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<em>",
        "</em>",
        "<strong>",
        "</strong>",
        "<code>",
        "</code>",
        "<small>",
        "</small>",
        "<u>",
        "</u>",
        "<s>",
        "</s>",
    ] {
        s = s.replace(tag, "");
    }
    s = s
        .replace("#quot;", "\"")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    s.trim().to_string()
}

/// Approximates rendered text width in CSS pixels for a sans-serif font at
/// `font_size`. Slightly generous so labels never clip inside boxes.
pub(crate) fn approx_text_width(text: &str, font_size: f32) -> f32 {
    let mut units = 0.0f32;
    for ch in text.chars() {
        units += match ch {
            ' ' => 0.32,
            'i' | 'l' | 'I' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | '`' => 0.34,
            'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '{' | '}' | '/' | '\\' | '-' => 0.44,
            'm' | 'w' | 'M' | 'W' | '@' | '%' | '&' => 0.88,
            c if c.is_ascii_uppercase() => 0.72,
            c if c.is_ascii() => 0.58,
            c => match c.width().unwrap_or(1) {
                0 => 0.0,
                2 => 1.05,
                _ => 0.65,
            },
        };
    }
    units * font_size
}

/// Splits `text` on explicit newlines and wraps overly long lines cleanly at
/// word boundaries (falling back to character splits for very long tokens).
pub(crate) fn wrap_lines(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(8);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            continue;
        }
        if trimmed.chars().count() <= max_chars {
            lines.push(trimmed.to_string());
            continue;
        }
        let mut current = String::new();
        let mut current_len = 0usize;
        for word in trimmed.split_whitespace() {
            let word_len = word.chars().count();
            if current_len > 0 && current_len + 1 + word_len > max_chars {
                lines.push(std::mem::take(&mut current));
                current_len = 0;
            }
            if word_len > max_chars && current_len == 0 {
                // Hard-break an unbreakable long identifier.
                let mut chunk = String::new();
                let mut count = 0usize;
                for ch in word.chars() {
                    chunk.push(ch);
                    count += 1;
                    if count == max_chars {
                        lines.push(std::mem::take(&mut chunk));
                        count = 0;
                    }
                }
                if !chunk.is_empty() {
                    current = chunk;
                    current_len = count;
                }
            } else {
                if current_len > 0 {
                    current.push(' ');
                    current_len += 1;
                }
                current.push_str(word);
                current_len += word_len;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Measures a wrapped multi-line label, returning `(lines, max_width, total_height)`.
pub(crate) fn measure_multiline(
    text: &str,
    font_size: f32,
    line_height: f32,
    max_chars: usize,
) -> (Vec<String>, f32, f32) {
    let lines = wrap_lines(text, max_chars);
    let width = lines
        .iter()
        .map(|l| approx_text_width(l, font_size))
        .fold(0.0f32, f32::max);
    let height = lines.len().max(1) as f32 * line_height;
    (lines, width, height)
}

#[derive(Clone, Copy)]
pub(crate) enum TextAnchor {
    Start,
    Middle,
    End,
}

impl TextAnchor {
    fn as_str(self) -> &'static str {
        match self {
            TextAnchor::Start => "start",
            TextAnchor::Middle => "middle",
            TextAnchor::End => "end",
        }
    }
}

/// Lightweight SVG document builder.
pub(crate) struct SvgBuilder {
    body: String,
}

impl SvgBuilder {
    pub(crate) fn new() -> Self {
        Self {
            body: String::with_capacity(4096),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: f32,
        dash: Option<&str>,
    ) {
        let _ = write!(
            self.body,
            r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}""#,
        );
        if rx > 0.0 {
            let _ = write!(self.body, r#" rx="{rx:.1}" ry="{rx:.1}""#);
        }
        let _ = write!(self.body, r#" fill="{fill}""#);
        if let Some(stroke) = stroke {
            let _ = write!(
                self.body,
                r#" stroke="{stroke}" stroke-width="{stroke_width:.2}""#
            );
            if let Some(dash) = dash {
                let _ = write!(self.body, r#" stroke-dasharray="{dash}""#);
            }
        }
        self.body.push_str("/>\n");
    }

    pub(crate) fn circle(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: f32,
    ) {
        let _ = write!(
            self.body,
            r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{r:.1}" fill="{fill}""#,
        );
        if let Some(stroke) = stroke {
            let _ = write!(
                self.body,
                r#" stroke="{stroke}" stroke-width="{stroke_width:.2}""#
            );
        }
        self.body.push_str("/>\n");
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ellipse(
        &mut self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: f32,
    ) {
        let _ = write!(
            self.body,
            r#"<ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="{fill}""#,
        );
        if let Some(stroke) = stroke {
            let _ = write!(
                self.body,
                r#" stroke="{stroke}" stroke-width="{stroke_width:.2}""#
            );
        }
        self.body.push_str("/>\n");
    }

    pub(crate) fn polygon(
        &mut self,
        points: &[(f32, f32)],
        fill: &str,
        stroke: Option<&str>,
        stroke_width: f32,
    ) {
        self.body.push_str(r#"<polygon points=""#);
        for (i, (x, y)) in points.iter().enumerate() {
            if i > 0 {
                self.body.push(' ');
            }
            let _ = write!(self.body, "{x:.1},{y:.1}");
        }
        let _ = write!(self.body, r#"" fill="{fill}""#);
        if let Some(stroke) = stroke {
            let _ = write!(
                self.body,
                r#" stroke="{stroke}" stroke-width="{stroke_width:.2}" stroke-linejoin="round""#
            );
        }
        self.body.push_str("/>\n");
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn line(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: &str,
        stroke_width: f32,
        dash: Option<&str>,
    ) {
        let _ = write!(
            self.body,
            r#"<line x1="{x1:.1}" y1="{y1:.1}" x2="{x2:.1}" y2="{y2:.1}" stroke="{stroke}" stroke-width="{stroke_width:.2}" stroke-linecap="round""#,
        );
        if let Some(dash) = dash {
            let _ = write!(self.body, r#" stroke-dasharray="{dash}""#);
        }
        self.body.push_str("/>\n");
    }

    pub(crate) fn path(
        &mut self,
        d: &str,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: f32,
        dash: Option<&str>,
    ) {
        let _ = write!(self.body, r#"<path d="{d}" fill="{fill}""#);
        if let Some(stroke) = stroke {
            let _ = write!(
                self.body,
                r#" stroke="{stroke}" stroke-width="{stroke_width:.2}" stroke-linecap="round" stroke-linejoin="round""#
            );
            if let Some(dash) = dash {
                let _ = write!(self.body, r#" stroke-dasharray="{dash}""#);
            }
        }
        self.body.push_str("/>\n");
    }

    /// Draws an explicit filled or hollow triangular arrowhead pointing at
    /// `(tip_x, tip_y)` arriving from `(from_x, from_y)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn arrowhead(
        &mut self,
        tip_x: f32,
        tip_y: f32,
        from_x: f32,
        from_y: f32,
        size: f32,
        stroke: &str,
        fill: Option<&str>,
    ) {
        let dx = tip_x - from_x;
        let dy = tip_y - from_y;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-3 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let px = -uy;
        let py = ux;
        let half_w = size * 0.45;
        let base_x = tip_x - ux * size;
        let base_y = tip_y - uy * size;
        let p1 = (base_x + px * half_w, base_y + py * half_w);
        let p2 = (base_x - px * half_w, base_y - py * half_w);
        if let Some(fill) = fill {
            self.polygon(&[(tip_x, tip_y), p1, p2], fill, Some(stroke), 1.2);
        } else {
            let d = format!(
                "M {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1}",
                p1.0, p1.1, tip_x, tip_y, p2.0, p2.1
            );
            self.path(&d, "none", Some(stroke), 1.6, None);
        }
    }

    /// Draws a diamond marker (for UML composition / aggregation) anchored at
    /// `(tip_x, tip_y)` along direction from `(from_x, from_y)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn diamond_marker(
        &mut self,
        tip_x: f32,
        tip_y: f32,
        from_x: f32,
        from_y: f32,
        length: f32,
        stroke: &str,
        fill: &str,
    ) {
        let dx = tip_x - from_x;
        let dy = tip_y - from_y;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-3 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let px = -uy;
        let py = ux;
        let mid_x = tip_x - ux * (length * 0.5);
        let mid_y = tip_y - uy * (length * 0.5);
        let tail_x = tip_x - ux * length;
        let tail_y = tip_y - uy * length;
        let half_w = length * 0.34;
        self.polygon(
            &[
                (tip_x, tip_y),
                (mid_x + px * half_w, mid_y + py * half_w),
                (tail_x, tail_y),
                (mid_x - px * half_w, mid_y - py * half_w),
            ],
            fill,
            Some(stroke),
            1.4,
        );
    }

    /// Draws a small cross (`x`) marker near `(tip_x, tip_y)`.
    pub(crate) fn cross_marker(
        &mut self,
        tip_x: f32,
        tip_y: f32,
        from_x: f32,
        from_y: f32,
        size: f32,
        stroke: &str,
    ) {
        let dx = tip_x - from_x;
        let dy = tip_y - from_y;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-3 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let cx = tip_x - ux * (size * 0.6);
        let cy = tip_y - uy * (size * 0.6);
        let r = size * 0.45;
        self.line(cx - r, cy - r, cx + r, cy + r, stroke, 1.6, None);
        self.line(cx - r, cy + r, cx + r, cy - r, stroke, 1.6, None);
    }

    /// Draws a single line of text vertically centered around `cy` using a
    /// reliable baseline offset (`+0.35 * font_size`) compatible with every
    /// `usvg` version.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn text_line(
        &mut self,
        x: f32,
        cy: f32,
        content: &str,
        font_size: f32,
        fill: &str,
        bold: bool,
        italic: bool,
        mono: bool,
        anchor: TextAnchor,
    ) {
        if content.is_empty() {
            return;
        }
        let baseline = cy + font_size * 0.35;
        let family = if mono { FONT_MONO } else { FONT_SANS };
        let weight = if bold { "600" } else { "400" };
        let style = if italic {
            r#" font-style="italic""#
        } else {
            ""
        };
        let escaped = escape_xml(content);
        let _ = writeln!(
            self.body,
            r#"<text x="{x:.1}" y="{baseline:.1}" font-family="{family}" font-size="{font_size:.1}" font-weight="{weight}"{style} fill="{fill}" text-anchor="{}">{escaped}</text>"#,
            anchor.as_str(),
        );
    }

    /// Draws multiple lines vertically centered around `cy`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn text_multiline(
        &mut self,
        x: f32,
        cy: f32,
        lines: &[String],
        font_size: f32,
        line_height: f32,
        fill: &str,
        bold: bool,
        anchor: TextAnchor,
    ) {
        let count = lines.len();
        if count == 0 {
            return;
        }
        let total = count as f32 * line_height;
        let first_cy = cy - total * 0.5 + line_height * 0.5;
        for (i, line) in lines.iter().enumerate() {
            if !line.is_empty() {
                self.text_line(
                    x,
                    first_cy + i as f32 * line_height,
                    line,
                    font_size,
                    fill,
                    bold,
                    false,
                    false,
                    anchor,
                );
            }
        }
    }

    /// Draws a compact rounded pill behind an edge label so it reads cleanly
    /// over connector lines.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn label_pill(
        &mut self,
        cx: f32,
        cy: f32,
        label: &str,
        font_size: f32,
        bg: &str,
        border: Option<&str>,
        fg: &str,
    ) {
        let (lines, text_w, text_h) = measure_multiline(label, font_size, font_size * 1.25, 28);
        let pad_x = 6.0;
        let pad_y = 3.0;
        let w = text_w + pad_x * 2.0;
        let h = text_h + pad_y * 2.0;
        self.rect(cx - w * 0.5, cy - h * 0.5, w, h, 4.0, bg, border, 1.0, None);
        self.text_multiline(
            cx,
            cy,
            &lines,
            font_size,
            font_size * 1.25,
            fg,
            false,
            TextAnchor::Middle,
        );
    }

    /// Wraps the accumulated elements into a complete, self-contained `<svg>`.
    pub(crate) fn finish(self, width: f32, height: f32, bg: &str) -> String {
        let w = width.ceil().max(1.0);
        let h = height.ceil().max(1.0);
        let mut out = String::with_capacity(self.body.len() + 256);
        let _ = writeln!(
            out,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}">"#,
        );
        let _ = writeln!(
            out,
            r#"<rect x="0" y="0" width="{w:.0}" height="{h:.0}" rx="6" ry="6" fill="{bg}"/>"#,
        );
        out.push_str(&self.body);
        out.push_str("</svg>");
        out
    }
}
