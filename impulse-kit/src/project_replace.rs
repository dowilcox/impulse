//! Project-wide replace (the Swift `ProjectReplace`): the same per-line
//! matching as project search (literal, whole-word, or regex), applied to
//! whole files, plus match span highlighting and before/after line previews.
//!
//! Case-insensitive literal matching compares characters by their lowercase
//! forms, one character against one, as project search lowercases both sides.

use std::collections::HashSet;

use regex::{Regex, RegexBuilder};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Same(String),
    Removed(String),
    Added(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplaceOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn compile_regex(query: &str, options: &ReplaceOptions) -> Result<Regex, String> {
    let pattern = if options.regex {
        if options.whole_word {
            format!(r"\b(?:{query})\b")
        } else {
            query.to_string()
        }
    } else {
        let escaped = regex::escape(query);
        if options.whole_word {
            let prefix = if query.chars().next().is_some_and(is_word_char) {
                r"\b"
            } else {
                ""
            };
            let suffix = if query.chars().next_back().is_some_and(is_word_char) {
                r"\b"
            } else {
                ""
            };
            format!("{prefix}{escaped}{suffix}")
        } else {
            escaped
        }
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|e| e.to_string())
}

fn chars_equal(a: char, b: char, case_sensitive: bool) -> bool {
    a == b || (!case_sensitive && a.to_lowercase().eq(b.to_lowercase()))
}

/// The byte range of the first literal match of `query` in `text` at or after
/// `from`.
fn find(text: &str, query: &str, from: usize, case_sensitive: bool) -> Option<(usize, usize)> {
    if case_sensitive {
        return text[from..]
            .find(query)
            .map(|i| (from + i, from + i + query.len()));
    }
    for (offset, _) in text[from..].char_indices() {
        let start = from + offset;
        let mut rest = text[start..].char_indices();
        let mut end = start;
        let matched = query.chars().all(|q| match rest.next() {
            Some((i, c)) if chars_equal(c, q, false) => {
                end = start + i + c.len_utf8();
                true
            }
            _ => false,
        });
        if matched {
            return Some((start, end));
        }
    }
    None
}

/// A compiled search/replace query whose regex (when `regex || whole_word` is
/// set) is built once and reused across every line in a file or virtualized list.
#[derive(Clone, Debug)]
pub struct CompiledQuery {
    query: String,
    options: ReplaceOptions,
    regex: Option<Regex>,
}

impl CompiledQuery {
    pub fn new(query: &str, options: &ReplaceOptions) -> Result<Self, String> {
        let regex = if !query.is_empty() && (options.regex || options.whole_word) {
            Some(compile_regex(query, options)?)
        } else {
            None
        };
        Ok(Self {
            query: query.to_string(),
            options: *options,
            regex,
        })
    }

    pub fn match_ranges(&self, line: &str) -> Vec<(usize, usize)> {
        if self.query.is_empty() {
            return Vec::new();
        }
        if let Some(re) = &self.regex {
            return regex_match_ranges(re, line);
        }
        literal_match_ranges(line, &self.query, self.options.case_sensitive)
    }

    pub fn preview(&self, line: &str, replacement: &str) -> Vec<Segment> {
        if self.query.is_empty() {
            return vec![Segment::Same(line.to_string())];
        }
        if let Some(re) = &self.regex {
            return regex_preview(re, line, replacement, self.options.regex);
        }
        literal_preview(line, &self.query, replacement, self.options.case_sensitive)
    }
}

fn regex_match_ranges(re: &Regex, line: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while cursor <= line.len() {
        let Some(m) = re.find_at(line, cursor) else {
            break;
        };
        if m.start() == m.end() {
            if let Some(ch) = line[m.end()..].chars().next() {
                cursor = m.end() + ch.len_utf8();
                continue;
            } else {
                break;
            }
        }
        ranges.push((m.start(), m.end()));
        cursor = m.end();
    }
    ranges
}

fn literal_match_ranges(line: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while let Some((start, end)) = find(line, query, cursor, case_sensitive) {
        ranges.push((start, end));
        cursor = end;
    }
    ranges
}

fn regex_preview(re: &Regex, line: &str, replacement: &str, expand_captures: bool) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut cursor = 0;
    while cursor <= line.len() {
        let Some(caps) = re.captures_at(line, cursor) else {
            break;
        };
        let m = caps.get(0).unwrap();
        if m.start() == m.end() {
            if let Some(ch) = line[m.end()..].chars().next() {
                let next = m.end() + ch.len_utf8();
                segments.push(Segment::Same(line[cursor..next].to_string()));
                cursor = next;
                continue;
            } else {
                break;
            }
        }
        if cursor < m.start() {
            segments.push(Segment::Same(line[cursor..m.start()].to_string()));
        }
        segments.push(Segment::Removed(m.as_str().to_string()));
        let added = if expand_captures {
            let mut buf = String::new();
            caps.expand(replacement, &mut buf);
            buf
        } else {
            replacement.to_string()
        };
        if !added.is_empty() {
            segments.push(Segment::Added(added));
        }
        cursor = m.end();
    }
    if cursor < line.len() {
        segments.push(Segment::Same(line[cursor..].to_string()));
    }
    segments
}

