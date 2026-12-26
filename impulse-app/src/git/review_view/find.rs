//! In-diff Find (`⌘F` / `Ctrl+F`, `F3` / `⇧F3`) for `ReviewView`, backed by
//! the shared `FindBar` (no replace row) and `impulse_kit::project_replace`.

use std::ops::Range;

use gpui_kit::{App, Context, Window};
use impulse_kit::project_replace::{match_ranges, ReplaceOptions};
use impulse_kit::terminal_find::TerminalFindQuery;
use impulse_terminal::SearchStats;

use super::{ReviewView, Row};
use crate::editor::find_bar::{ChromeTheme, FindBar, FindHost};

/// Maximum matches recorded in a single Review Find pass.
const MAX_MATCHES: usize = 10_000;

/// One match inside a loaded diff line (byte offsets into `DiffLine::content`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DiffMatch {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

impl FindHost for ReviewView {
    fn find_bar_mut(&mut self) -> Option<&mut FindBar> {
        self.find.as_mut()
    }

    fn find_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.run_find(true, cx);
    }

    fn find_step(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.step_find(forward, cx);
    }

    fn find_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_find(window, cx);
    }
}

fn replace_options(query: &TerminalFindQuery) -> ReplaceOptions {
    ReplaceOptions {
        case_sensitive: query.case_sensitive,
        whole_word: query.whole_word,
        regex: query.regex,
    }
}

/// Pure helper scanning loaded diff lines `(file, hunk, line, content)` for
/// `query`. Returns `(matches, capped, invalid)`.
pub(super) fn scan_lines<'a>(
    lines: impl IntoIterator<Item = (usize, usize, usize, &'a str)>,
    query: &TerminalFindQuery,
) -> (Vec<DiffMatch>, bool, bool) {
    if query.text.is_empty() {
        return (Vec::new(), false, false);
    }
    let opts = replace_options(query);
    // Validate once up front so empty diffs still report invalid regex.
    if match_ranges("", &query.text, &opts).is_err() {
        return (Vec::new(), false, true);
    }
    let mut matches = Vec::new();
    let mut capped = false;
    for (file, hunk, line, content) in lines {
        let Ok(ranges) = match_ranges(content, &query.text, &opts) else {
            return (Vec::new(), false, true);
        };
        for (start, end) in ranges {
            if matches.len() >= MAX_MATCHES {
                capped = true;
                return (matches, capped, false);
            }
            matches.push(DiffMatch {
                file,
                hunk,
                line,
                start,
                end,
            });
        }
    }
    (matches, capped, false)
}

