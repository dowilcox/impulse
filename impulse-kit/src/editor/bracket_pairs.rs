//! Bracket pair colors (Monaco's `bracketPairColorization`, on by default
//! in the Swift editor): each `()`, `[]` and `{}` pair takes the color of
//! its nesting depth, cycling through three, and a bracket with no partner
//! is marked as unexpected. Brackets inside strings and comments don't
//! count; those are found with a small lexer per language family rather
//! than the editor's tokens. The same pairs give Monaco's matching-bracket
//! box (`matching`) and its bracket pair guides (`guides`).

use std::ops::Range;

use crate::chrome::Rgba;
use crate::theme::ResolvedTheme;

/// Minimum WCAG 2.1 AA contrast ratio for bracket colors against the editor
/// background.
pub const MIN_CONTRAST: f32 = 4.5;

/// Theme-derived bracket pair colors, each guaranteed to meet WCAG AA
/// (`>= 4.5:1`) contrast against the editor background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Three cycling colors for nesting depths `0`, `1`, `2`.
    pub levels: [Rgba; 3],
    /// Color for unmatched / unexpected brackets.
    pub unexpected: Rgba,
}

/// Derive bracket pair colors from `theme`: three distinct theme hues
/// (`yellow`, `magenta`, `blue`) for nesting levels and `red` for unexpected
/// brackets, adjusting perceptual lightness in OKLCH if needed so every color
/// meets WCAG AA (`>= 4.5:1`) contrast against `theme.bg`.
pub fn palette_for_theme(theme: &ResolvedTheme) -> Palette {
    let bg = Rgba::from_hex(&theme.bg);
    let adjust = |hex: &str| ensure_contrast(Rgba::from_hex(hex), bg, MIN_CONTRAST);
    Palette {
        levels: [
            adjust(&theme.yellow),
            adjust(&theme.magenta),
            adjust(&theme.blue),
        ],
        unexpected: adjust(&theme.red),
    }
}

