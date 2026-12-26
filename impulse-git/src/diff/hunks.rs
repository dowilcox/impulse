//! Shared diff hunk and line types plus libgit2 line-formatting helpers.

use git2::DiffLine as Git2Line;
use serde::{Deserialize, Serialize};

use crate::raw::lossy;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// A changed range within a diff line, in UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WordSpan {
    /// Inclusive.
    pub start: u32,
    /// Exclusive.
    pub end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// 1-based old-file line (context and removed lines).
    pub old_lineno: Option<u32>,
    /// 1-based new-file line (context and added lines).
    pub new_lineno: Option<u32>,
    /// Without the trailing newline.
    pub content: String,
    /// Word-diff ranges for changed lines (empty otherwise).
    pub spans: Vec<WordSpan>,
}

/// A run of changed lines plus the context around it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The `@@ ... @@` header, with any function context after it.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// A hunk's `@@ ... @@` header with its trailing newlines trimmed.
pub(crate) fn hunk_header(header: &[u8]) -> String {
    let mut text = lossy(header);
    while text.ends_with('\n') {
        text.pop();
    }
    text
}

/// A line's text without its newline (or CRLF), invalid UTF-8 replaced.
pub(crate) fn line_content(line: &Git2Line) -> String {
    let mut content = lossy(line.content());
    if content.ends_with('\n') {
        content.pop();
        if content.ends_with('\r') {
            content.pop();
        }
    }
    content
}