impl ReviewView {
    /// Open or focus the Find bar; close it if its input already has focus.
    pub fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .find
            .as_ref()
            .is_some_and(|f| f.field_focused(window, cx))
        {
            return self.close_find(window, cx);
        }
        self.open_find(window, cx);
    }

    /// Open (or focus and select) the Find bar.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chrome) = cx.try_global::<ChromeTheme>().cloned() else {
            return;
        };
        let opened = self.find.is_none();
        if opened {
            let find = FindBar::new(
                &chrome.theme,
                "Find in diff",
                self.last_find.clone(),
                false,
                window,
                cx,
            );
            self.find = Some(find);
        }
        if let Some(find) = self.find.as_ref() {
            if opened {
                find.focus(window, cx);
            } else {
                find.focus_selected(window, cx);
            }
        }
        self.run_find(true, cx);
    }

    /// Set a find query directly (snapshot `review-find=`).
    #[cfg(debug_assertions)]
    pub(super) fn debug_find(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(window, cx);
        if let Some(find) = self.find.as_mut() {
            find.set_query_text(query, cx);
        }
        self.run_find(true, cx);
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            self.last_find = find.query;
        }
        self.find_matches.clear();
        self.find_current = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Re-scan loaded diffs against the active `FindBar` query.
    pub(super) fn run_find(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(query) = self.find.as_ref().map(|f| f.query.clone()) else {
            self.find_matches.clear();
            self.find_current = None;
            return;
        };
        self.last_find = query.clone();
        let (matches, capped, invalid) = scan_lines(
            self.files.iter().enumerate().flat_map(|(f, file)| {
                file.diff.iter().flat_map(move |diff| {
                    diff.hunks.iter().enumerate().flat_map(move |(h, hunk)| {
                        hunk.lines
                            .iter()
                            .enumerate()
                            .map(move |(l, line)| (f, h, l, line.content.as_str()))
                    })
                })
            }),
            &query,
        );
        self.find_matches = matches;
        self.find_current = if self.find_matches.is_empty() {
            None
        } else {
            Some(
                self.find_current
                    .unwrap_or(0)
                    .min(self.find_matches.len() - 1),
            )
        };
        if let Some(find) = self.find.as_mut() {
            find.stats = SearchStats {
                total: self.find_matches.len(),
                current: self.find_current.map_or(0, |i| i + 1),
                capped,
                invalid,
            };
        }
        if reveal {
            if let Some(idx) = self.find_current {
                self.reveal_find_match(idx);
            }
        }
        cx.notify();
    }

    /// Step to the next or previous match (wrapping around).
    pub(super) fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.find_matches.is_empty() {
            return;
        }
        let len = self.find_matches.len();
        let next = match self.find_current {
            Some(i) if forward => (i + 1) % len,
            Some(0) => len - 1,
            Some(i) => i - 1,
            None => 0,
        };
        self.find_current = Some(next);
        if let Some(find) = self.find.as_mut() {
            find.stats.current = next + 1;
        }
        self.reveal_find_match(next);
        cx.notify();
    }

    /// Unfold the match's file if collapsed and scroll `self.list` to its row.
    fn reveal_find_match(&mut self, idx: usize) {
        let Some(m) = self.find_matches.get(idx).cloned() else {
            return;
        };
        if let Some(file) = self.files.get_mut(m.file) {
            if !file.expanded {
                file.expanded = true;
                self.rebuild_rows();
            }
        }
        self.focused = Some((m.file, m.hunk));
        if let Some(row) = self.rows.iter().position(|r| match r {
            Row::Line(f, h, l) => *f == m.file && *h == m.hunk && *l == m.line,
            Row::Split(f, h, old, new) => {
                *f == m.file && *h == m.hunk && (*old == Some(m.line) || *new == Some(m.line))
            }
            _ => false,
        }) {
            self.list.scroll_to_reveal_item(row);
        }
    }

    /// Match byte spans on `(file, hunk, line)` as `(byte_range, is_current)`.
    pub(super) fn find_spans_for(
        &self,
        file: usize,
        hunk: usize,
        line: usize,
    ) -> Vec<(Range<usize>, bool)> {
        if self.find_matches.is_empty() {
            return Vec::new();
        }
        let key = (file, hunk, line);
        let start = self
            .find_matches
            .partition_point(|m| (m.file, m.hunk, m.line) < key);
        let mut spans = Vec::new();
        for (offset, m) in self.find_matches[start..].iter().enumerate() {
            if (m.file, m.hunk, m.line) != key {
                break;
            }
            let is_current = self.find_current == Some(start + offset);
            spans.push((m.start..m.end, is_current));
        }
        spans
    }

    pub(super) fn retheme_find(&self, theme: &impulse_kit::theme::ResolvedTheme, cx: &mut App) {
        if let Some(find) = &self.find {
            find.set_colors(
                crate::terminal::command_editor::EditorColors::new(theme),
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_diff_lines_with_case_word_and_regex() {
        let lines = vec![
            (0, 0, 0, "let forecast = 1;"),
            (0, 0, 1, "let forecastCache = FORECAST;"),
        ];
        // Case-insensitive literal
        let q = TerminalFindQuery {
            text: "forecast".into(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
        };
        let (hits, capped, invalid) = scan_lines(lines.clone(), &q);
        assert!(!capped && !invalid);
        assert_eq!(hits.len(), 3);
        assert_eq!((hits[0].start, hits[0].end), (4, 12));

        // Whole word excludes forecastCache
        let q_ww = TerminalFindQuery {
            whole_word: true,
            ..q.clone()
        };
        let (hits, _, invalid) = scan_lines(lines.clone(), &q_ww);
        assert!(!invalid);
        assert_eq!(hits.len(), 2);

        // Invalid regex reports invalid=true
        let q_bad = TerminalFindQuery {
            text: "[broken".into(),
            regex: true,
            ..q
        };
        let (hits, _, invalid) = scan_lines(lines, &q_bad);
        assert!(invalid);
        assert!(hits.is_empty());
    }
}
