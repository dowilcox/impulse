//! Mermaid `pie` chart parser and SVG renderer.
//!
//! Supports `pie`, `pie showData`, `title ...`, and `"Label" : value` slices.

use std::f32::consts::{FRAC_PI_2, TAU};

use super::svg::{approx_text_width, clean_label, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_SLICES,
};

const TITLE_FONT: f32 = 15.0;
const LEGEND_FONT: f32 = 12.5;
const SLICE_FONT: f32 = 11.5;

struct Slice {
    label: String,
    value: f64,
}

pub(super) fn render(
    header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut show_data = header
        .split_whitespace()
        .any(|t| t.eq_ignore_ascii_case("showData"));
    let mut title: Option<String> = None;

    // Header can contain `pie showData title My Chart` or `pie title My Chart`.
    if let Some(pos) = find_ci(header, "title ") {
        let t = clean_label(&header[pos + 6..]);
        if !t.is_empty() {
            title = Some(t);
        }
    }

    let mut slices: Vec<Slice> = Vec::new();
    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }
        if line.eq_ignore_ascii_case("showData") {
            show_data = true;
            continue;
        }
        if let Some(after) = strip_prefix_ci(line, "title") {
            let t = clean_label(after);
            if !t.is_empty() {
                title = Some(t);
            }
            continue;
        }
        if let Some(slice) = parse_slice(line) {
            if slices.len() >= MAX_SLICES {
                return Err(MermaidError::TooComplex("too many pie slices"));
            }
            if slice.value > 0.0 && slice.value.is_finite() {
                slices.push(slice);
            }
        }
    }

    if slices.is_empty() {
        return Err(MermaidError::ParseError(
            "pie chart has no positive slices".into(),
        ));
    }

    let total: f64 = slices.iter().map(|s| s.value).sum();
    if total <= 0.0 || !total.is_finite() {
        return Err(MermaidError::ParseError(
            "pie chart total must be positive".into(),
        ));
    }

    let pad = 24.0f32;
    let title_h = if title.is_some() { 34.0 } else { 0.0 };
    let radius = 104.0f32;
    let cx = pad + radius + 8.0;
    let cy = pad + title_h + radius + 8.0;

    let legend_items: Vec<String> = slices
        .iter()
        .map(|s| {
            let pct = (s.value / total * 100.0).round() as i64;
            if show_data {
                format!("{} ({} · {}%)", s.label, format_number(s.value), pct)
            } else {
                format!("{} ({}%)", s.label, pct)
            }
        })
        .collect();
    let max_legend_w = legend_items
        .iter()
        .map(|l| approx_text_width(l, LEGEND_FONT))
        .fold(80.0f32, f32::max);
    let legend_x = cx + radius + 36.0;
    let legend_row_h = 24.0f32;
    let legend_h = slices.len() as f32 * legend_row_h;
    let legend_start_y = (cy - legend_h * 0.5).max(pad + title_h + 8.0);

    let width = (legend_x + 22.0 + max_legend_w + pad).max(340.0);
    let height = (cy + radius + pad)
        .max(legend_start_y + legend_h + pad)
        .max(240.0);

    let mut svg = SvgBuilder::new();

    if let Some(t) = &title {
        svg.text_line(
            width * 0.5,
            pad + 12.0,
            t,
            TITLE_FONT,
            &theme.heading,
            true,
            false,
            false,
            TextAnchor::Middle,
        );
    }

    // Pie slices.
    if slices.len() == 1 {
        let color = &theme.palette[0];
        svg.circle(cx, cy, radius, color, Some(&theme.bg), 2.0);
        svg.text_line(
            cx,
            cy,
            "100%",
            SLICE_FONT,
            theme.readable_on(color),
            true,
            false,
            false,
            TextAnchor::Middle,
        );
    } else {
        let mut angle = -FRAC_PI_2;
        for (i, slice) in slices.iter().enumerate() {
            let frac = (slice.value / total) as f32;
            let sweep = frac * TAU;
            let end_angle = angle + sweep;
            let color = &theme.palette[i % theme.palette.len()];

            let x1 = cx + radius * angle.cos();
            let y1 = cy + radius * angle.sin();
            let x2 = cx + radius * end_angle.cos();
            let y2 = cy + radius * end_angle.sin();
            let large_arc = if sweep > std::f32::consts::PI { 1 } else { 0 };
            let d = format!(
                "M {cx:.1} {cy:.1} L {x1:.1} {y1:.1} A {radius:.1} {radius:.1} 0 {large_arc} 1 {x2:.1} {y2:.1} Z"
            );
            svg.path(&d, color, Some(&theme.bg), 1.8, None);

            // Percentage inside slices large enough to read cleanly.
            if frac >= 0.06 {
                let mid = angle + sweep * 0.5;
                let lr = radius * 0.64;
                let lx = cx + lr * mid.cos();
                let ly = cy + lr * mid.sin();
                let pct = format!("{}%", (frac * 100.0).round() as i64);
                svg.text_line(
                    lx,
                    ly,
                    &pct,
                    SLICE_FONT,
                    theme.readable_on(color),
                    true,
                    false,
                    false,
                    TextAnchor::Middle,
                );
            }

            angle = end_angle;
        }
    }

    // Legend.
    for (i, label) in legend_items.iter().enumerate() {
        let color = &theme.palette[i % theme.palette.len()];
        let y = legend_start_y + i as f32 * legend_row_h;
        svg.rect(legend_x, y + 4.0, 14.0, 14.0, 3.0, color, None, 0.0, None);
        svg.text_line(
            legend_x + 22.0,
            y + 11.0,
            label,
            LEGEND_FONT,
            &theme.fg,
            false,
            false,
            false,
            TextAnchor::Start,
        );
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Pie,
        svg: svg.finish(width, height, &theme.bg),
        width,
        height,
    })
}

fn parse_slice(line: &str) -> Option<Slice> {
    let rest = line.strip_prefix('"')?;
    let end_quote = rest.find('"')?;
    let label = clean_label(&rest[..end_quote]);
    let after = rest[end_quote + 1..].trim();
    let val_str = after.strip_prefix(':')?.trim();
    let value: f64 = val_str.parse().ok()?;
    Some(Slice { label, value })
}

fn format_number(v: f64) -> String {
    if (v.fract()).abs() < 1e-6 {
        format!("{:.0}", v)
    } else {
        format!("{:.2}", v)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .to_ascii_lowercase()
        .find(&needle.to_ascii_lowercase())
}

fn strip_prefix_ci<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    if s.len() < kw.len() {
        return None;
    }
    let (head, tail) = s.split_at(kw.len());
    if head.eq_ignore_ascii_case(kw) && (tail.is_empty() || tail.starts_with(char::is_whitespace)) {
        Some(tail)
    } else {
        None
    }
}