fn literal_preview(
    line: &str,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut cursor = 0;
    while let Some((start, end)) = find(line, query, cursor, case_sensitive) {
        if cursor < start {
            segments.push(Segment::Same(line[cursor..start].to_string()));
        }
        segments.push(Segment::Removed(line[start..end].to_string()));
        if !replacement.is_empty() {
            segments.push(Segment::Added(replacement.to_string()));
        }
        cursor = end;
    }
    if cursor < line.len() {
        segments.push(Segment::Same(line[cursor..].to_string()));
    }
    segments
}

/// Byte ranges of all matches of `query` in a single `line`.
pub fn match_ranges(
    line: &str,
    query: &str,
    options: &ReplaceOptions,
) -> Result<Vec<(usize, usize)>, String> {
    Ok(CompiledQuery::new(query, options)?.match_ranges(line))
}

/// Replace every occurrence of `query` in `text`, with how many there were.
/// Like search, matches never span lines, so a query containing a line
/// break replaces nothing.
pub fn replace(
    text: &str,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
) -> (String, usize) {
    let options = ReplaceOptions {
        case_sensitive,
        ..Default::default()
    };
    replace_with_options(text, query, replacement, &options).unwrap_or_else(|_| (text.into(), 0))
}

/// Replace every occurrence of `query` in `text` using `options`.
pub fn replace_with_options(
    text: &str,
    query: &str,
    replacement: &str,
    options: &ReplaceOptions,
) -> Result<(String, usize), String> {
    replace_selective(text, query, replacement, options, &HashSet::new())
}

/// Replace occurrences of `query` in `text` line-by-line, skipping any match
/// whose `(1-based line_number, 0-based char column_start)` is in
/// `excluded_matches`.
pub fn replace_selective(
    text: &str,
    query: &str,
    replacement: &str,
    options: &ReplaceOptions,
    excluded_matches: &HashSet<(u32, u32)>,
) -> Result<(String, usize), String> {
    if query.is_empty() || query.contains(['\n', '\r']) {
        return Ok((text.to_string(), 0));
    }
    let compiled = if options.regex || options.whole_word {
        Some(compile_regex(query, options)?)
    } else {
        None
    };

    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut line_number: u32 = 1;
    let mut offset = 0;
    while offset < text.len() {
        let rest = &text[offset..];
        let (line_with_cr, ending_len) = match rest.find('\n') {
            Some(nl) => (&rest[..nl], 1),
            None => (rest, 0),
        };
        let (line, cr) = match line_with_cr.strip_suffix('\r') {
            Some(stripped) => (stripped, "\r"),
            None => (line_with_cr, ""),
        };
        let ending = if ending_len == 1 { "\n" } else { "" };

        if let Some(re) = &compiled {
            let mut cursor = 0;
            let mut prev_byte = 0;
            let mut prev_col = 0usize;
            while cursor <= line.len() {
                let Some(caps) = re.captures_at(line, cursor) else {
                    break;
                };
                let m = caps.get(0).unwrap();
                if m.start() == m.end() {
                    if let Some(ch) = line[m.end()..].chars().next() {
                        out.push_str(&line[cursor..m.end() + ch.len_utf8()]);
                        cursor = m.end() + ch.len_utf8();
                        continue;
                    } else {
                        break;
                    }
                }
                let col = prev_col + line[prev_byte..m.start()].chars().count();
                prev_byte = m.start();
                prev_col = col;
                out.push_str(&line[cursor..m.start()]);
                if excluded_matches.contains(&(line_number, col as u32)) {
                    out.push_str(m.as_str());
                } else {
                    if options.regex {
                        caps.expand(replacement, &mut out);
                    } else {
                        out.push_str(replacement);
                    }
                    count += 1;
                }
                cursor = m.end();
            }
            out.push_str(&line[cursor..]);
        } else {
            let mut cursor = 0;
            let mut prev_byte = 0;
            let mut prev_col = 0usize;
            while let Some((start, end)) = find(line, query, cursor, options.case_sensitive) {
                let col = prev_col + line[prev_byte..start].chars().count();
                prev_byte = start;
                prev_col = col;
                out.push_str(&line[cursor..start]);
                if excluded_matches.contains(&(line_number, col as u32)) {
                    out.push_str(&line[start..end]);
                } else {
                    out.push_str(replacement);
                    count += 1;
                }
                cursor = end;
            }
            out.push_str(&line[cursor..]);
        }
        out.push_str(cr);
        out.push_str(ending);
        offset += line_with_cr.len() + ending_len;
        line_number += 1;
    }
    Ok((out, count))
}

