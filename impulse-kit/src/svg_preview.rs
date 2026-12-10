//! The SVG preview page (the Swift `SVGPreview`, from
//! `impulse-editor/src/svg.rs`): the SVG inlined into a page on the theme's
//! background, centered. The page's Content-Security-Policy runs no
//! scripts and loads nothing from the network; as a second line, scripts,
//! `foreignObject`, event-handler attributes and `javascript:` links are
//! stripped from the source first.

use std::sync::OnceLock;

use regex::Regex;

use crate::css_color::sanitize_css_color;

/// Maximum SVG source size (in bytes) before preview is refused.
pub const MAX_SVG_SIZE: usize = 1024 * 1024;

/// The most pixels an SVG is drawn at for the preview (its declared size
/// times the display's scale, squared): the image is rasterized at that
/// size before it's scaled down to fit, and a file can declare any size.
pub const MAX_SVG_PIXELS: f64 = 32.0 * 1024.0 * 1024.0;

/// The size the root `<svg>` element declares, in CSS pixels, as an SVG
/// renderer takes it: its `width` and `height`, else its `viewBox`'s,
/// else 100 × 100. `None` when it has no root element.
pub fn declared_size(source: &str) -> Option<(f64, f64)> {
    static ROOT: OnceLock<Regex> = OnceLock::new();
    static ATTRIBUTE: OnceLock<Regex> = OnceLock::new();
    let root = ROOT.get_or_init(|| Regex::new(r"(?is)<svg\b([^>]*)>").unwrap());
    let attribute = ATTRIBUTE.get_or_init(|| {
        Regex::new(r#"(?is)\b(width|height|viewBox)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap()
    });
    let attributes = root.captures(source)?.get(1)?.as_str();
    let (mut width, mut height, mut view_box) = (None, None, None);
    for found in attribute.captures_iter(attributes) {
        let value = found.get(2).or(found.get(3)).map_or("", |m| m.as_str());
        match found[1].to_ascii_lowercase().as_str() {
            "width" => width = length(value),
            "height" => height = length(value),
            _ => {
                let numbers: Vec<f64> = value
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect();
                if let [_, _, w, h] = numbers[..] {
                    view_box = Some((w, h));
                }
            }
        }
    }
    let (box_width, box_height) = view_box.unwrap_or((100.0, 100.0));
    Some(match (width, height) {
        (Some(w), Some(h)) => (w, h),
        // One side given: the other kept in the viewBox's proportion.
        (Some(w), None) if box_width > 0.0 => (w, w * box_height / box_width),
        (None, Some(h)) if box_height > 0.0 => (h * box_width / box_height, h),
        _ => (box_width, box_height),
    })
}

/// A length in CSS pixels; `None` for a percentage or nonsense (the
/// viewBox decides then).
fn length(value: &str) -> Option<f64> {
    let value = value.trim();
    let split = value
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let number: f64 = number.parse().ok()?;
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "px" => 1.0,
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        // Relative to a font size: a generous one.
        "em" | "ex" | "rem" => 64.0,
        _ => return None,
    };
    Some(number * factor)
}

/// Whether the SVG can be drawn for the preview at `scale` (the display's
/// pixels per point) within [`MAX_SVG_PIXELS`].
pub fn fits_preview(source: &str, scale: f64) -> bool {
    let Some((width, height)) = declared_size(source) else {
        return true;
    };
    let pixels = width.abs() * scale * height.abs() * scale;
    pixels.is_finite() && pixels <= MAX_SVG_PIXELS
}

