//! A project's files for quick open, honoring .gitignore (the Swift
//! `FileIndex`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::branches::repo_root;
use crate::cli::{self, RunOptions};
use crate::search::walk;

pub const DEFAULT_LIMIT: usize = 200_000;

/// Paths of files under `root`, relative to it: at most `limit`. Inside a
/// git repository git lists them (`ls-files`: tracked and untracked, not
/// ignored), which is fast even for large trees; elsewhere the folder is
/// walked with project search's ignore rules, and the paths come sorted.
/// Unless `trusted`, git runs nothing the repository's configuration names
/// (`cli::restricted_environment`); when that can't be made sure of, the
/// folder is walked instead.
pub fn files(root: &str, limit: usize, trusted: bool) -> Vec<String> {
    if repo_root(root).is_some() {
        let arguments = [
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ];
        if let Some(listed) = list(root, &arguments, limit, trusted) {
            return listed;
        }
    }

    let base = crate::raw::canonical_path(root).unwrap_or_else(|| root.to_string());
    let prefix = if base.ends_with('/') {
        base
    } else {
        format!("{base}/")
    };
    let mut paths = Vec::new();
    walk(root, &mut |path, _, is_directory| {
        if paths.len() >= limit {
            return false;
        }
        if !is_directory {
            if let Some(relative) = path.strip_prefix(&prefix) {
                paths.push(relative.to_string());
            }
        }
        true
    });
    paths.sort();
    paths
}

/// The files under `root` git tracks, relative to it: at most `limit`. They
/// come from the index, without a look at the folders, so a project of 50,000
/// files is listed in some 20 ms where `files` takes over a second: what
/// quick open has to show until then. None outside a repository.
pub fn tracked_files(root: &str, limit: usize, trusted: bool) -> Option<Vec<String>> {
    repo_root(root)?;
    list(root, &["ls-files", "--cached", "-z"], limit, trusted)
}

/// The paths an `ls-files` in `root` prints, each once.
fn list(root: &str, arguments: &[&str], limit: usize, trusted: bool) -> Option<Vec<String>> {
    let environment = if trusted {
        HashMap::new()
    } else {
        cli::restricted_environment(root, &HashMap::new())?
    };
    let listed = cli::run(
        arguments,
        root,
        RunOptions {
            environment: Some(&environment),
            timeout: Some(Duration::from_secs(15)),
            ..Default::default()
        },
    )
    .ok()?;
    // ls-files lists a file twice while it has unresolved conflicts.
    let mut seen = HashSet::new();
    Some(
        listed
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty() && seen.insert(*entry))
            .take(limit)
            .map(str::to_string)
            .collect(),
    )
}
