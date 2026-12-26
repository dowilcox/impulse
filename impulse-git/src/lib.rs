//! Impulse's git layer: libgit2 reads, git CLI writes, safety snapshots, and
//! parallel repository search.
//!
//! Reads (status, diffs and hunks with word-level spans, blame, refs) go
//! through libgit2, built from the `git2` crate's vendored libgit2 1.9 with no
//! HTTPS or SSH transport and so no OpenSSL. Writes (stage, commit, branches,
//! stash, fetch, pull, push, worktrees, conflict resolution) run the user's
//! `git`, so they behave exactly as in a terminal: hooks run, commits are
//! signed per config, filters apply, credential helpers and SSH agents work.
//! Destructive writes take a safety snapshot under `refs/impulse/` first so
//! they can be undone (`safety`).

pub mod diff;
pub mod index;
pub mod path_validation;
pub mod read;
pub mod types;
pub mod write;

pub use diff::{buffer_diff, hunks, language, patch, scoped_diff, word_diff};
pub use index::{file_index, search, watcher};
pub use read::{
    branches, git_blame, history_query, ignored, log, reader, repo_cache, snapshot, status,
};
pub(crate) use read::{left_out, plain_index, raw};
pub use write::{change_move, cli, landing, operation_abort, operations, process, safety};

pub use branches::{
    branch_for_path, branches_for_path, common_git_directory, git_directory, repo_root,
};
pub use cli::{CliError, CliOutput, ErrorKind};
pub use git_blame::{base_content, base_content_if_changed, BaseVersion, BlameLine};
pub use history_query::HistoryQuery;
pub use hunks::{DiffHunk, DiffLine, DiffLineKind, WordSpan};
pub use operations::{GitResult, OperationError};
pub use raw::idle_handle_count;
pub use reader::{RepoReader, RepoStatus};
pub use safety::SafetySnapshot;
pub use scoped_diff::{DiffOptions, FileDiff};
pub use snapshot::{snapshot, RepoSnapshot};
pub use status::{all_statuses, status_for_directory};
pub use types::{ChangeStatus, DiffScope, FileChange, RepoOperation};
pub use watcher::RepoWatcher;

/// Largest file or blob (bytes) whose contents are diffed.
pub const MAX_DIFF_CONTENT_SIZE: u64 = 1_048_576;
/// Longest single line (bytes) before a file counts as too complex to diff
/// inline.
pub const MAX_DIFF_LINE_LENGTH: usize = 20_000;
/// Hunks shown per file before the diff is marked truncated.
pub const MAX_DIFF_HUNKS: usize = 1_500;
/// Diff lines shown per file before the diff is marked truncated.
pub const MAX_DIFF_TOTAL_LINES: usize = 30_000;
/// Intra-line word diffs are skipped when the old and new line together are
/// longer than this (UTF-16 code units).
pub const MAX_WORD_DIFF_LINE_LEN: usize = 2_000;

/// A libgit2 read that failed, with git's own message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitError(pub String);

impl GitError {
    pub fn new(message: impl Into<String>) -> Self {
        GitError(message.into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

impl From<git2::Error> for GitError {
    fn from(error: git2::Error) -> Self {
        GitError(error.message().to_string())
    }
}