/// A line with each match shown removed and the replacement added.
pub fn preview(line: &str, query: &str, replacement: &str, case_sensitive: bool) -> Vec<Segment> {
    let options = ReplaceOptions {
        case_sensitive,
        ..Default::default()
    };
    preview_with_options(line, query, replacement, &options)
}

/// `preview` with full `ReplaceOptions` (case, whole-word, regex capture expansion).
pub fn preview_with_options(
    line: &str,
    query: &str,
    replacement: &str,
    options: &ReplaceOptions,
) -> Vec<Segment> {
    match CompiledQuery::new(query, options) {
        Ok(compiled) => compiled.preview(line, replacement),
        Err(_) => vec![Segment::Same(line.to_string())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Segment::*;

    #[test]
    fn replaces_every_occurrence_keeping_line_endings() {
        let text = "let Foo = foo()\r\nfoo.bar\n";
        assert_eq!(
            replace(text, "foo", "baz", false),
            ("let baz = baz()\r\nbaz.bar\n".to_string(), 3)
        );
        assert_eq!(
            replace(text, "foo", "baz", true),
            ("let Foo = baz()\r\nbaz.bar\n".to_string(), 2)
        );
    }

    #[test]
    fn empty_and_multiline_queries_replace_nothing() {
        assert_eq!(replace("abc", "", "x", false).1, 0);
        assert_eq!(replace("a\nb", "a\nb", "x", false).0, "a\nb");
    }

    #[test]
    fn replacement_can_contain_the_query() {
        assert_eq!(replace("aa", "a", "aa", true), ("aaaa".to_string(), 2));
    }

    #[test]
    fn non_ascii_matches_keep_their_own_text() {
        assert_eq!(
            replace("Größe und GRÖSSE", "größe", "x", false),
            ("x und GRÖSSE".to_string(), 1)
        );
        assert_eq!(
            preview("ÄÖ äö", "äö", "", false),
            vec![Removed("ÄÖ".into()), Same(" ".into()), Removed("äö".into())]
        );
    }

    #[test]
    fn preview_marks_removed_and_added() {
        assert_eq!(
            preview("x = Foo(foo)", "foo", "bar", false),
            vec![
                Same("x = ".into()),
                Removed("Foo".into()),
                Added("bar".into()),
                Same("(".into()),
                Removed("foo".into()),
                Added("bar".into()),
                Same(")".into()),
            ]
        );
        assert_eq!(
            preview("remove me", " me", "", true),
            vec![Same("remove".into()), Removed(" me".into())]
        );
    }

    #[test]
    fn whole_word_and_regex_replace_and_preview() {
        let ww = ReplaceOptions {
            case_sensitive: false,
            whole_word: true,
            regex: false,
        };
        assert_eq!(
            replace_with_options("foo foobar bar_foo (foo)", "foo", "baz", &ww).unwrap(),
            ("baz foobar bar_foo (baz)".to_string(), 2)
        );
        assert_eq!(
            match_ranges("foo foobar (foo)", "foo", &ww).unwrap(),
            vec![(0, 3), (12, 15)]
        );

        let rx = ReplaceOptions {
            case_sensitive: true,
            whole_word: false,
            regex: true,
        };
        assert_eq!(
            replace_with_options("let x1 = 10; let x2 = 20;", r"x(\d+)", "var_$1", &rx).unwrap(),
            ("let var_1 = 10; let var_2 = 20;".to_string(), 2)
        );
        assert_eq!(
            preview_with_options("x1 + x2", r"x(\d)", "v$1", &rx),
            vec![
                Removed("x1".into()),
                Added("v1".into()),
                Same(" + ".into()),
                Removed("x2".into()),
                Added("v2".into()),
            ]
        );
    }

    #[test]
    fn selective_replace_skips_excluded_matches() {
        let mut excluded = HashSet::new();
        excluded.insert((1, 0));
        excluded.insert((2, 4));
        let opts = ReplaceOptions::default();
        let (out, count) =
            replace_selective("foo foo\nbar foo\n", "foo", "baz", &opts, &excluded).unwrap();
        assert_eq!(out, "foo baz\nbar foo\n");
        assert_eq!(count, 1);
    }
}