/// Whether a path names an SVG file, by its extension (case-insensitive).
pub fn is_svg_file(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// The source without scripts, `foreignObject`, `on*` attributes and
/// `javascript:` links.
pub fn sanitize_svg(source: &str) -> String {
    static PATTERNS: OnceLock<[Regex; 4]> = OnceLock::new();
    let [script, foreign_object, event_handler, javascript_uri] = PATTERNS.get_or_init(|| {
        [
            Regex::new(r"(?is)<script[\s>].*?</script\s*>|<script\s*/>").unwrap(),
            Regex::new(r"(?is)<foreignObject[\s>].*?</foreignObject\s*>|<foreignObject\s*/>")
                .unwrap(),
            Regex::new(r#"(?i)\s+on\w+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*)"#).unwrap(),
            Regex::new(r#"(?i)((?:xlink:)?href\s*=\s*(?:"|'))javascript:"#).unwrap(),
        ]
    });
    let s = script.replace_all(source, "");
    let s = foreign_object.replace_all(&s, "");
    let s = event_handler.replace_all(&s, "");
    let s = javascript_uri.replace_all(&s, "${1}#blocked:");
    s.into_owned()
}

/// The preview page for an SVG source, or `None` past `MAX_SVG_SIZE`.
pub fn render(source: &str, bg_color: &str) -> Option<String> {
    if source.len() > MAX_SVG_SIZE {
        log::warn!("SVG source exceeds {MAX_SVG_SIZE} byte limit, skipping preview");
        return None;
    }
    let bg = sanitize_css_color(bg_color, "#1a1b26");
    let sanitized = sanitize_svg(source);
    Some(format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src file: data:; connect-src 'none';">
<style>
* {{ margin: 0; padding: 0; box-sizing: border-box; }}
body {{
    background: {bg};
    display: flex;
    align-items: center;
    justify-content: center;
    min-height: 100vh;
    padding: 24px;
    overflow: auto;
}}
.svg-container {{
    max-width: 100%;
    max-height: 100%;
}}
.svg-container svg {{
    max-width: 100%;
    height: auto;
    display: block;
}}
</style>
</head>
<body>
<div class="svg-container">
{sanitized}
</div>
</body>
</html>"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_size_too_large_to_draw_is_refused() {
        assert_eq!(
            declared_size(r#"<svg width="24" height="16">"#),
            Some((24.0, 16.0))
        );
        assert_eq!(
            declared_size(r#"<svg viewBox="0 0 300 200">"#),
            Some((300.0, 200.0))
        );
        assert_eq!(
            declared_size(r#"<svg width="1in" viewBox="0 0 2 1">"#),
            Some((96.0, 48.0))
        );
        assert_eq!(declared_size("<svg>"), Some((100.0, 100.0)));
        assert!(fits_preview(r#"<svg width="3000" height="2000">"#, 2.0));
        assert!(!fits_preview(
            r#"<svg width="100000" height="100000">"#,
            1.0
        ));
        assert!(!fits_preview(r#"<svg viewBox="0 0 1e9 1e9">"#, 1.0));
        assert!(!fits_preview(
            r#"<svg width="5000mm" height='5000mm'>"#,
            1.0
        ));
        assert!(!fits_preview(r#"<svg width="1e400" height="1">"#, 1.0));
        // A percentage leaves it to the viewBox.
        assert!(!fits_preview(
            r#"<svg width="100%" height="100%" viewBox="0 0 90000 90000">"#,
            1.0
        ));
    }

    #[test]
    fn is_svg_file_basic() {
        assert!(is_svg_file("image.svg"));
        assert!(is_svg_file("IMAGE.SVG"));
        assert!(is_svg_file("path/to/file.Svg"));
        assert!(!is_svg_file("file.png"));
        assert!(!is_svg_file("Makefile"));
        assert!(!is_svg_file(""));
        assert!(is_svg_file(".svg"));
    }

    #[test]
    fn render_basic() {
        let html = render("<svg></svg>", "#000000").unwrap();
        assert!(html.contains("<svg></svg>"));
        assert!(html.contains("background: #000000"));
        assert!(html.contains("connect-src 'none'"));
        assert!(html.starts_with("<!DOCTYPE html>\n<html>"));
        assert!(html.ends_with("</html>"));
    }

    #[test]
    fn render_oversized() {
        assert!(render(&"x".repeat(MAX_SVG_SIZE + 1), "#000").is_none());
    }

    #[test]
    fn render_sanitizes_bg_color() {
        let html = render("<svg/>", "evil;injection").unwrap();
        assert!(html.contains("background: #1a1b26"));
    }

    #[test]
    fn sanitize_strips_script_tags() {
        let result = sanitize_svg(r#"<svg><script>alert(1)</script><circle r="5"/></svg>"#);
        assert!(!result.contains("<script"));
        assert!(result.contains("<circle"));
    }

    #[test]
    fn sanitize_strips_foreign_object() {
        let result = sanitize_svg("<svg><foreignObject><div>evil</div></foreignObject></svg>");
        assert!(!result.contains("foreignObject"));
        assert!(!result.contains("evil"));
    }

    #[test]
    fn sanitize_strips_event_handlers() {
        let result =
            sanitize_svg(r#"<svg onload="alert(1)"><circle onclick="evil()" r="5"/></svg>"#);
        assert!(!result.contains("onload"));
        assert!(!result.contains("onclick"));
        assert!(result.contains(r#"r="5""#));
    }

    #[test]
    fn sanitize_blocks_javascript_uris() {
        let result = sanitize_svg(r#"<svg><a href="javascript:alert(1)">click</a></svg>"#);
        assert!(!result.contains("javascript:"));
        assert!(result.contains(r##"href="#blocked:alert(1)""##));
    }

    #[test]
    fn sanitize_preserves_safe_content() {
        let input = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="100" fill="blue"/></svg>"#;
        assert_eq!(sanitize_svg(input), input);
    }
}