fn srgb_to_linear(v: f32) -> f64 {
    let v = f64::from(v.clamp(0.0, 1.0));
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(v: f64) -> f32 {
    let v = v.clamp(0.0, 1.0);
    let out = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    out as f32
}

#[derive(Clone, Copy)]
struct Oklch {
    l: f64,
    c: f64,
    h: f64,
}

impl Oklch {
    fn from_rgba(color: Rgba) -> Self {
        let r = srgb_to_linear(color.r);
        let g = srgb_to_linear(color.g);
        let b = srgb_to_linear(color.b);
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
        let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
        let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        Self {
            l: ok_l.clamp(0.0, 1.0),
            c: (ok_a * ok_a + ok_b * ok_b).sqrt(),
            h: ok_b.atan2(ok_a),
        }
    }

    fn to_linear_rgb(self) -> (f64, f64, f64) {
        let ok_a = self.c * self.h.cos();
        let ok_b = self.c * self.h.sin();
        let l_ = self.l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
        let m_ = self.l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
        let s_ = self.l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;
        (
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        )
    }

    fn to_rgba(self) -> Rgba {
        let l = self.l.clamp(0.0, 1.0);
        let in_gamut = |c: f64| {
            let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
            (-1e-6..=1.000001).contains(&r)
                && (-1e-6..=1.000001).contains(&g)
                && (-1e-6..=1.000001).contains(&b)
        };
        let c = if in_gamut(self.c) {
            self.c
        } else {
            let (mut lo, mut hi) = (0.0f64, self.c);
            for _ in 0..16 {
                let mid = 0.5 * (lo + hi);
                if in_gamut(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
        Rgba::new(linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b), 1.0)
    }
}

/// Ensure `color` achieves at least `min_ratio` WCAG contrast against `bg` by
/// stepping its OKLCH lightness toward whichever pole (`BLACK` or `WHITE`)
/// gives higher contrast. Returns `color` unchanged if it already passes.
fn ensure_contrast(color: Rgba, bg: Rgba, min_ratio: f32) -> Rgba {
    if color.contrast_ratio(bg) >= min_ratio {
        return color;
    }
    let darken = Rgba::BLACK.contrast_ratio(bg) > Rgba::WHITE.contrast_ratio(bg);
    let target_l = if darken { 0.0 } else { 1.0 };
    let seed = Oklch::from_rgba(color);
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..20 {
        let mid = 0.5 * (lo + hi);
        let candidate = Oklch {
            l: seed.l + (target_l - seed.l) * mid,
            ..seed
        }
        .to_rgba();
        if candidate.contrast_ratio(bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let adjusted = Oklch {
        l: seed.l + (target_l - seed.l) * hi,
        ..seed
    }
    .to_rgba();
    if adjusted.contrast_ratio(bg) >= min_ratio {
        adjusted
    } else if darken {
        Rgba::BLACK
    } else {
        Rgba::WHITE
    }
}

/// What a bracket's color is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// Nesting depth (0 outermost), which picks one of the three colors.
    Level(usize),
    /// Closes nothing, or is never closed.
    Unexpected,
}

/// How a language writes comments and strings, as far as brackets care.
#[derive(Clone, Copy, Debug, Default)]
struct Syntax {
    line_comment: Option<&'static str>,
    block_comment: Option<(&'static str, &'static str)>,
    /// `'` quotes a string (not in Rust, where it starts lifetimes too).
    single_quote: bool,
    backtick: bool,
}

fn syntax(language: &str) -> Syntax {
    let c_like = Syntax {
        line_comment: Some("//"),
        block_comment: Some(("/*", "*/")),
        single_quote: true,
        backtick: false,
    };
    match language {
        "rust" => Syntax {
            single_quote: false,
            ..c_like
        },
        "javascript" | "typescript" | "javascriptreact" | "typescriptreact" | "go" | "kotlin"
        | "swift" | "scala" | "dart" => Syntax {
            backtick: true,
            ..c_like
        },
        "c" | "cpp" | "csharp" | "java" | "php" | "objective-c" | "json" | "jsonc" => c_like,
        "css" | "scss" | "less" => Syntax {
            line_comment: None,
            ..c_like
        },
        "python" | "shellscript" | "fish" | "ruby" | "toml" | "yaml" | "r" | "perl"
        | "dockerfile" | "makefile" | "elixir" => Syntax {
            line_comment: Some("#"),
            block_comment: None,
            single_quote: true,
            backtick: language == "shellscript",
        },
        "lua" | "sql" | "haskell" => Syntax {
            line_comment: Some("--"),
            block_comment: None,
            single_quote: true,
            backtick: false,
        },
        // Markdown, plain text and the rest: no comments or strings.
        _ => Syntax::default(),
    }
}

/// A bracket and its partner: their byte offsets and the pair's depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub open: usize,
    pub close: usize,
    pub depth: usize,
}

/// Every bracket in `text` outside strings and comments, with its color.
pub fn colorize(text: &str, language: &str) -> Vec<(Range<usize>, Color)> {
    scan(text, language).0
}

/// The matched pairs in `text`, by their opening bracket.
pub fn pairs(text: &str, language: &str) -> Vec<Pair> {
    scan(text, language).1
}

/// Both at once: the brackets with their colors, and the pairs.
pub fn scan(text: &str, language: &str) -> (Vec<(Range<usize>, Color)>, Vec<Pair>) {
    let syntax = syntax(language);
    let bytes = text.as_bytes();
    let mut out: Vec<(Range<usize>, Color)> = Vec::new();
    let mut pairs: Vec<Pair> = Vec::new();
    // Open brackets: their index in `out` and the closer they want.
    let mut open: Vec<(usize, u8)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // Bytes, not `&str`: `i` steps a byte at a time, through the middle
        // of multi-byte characters. Markers are ASCII, so a match starts
        // and ends on character boundaries.
        let rest = &bytes[i..];
        if let Some(marker) = syntax
            .line_comment
            .filter(|m| rest.starts_with(m.as_bytes()))
        {
            i += marker.len();
            i += text[i..].find('\n').unwrap_or(text.len() - i);
            continue;
        }
        if let Some((start, end)) = syntax
            .block_comment
            .filter(|(s, _)| rest.starts_with(s.as_bytes()))
        {
            i += start.len();
            i += text[i..]
                .find(end)
                .map_or(text.len() - i, |e| e + end.len());
            continue;
        }
        let byte = bytes[i];
        let quote = match byte {
            b'"' => true,
            b'\'' => syntax.single_quote,
            b'`' => syntax.backtick,
            _ => false,
        };
        if quote && (syntax.line_comment.is_some() || syntax.block_comment.is_some()) {
            // To the closing quote, past escapes; a string a line break
            // ends (unless backticked) stops there.
            i += 1;
            while i < bytes.len() && bytes[i] != byte {
                if bytes[i] == b'\\' {
                    i += 1;
                } else if bytes[i] == b'\n' && byte != b'`' {
                    break;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => {
                let closer = match byte {
                    b'(' => b')',
                    b'[' => b']',
                    _ => b'}',
                };
                open.push((out.len(), closer));
                out.push((i..i + 1, Color::Level(open.len() - 1)));
            }
            b')' | b']' | b'}' => match open.last() {
                Some(&(index, closer)) if closer == byte => {
                    open.pop();
                    pairs.push(Pair {
                        open: out[index].0.start,
                        close: i,
                        depth: open.len(),
                    });
                    out.push((i..i + 1, Color::Level(open.len())));
                }
                _ => out.push((i..i + 1, Color::Unexpected)),
            },
            _ => {}
        }
        i += 1;
    }
    for (index, _) in open {
        out[index].1 = Color::Unexpected;
    }
    pairs.sort_by_key(|pair| pair.open);
    (out, pairs)
}

/// The pair Monaco boxes (`matchBrackets`) with the cursor at `offset`:
/// the one with a bracket just before the cursor, else just after it.
pub fn matching(pairs: &[Pair], offset: usize) -> Option<Pair> {
    let touches = |at: usize| {
        pairs
            .iter()
            .find(|pair| pair.open == at || pair.close == at)
            .copied()
    };
    offset
        .checked_sub(1)
        .and_then(touches)
        .or_else(|| touches(offset))
}

/// A bracket pair guide: a vertical line down `column` (in visible
/// columns) over the lines between a pair's brackets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guide {
    /// Zero-based lines, the brackets' own excluded.
    pub lines: Range<usize>,
    pub column: usize,
    /// Its pair; the `active` one is drawn at full strength.
    pub pair: Pair,
}

/// The innermost pair around the cursor at `offset`, whose guide Monaco
/// draws at full strength.
pub fn active(pairs: &[Pair], offset: usize) -> Option<Pair> {
    pairs
        .iter()
        .filter(|pair| pair.open < offset && offset <= pair.close)
        .max_by_key(|pair| pair.open)
        .copied()
}

/// Monaco's bracket pair guides (`guides.bracketPairs`) for pairs that span
/// lines: each runs down the lesser of its opening line's indentation and
/// its closing bracket's column.
pub fn guides(text: &str, pairs: &[Pair], tab_size: usize) -> Vec<Guide> {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_of = |offset: usize| starts.partition_point(|&s| s <= offset) - 1;
    let line_end = |line: usize| {
        starts
            .get(line + 1)
            .map_or(text.len(), |next| next.saturating_sub(1))
    };
    let tab = tab_size.max(1);
    // Each line's visible column at each character, worked out once for
    // the lines guides touch: many pairs on one line cost one walk of it.
    let mut columns: std::collections::HashMap<usize, Vec<(usize, usize)>> = Default::default();
    let mut visible = |line: usize, offset: usize| -> usize {
        let at = columns.entry(line).or_insert_with(|| {
            let start = starts[line];
            let mut column = 0;
            let mut at = Vec::new();
            for (i, c) in text[start..line_end(line)].char_indices() {
                at.push((start + i, column));
                column = if c == '\t' {
                    column + tab - column % tab
                } else {
                    column + 1
                };
            }
            at.push((line_end(line), column));
            at
        });
        let i = at.partition_point(|&(byte, _)| byte < offset);
        at.get(i).map_or(0, |&(_, column)| column)
    };
    let mut indent_ends: std::collections::HashMap<usize, usize> = Default::default();
    pairs
        .iter()
        .filter_map(|pair| {
            let (open_line, close_line) = (line_of(pair.open), line_of(pair.close));
            if close_line <= open_line + 1 {
                return None;
            }
            // Found once per line: many pairs opening on a long indented
            // line don't each walk its indentation again.
            let indent_end = *indent_ends.entry(open_line).or_insert_with(|| {
                let start = starts[open_line];
                start
                    + text[start..line_end(open_line)]
                        .find(|c: char| c != ' ' && c != '\t')
                        .unwrap_or(0)
            });
            let indent = visible(open_line, indent_end.min(pair.open));
            let close_column = visible(close_line, pair.close);
            Some(Guide {
                lines: open_line + 1..close_line,
                column: indent.min(close_column),
                pair: *pair,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(text: &str, language: &str) -> Vec<(char, Color)> {
        colorize(text, language)
            .into_iter()
            .map(|(range, color)| (text[range].chars().next().unwrap(), color))
            .collect()
    }

    #[test]
    fn pairs_take_their_depth() {
        use Color::*;
        assert_eq!(
            levels("f(a[0], {b})", "rust"),
            vec![
                ('(', Level(0)),
                ('[', Level(1)),
                (']', Level(1)),
                ('{', Level(1)),
                ('}', Level(1)),
                (')', Level(0)),
            ]
        );
        assert_eq!(
            levels("(]", "rust"),
            vec![('(', Unexpected), (']', Unexpected)]
        );
        assert_eq!(levels(")", "plaintext"), vec![(')', Unexpected)]);
    }

    #[test]
    fn guides_on_one_long_indented_line_cost_one_walk_of_it() {
        // A long run of indentation, then many pairs opening on that line
        // and closing lines below.
        let count = 20_000;
        let mut text = " ".repeat(400_000);
        text.push_str(&"(".repeat(count));
        text.push_str("\n\n");
        text.push_str(&")".repeat(count));
        let found = pairs(&text, "rust");
        assert_eq!(found.len(), count);
        let started = std::time::Instant::now();
        let all = guides(&text, &found, 4);
        assert_eq!(all.len(), count);
        assert!(all.iter().all(|g| g.lines == (1..2)));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn matching_takes_the_bracket_before_the_cursor_first() {
        let text = "f(a)(b)";
        let found = pairs(text, "rust");
        assert_eq!(matching(&found, 0), None);
        assert_eq!(matching(&found, 1).map(|p| (p.open, p.close)), Some((1, 3)));
        // Between `)` and `(`: the closing bracket before the cursor.
        assert_eq!(matching(&found, 4).map(|p| (p.open, p.close)), Some((1, 3)));
        assert_eq!(matching(&found, 7).map(|p| (p.open, p.close)), Some((4, 6)));
        // Away from any bracket.
        assert_eq!(matching(&pairs("f(abc)", "rust"), 3), None);
    }

    #[test]
    fn many_pairs_on_long_lines_cost_one_walk_of_each_line() {
        let n = 40_000;
        let text = format!("{}\nx\n{}", "(".repeat(n), ")".repeat(n));
        let pairs = pairs(&text, "rust");
        assert_eq!(pairs.len(), n);
        let started = std::time::Instant::now();
        let found = guides(&text, &pairs, 4);
        assert_eq!(found.len(), n);
        // The innermost pair closes first, at column 0, under its opener.
        assert!(found.iter().all(|g| g.lines == (1..2)));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn guides_run_between_the_brackets_lines() {
        let text = "{\n  \"a\": 1,\n  \"b\": {\n    \"c\": 2\n  }\n}";
        let found = pairs(text, "json");
        let lines: Vec<(Range<usize>, usize, usize)> = guides(text, &found, 2)
            .into_iter()
            .map(|g| (g.lines, g.column, g.pair.depth))
            .collect();
        assert_eq!(lines, vec![(1..5, 0, 0), (3..4, 2, 1)]);
        // Before the outer `{` nothing is active; inside the inner pair, it is.
        assert_eq!(active(&found, 0), None);
        let inner = active(&found, text.find("\"c\"").unwrap()).unwrap();
        assert_eq!(inner.depth, 1);
        // A pair on one line, or on two adjacent lines, has no guide.
        let short = "f(a)\n{\n}";
        assert!(guides(short, &pairs(short, "rust"), 4).is_empty());
    }

    #[test]
    fn strings_and_comments_hide_brackets() {
        let rust = "let s = \"(\"; // )\n/* { */ f('a', x)";
        assert_eq!(levels(rust, "rust").len(), 2, "only f( and )");
        let python = "x = ')'  # (\nf(1)";
        assert_eq!(levels(python, "python").len(), 2);
        let escaped = r#"s = "\"(" + (a)"#;
        assert_eq!(levels(escaped, "javascript").len(), 2);
        // Multi-byte text around brackets and markers.
        let unicode = "let s = \"é(\"; // ü)\nf(ä, \"→\") /* ö */";
        assert_eq!(levels(unicode, "rust").len(), 2);
        assert_eq!(levels("é(ü)→", "plaintext").len(), 2);
        // Markdown has no strings: a quote doesn't hide anything.
        assert_eq!(levels("\"(\" text)", "markdown").len(), 2);
    }

    #[test]
    fn palette_meets_wcag_aa_across_all_builtin_themes() {
        let names = crate::theme::builtin_theme_names();
        assert!(!names.is_empty(), "expected built-in themes");
        for name in names {
            let theme = crate::theme::builtin_theme(name).unwrap();
            let bg = Rgba::from_hex(&theme.bg);
            let palette = palette_for_theme(&theme);
            for (i, level) in palette.levels.iter().enumerate() {
                let ratio = level.contrast_ratio(bg);
                assert!(
                    ratio >= MIN_CONTRAST,
                    "{name}: bracket level {i} contrast {ratio:.2} < {MIN_CONTRAST}"
                );
            }
            let unexpected_ratio = palette.unexpected.contrast_ratio(bg);
            assert!(
                unexpected_ratio >= MIN_CONTRAST,
                "{name}: unexpected bracket contrast {unexpected_ratio:.2} < {MIN_CONTRAST}"
            );
            assert_ne!(
                palette.levels[0], palette.levels[1],
                "{name}: levels 0 == 1"
            );
            assert_ne!(
                palette.levels[1], palette.levels[2],
                "{name}: levels 1 == 2"
            );
            assert_ne!(
                palette.levels[0], palette.levels[2],
                "{name}: levels 0 == 2"
            );
        }
    }

    #[test]
    fn palette_adjusts_low_contrast_custom_themes_to_wcag_aa() {
        let mut dark = crate::theme::builtin_theme("tokyo-night").unwrap();
        dark.bg = "#1e1e2e".into();
        dark.yellow = "#303040".into();
        dark.magenta = "#2d2238".into();
        dark.blue = "#222a40".into();
        dark.red = "#3b2025".into();
        let dark_bg = Rgba::from_hex(&dark.bg);
        let dark_palette = palette_for_theme(&dark);
        for (i, color) in dark_palette.levels.iter().enumerate() {
            assert!(
                color.contrast_ratio(dark_bg) >= MIN_CONTRAST,
                "custom dark level {i} failed AA"
            );
        }
        assert!(dark_palette.unexpected.contrast_ratio(dark_bg) >= MIN_CONTRAST);

        let mut light = crate::theme::builtin_theme("github-light").unwrap();
        light.bg = "#ffffff".into();
        light.yellow = "#f5e9a0".into();
        light.magenta = "#e8c5f5".into();
        light.blue = "#b8d4ff".into();
        light.red = "#ffb8b8".into();
        let light_bg = Rgba::from_hex(&light.bg);
        let light_palette = palette_for_theme(&light);
        for (i, color) in light_palette.levels.iter().enumerate() {
            assert!(
                color.contrast_ratio(light_bg) >= MIN_CONTRAST,
                "custom light level {i} failed AA"
            );
        }
        assert!(light_palette.unexpected.contrast_ratio(light_bg) >= MIN_CONTRAST);
    }

    #[test]
    fn palette_preserves_colors_that_already_pass_aa() {
        let theme = crate::theme::builtin_theme("tokyo-night").unwrap();
        let bg = Rgba::from_hex(&theme.bg);
        let palette = palette_for_theme(&theme);
        let expected_yellow = Rgba::from_hex(&theme.yellow);
        assert!(expected_yellow.contrast_ratio(bg) >= MIN_CONTRAST);
        assert_eq!(palette.levels[0], expected_yellow);
    }
}
