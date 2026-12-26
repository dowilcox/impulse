//! Diffs in a scope (unstaged, staged, branch, commit, range, stash,
//! snapshot) for the review surface and hunk and line staging. The hunks the
//! UI shows and the patch text staging applies come from the same libgit2
//! diff, so hunk and line indices line up exactly (git's own diff can split
//! hunks differently because of its heuristics).

use std::collections::{HashMap, HashSet};

use git2::{
    Commit, Delta, Diff, DiffDelta, Index, IndexEntry, IndexTime, ObjectType, Oid, Patch,
    Repository, Tree, TreeWalkMode, TreeWalkResult,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hunks::{hunk_header, line_content, DiffHunk, DiffLine, DiffLineKind};
use crate::language::language_for_path;
use crate::left_out;
use crate::patch::BuildError;
use crate::path_validation::validate_rel_path_lexically;
use crate::plain_index;
use crate::raw::{head_tree, join_path, lossy, open_repo, with_repo, workdir};
use crate::snapshot::{line_stats, MAX_COUNTED_FILES};
use crate::types::{ChangeStatus, DiffScope, FileChange};
use crate::word_diff::assign_word_spans;
use crate::{
    GitError, MAX_DIFF_CONTENT_SIZE, MAX_DIFF_HUNKS, MAX_DIFF_LINE_LENGTH, MAX_DIFF_TOTAL_LINES,
};

/// Presentation options that also move hunk boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffOptions {
    pub context_lines: i32,
    pub ignore_whitespace: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        DiffOptions {
            context_lines: 3,
            ignore_whitespace: false,
        }
    }
}

/// One file's diff in a scope. `hunk_ids` parallels `hunks`: a hash of each
/// hunk's changes, to make sure a hunk the user acted on still exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: ChangeStatus,
    pub language: String,
    pub is_binary: bool,
    pub too_large: bool,
    pub truncated: bool,
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<DiffHunk>,
    pub hunk_ids: Vec<String>,
    /// The old side has no newline at the end of the file.
    pub old_missing_newline_at_end: bool,
    /// The new side has none.
    pub new_missing_newline_at_end: bool,
    /// For a diff whose content isn't all shown (binary, too large,
    /// truncated): what both sides are (their objects and sizes, or the
    /// file's size and modification time on disk), so a change past what's
    /// shown still tells. Empty otherwise.
    #[serde(skip)]
    pub content_id: String,
}

impl FileDiff {
    /// Why its hunks and lines can't be staged, unstaged or reverted on their
    /// own, only the whole file, when they can't.
    pub fn whole_file_only(&self) -> Option<&'static str> {
        if self.truncated {
            Some(TRUNCATED_DIFF_MESSAGE)
        } else if self.status == ChangeStatus::TypeChanged {
            Some(TYPE_CHANGED_MESSAGE)
        } else {
            None
        }
    }
}

/// Why a file whose diff was cut short (`FileDiff::truncated`) can't be
/// acted on by hunk or line.
const TRUNCATED_DIFF_MESSAGE: &str = "This file's diff is too long to show in full, so its hunks and lines can't be staged, unstaged or reverted on their own. Use the whole file instead.";

/// Why one whose type changed can't: part of a file is no symlink.
const TYPE_CHANGED_MESSAGE: &str = "This file was replaced by one of another type (a symlink, say), so its hunks and lines can't be staged, unstaged or reverted on their own. Use the whole file instead.";

/// Files changed in `scope`, with line counts (skipped above
/// `MAX_COUNTED_FILES`).
pub fn changed_files_in_scope(
    repo_path: &str,
    scope: &DiffScope,
) -> Result<Vec<FileChange>, GitError> {
    let repo = open_repo(repo_path)?;
    let mut diff = make_diff(&repo, scope, &[], &DiffOptions::default())?;
    find_similar(&mut diff, scope);
    let index = snapshot_index(&repo, scope);

    let count = diff.deltas().len();
    let stats = if count <= MAX_COUNTED_FILES {
        line_stats(&diff)
    } else {
        HashMap::new()
    };
    Ok(file_changes(&diff, index.as_ref())
        .into_iter()
        .map(|(_, mut change)| {
            if let Some(stat) = stats.get(&change.path) {
                change.added = (!stat.is_binary).then_some(stat.added);
                change.removed = (!stat.is_binary).then_some(stat.removed);
                change.is_binary = stat.is_binary;
            }
            change
        })
        .collect())
}

/// The changed files of `diff`, without line counts, each with its delta's
/// index. One whose type changed (a file that became a symlink) is two
/// deltas, deleted and added: one file here, `TypeChanged`, with no index.
fn file_changes(diff: &Diff, index: Option<&Index>) -> Vec<(Option<usize>, FileChange)> {
    let mut changes: Vec<(Option<usize>, FileChange)> = Vec::with_capacity(diff.deltas().len());
    let mut places: HashMap<String, usize> = HashMap::new();
    for (idx, delta) in diff.deltas().enumerate() {
        let Some(change) = file_change(&delta, index) else {
            continue;
        };
        if let Some((slot, listed)) = places.get(&change.path).map(|&at| &mut changes[at]) {
            if is_replaced(listed.status, change.status) {
                *listed = FileChange::new(change.path, ChangeStatus::TypeChanged);
                *slot = None;
                continue;
            }
        }
        places.insert(change.path.clone(), changes.len());
        changes.push((Some(idx), change));
    }
    changes
}

/// Whether two deltas of one path are a file gone and another in its place.
fn is_replaced(one: ChangeStatus, other: ChangeStatus) -> bool {
    let new = |status| matches!(status, ChangeStatus::Added | ChangeStatus::Untracked);
    (one == ChangeStatus::Deleted && new(other)) || (new(one) && other == ChangeStatus::Deleted)
}

/// `delta`'s file, without line counts.
fn file_change(delta: &DiffDelta, index: Option<&Index>) -> Option<FileChange> {
    let old_path = delta.old_file().path_bytes().map(lossy);
    let path = delta
        .new_file()
        .path_bytes()
        .map(lossy)
        .or_else(|| old_path.clone())?;
    let status = status_for_delta(delta, index);
    Some(FileChange {
        old_path: old_path.filter(|_| status == ChangeStatus::Renamed),
        is_binary: delta.flags().is_binary(),
        ..FileChange::new(path, status)
    })
}

/// What `diffs_in_scope` reports, in this order.
pub enum ScopeDiff {
    /// The changed files, as `changed_files_in_scope` lists them but without
    /// line counts (each file's diff has them).
    Files(Vec<FileChange>),
    /// The diff of the next file of the list.
    Diff(Box<Result<FileDiff, GitError>>),
}

/// Every changed file in `scope` with its diff, the same as
/// `changed_files_in_scope` and then `file_diff` for each, but from one open
/// repository and one diff: comparing the trees, the index and the working
/// tree again for each file takes seconds in a large repository. `report`
/// gets the file list first, then the diffs one at a time, and returns
/// whether to go on.
pub fn diffs_in_scope(
    repo_path: &str,
    scope: &DiffScope,
    options: &DiffOptions,
    mut report: impl FnMut(ScopeDiff) -> bool,
) -> Result<(), GitError> {
    let repo = open_repo(repo_path)?;
    let workdir = workdir(&repo)?;
    let mut diff = make_diff(&repo, scope, &[], options)?;
    let sizes = SideSizes::new(&diff);
    // A path can be listed twice: a file that became a symlink is deleted
    // and added, unless the old one turns out to have been renamed. Such a
    // file is diffed by itself.
    let mut listed = HashSet::new();
    let mut twice = HashSet::new();
    for path in diff
        .deltas()
        .filter_map(|d| Some(file_change(&d, None)?.path))
    {
        if let Some(path) = listed.replace(path) {
            twice.insert(path);
        }
    }
    find_similar(&mut diff, scope);
    let index = snapshot_index(&repo, scope);

    let (indices, changes): (Vec<_>, Vec<_>) = file_changes(&diff, index.as_ref())
        .into_iter()
        .map(|(index, change)| (index.filter(|_| !twice.contains(&change.path)), change))
        .unzip();
    if !report(ScopeDiff::Files(changes.clone())) {
        return Ok(());
    }
    for (change, delta_index) in changes.iter().zip(indices) {
        let file = scope_file_diff(
            &repo,
            &workdir,
            &diff,
            delta_index,
            &sizes,
            change,
            scope,
            options,
            index.as_ref(),
        );
        if !report(ScopeDiff::Diff(Box::new(file))) {
            return Ok(());
        }
    }
    Ok(())
}

/// One file's diff, taken from the whole scope's, where it's delta `index`,
/// or made by itself without one.
#[allow(clippy::too_many_arguments)]
fn scope_file_diff(
    repo: &Repository,
    workdir: &str,
    diff: &Diff,
    index: Option<usize>,
    sizes: &SideSizes,
    change: &FileChange,
    scope: &DiffScope,
    options: &DiffOptions,
    git_index: Option<&Index>,
) -> Result<FileDiff, GitError> {
    validate_rel_path_lexically(workdir, &change.path)?;
    let alone = || {
        let old_path = change.old_path.as_deref();
        file_diff_in(repo, workdir, &change.path, old_path, scope, options)
    };
    let Some((index, delta)) = index.and_then(|i| Some((i, diff.get_delta(i)?))) else {
        return alone();
    };
    // Looking for renames reads the size of a blob whose size wasn't known,
    // which a diff of this file by itself may not: where that could tell (in
    // what's too large to show, and in `content_id`), this file is diffed by
    // itself.
    let (old_size, new_size) = sizes.of(&delta);
    let (old_now, new_now) = (delta.old_file().size(), delta.new_file().size());
    let resized = (old_size, new_size) != (old_now, new_now);
    let largest = old_size.max(new_size).max(old_now).max(new_now);
    if resized && largest > MAX_DIFF_CONTENT_SIZE {
        return alone();
    }
    let file = delta_file_diff(diff, index, &delta, &change.path, workdir, git_index);
    if resized && !file.content_id.is_empty() {
        return alone();
    }
    Ok(file)
}

/// Each side's size before renames are looked for, by its path.
struct SideSizes {
    old: HashMap<Vec<u8>, u64>,
    new: HashMap<Vec<u8>, u64>,
}

impl SideSizes {
    fn new(diff: &Diff) -> Self {
        let mut sizes = SideSizes {
            old: HashMap::new(),
            new: HashMap::new(),
        };
        for delta in diff.deltas() {
            // An added file has no old side and a deleted one no new side,
            // though both name the path.
            if !matches!(delta.status(), Delta::Added | Delta::Untracked) {
                if let Some(path) = delta.old_file().path_bytes() {
                    sizes.old.insert(path.to_vec(), delta.old_file().size());
                }
            }
            if delta.status() != Delta::Deleted {
                if let Some(path) = delta.new_file().path_bytes() {
                    sizes.new.insert(path.to_vec(), delta.new_file().size());
                }
            }
        }
        sizes
    }

    /// The old and new side's, for a delta that may have become a rename.
    fn of(&self, delta: &DiffDelta) -> (u64, u64) {
        let size = |sizes: &HashMap<Vec<u8>, u64>, file: git2::DiffFile| {
            file.path_bytes()
                .and_then(|path| sizes.get(path))
                .copied()
                .unwrap_or_default()
        };
        (
            size(&self.old, delta.old_file()),
            size(&self.new, delta.new_file()),
        )
    }
}

/// The diff of one file in `scope`. `old_path` (renames) widens the pathspec
/// so the rename pairs up instead of showing as an add and a delete.
pub fn file_diff(
    repo_path: &str,
    path: &str,
    old_path: Option<&str>,
    scope: &DiffScope,
    options: &DiffOptions,
) -> Result<FileDiff, GitError> {
    let repo = open_repo(repo_path)?;
    let workdir = workdir(&repo)?;
    validate_rel_path_lexically(&workdir, path)?;
    file_diff_in(&repo, &workdir, path, old_path, scope, options)
}

/// `file_diff` in an open repository, for a path already checked.
fn file_diff_in(
    repo: &Repository,
    workdir: &str,
    path: &str,
    old_path: Option<&str>,
    scope: &DiffScope,
    options: &DiffOptions,
) -> Result<FileDiff, GitError> {
    let paths: Vec<&str> = std::iter::once(path).chain(old_path).collect();
    let mut diff = make_diff(repo, scope, &paths, options)?;
    find_similar(&mut diff, scope);
    let git_index = snapshot_index(repo, scope);

    if let Some((gone, new)) = find_replaced(&diff, path) {
        return Ok(replaced_file_diff(&diff, gone, new, path, workdir));
    }
    let Some((index, delta)) = find_delta(&diff, path, old_path) else {
        return Ok(FileDiff {
            path: path.into(),
            old_path: old_path.map(Into::into),
            status: ChangeStatus::Modified,
            language: language_for_path(&join_path(workdir, path)),
            is_binary: false,
            too_large: false,
            truncated: false,
            added: 0,
            removed: 0,
            hunks: Vec::new(),
            hunk_ids: Vec::new(),
            old_missing_newline_at_end: false,
            new_missing_newline_at_end: false,
            content_id: String::new(),
        });
    };
    Ok(delta_file_diff(
        &diff,
        index,
        &delta,
        path,
        workdir,
        git_index.as_ref(),
    ))
}

/// The two deltas of a path whose file was replaced by one of another type.
fn find_replaced(diff: &Diff, path: &str) -> Option<(usize, usize)> {
    let find = |is: &dyn Fn(ChangeStatus) -> bool| {
        let mut deltas = diff.deltas().enumerate();
        deltas.find_map(|(index, delta)| {
            let change = file_change(&delta, None)?;
            (change.path == path && is(change.status)).then_some((index, change.status))
        })
    };
    let (gone, deleted) = find(&|status| status == ChangeStatus::Deleted)?;
    let (new, _) = find(&|status| is_replaced(deleted, status))?;
    Some((gone, new))
}

/// The diff of a file whose type changed: all of the old one out, and all of
/// the new one in.
fn replaced_file_diff(diff: &Diff, gone: usize, new: usize, path: &str, workdir: &str) -> FileDiff {
    let side = |index| {
        let delta = diff.get_delta(index);
        delta.map(|delta| delta_file_diff(diff, index, &delta, path, workdir, None))
    };
    let (Some(gone), Some(mut file)) = (side(gone), side(new)) else {
        unreachable!("both were just found in the diff");
    };
    file.status = ChangeStatus::TypeChanged;
    file.is_binary |= gone.is_binary;
    file.too_large |= gone.too_large;
    file.truncated |= gone.truncated;
    file.added += gone.added;
    file.removed += gone.removed;
    file.hunks.splice(0..0, gone.hunks);
    file.hunk_ids.splice(0..0, gone.hunk_ids);
    if file.is_binary || file.too_large {
        // Neither side on its own.
        (file.added, file.removed) = (0, 0);
        file.hunks.clear();
        file.hunk_ids.clear();
    }
    file.old_missing_newline_at_end = gone.old_missing_newline_at_end;
    if !(gone.content_id.is_empty() && file.content_id.is_empty()) {
        file.content_id = format!("{} {}", gone.content_id, file.content_id);
    }
    file
}

/// Delta `index` of `diff` as the diff of `path`.
fn delta_file_diff(
    diff: &Diff,
    index: usize,
    delta: &DiffDelta,
    path: &str,
    workdir: &str,
    git_index: Option<&Index>,
) -> FileDiff {
    let language = language_for_path(&join_path(workdir, path));
    let mut file = extract_file_diff(diff, index, delta, path, language, git_index);
    if file.is_binary || file.too_large || file.truncated {
        file.content_id = content_id(delta, workdir);
    }
    file
}

/// Both sides of `delta`: each object and size, and for a side not hashed
/// (the working tree's), the file's size and modification time.
fn content_id(delta: &DiffDelta, workdir: &str) -> String {
    let side = |file: git2::DiffFile| {
        if !file.id().is_zero() {
            return format!("{}:{}", file.id(), file.size());
        }
        let on_disk = file
            .path_bytes()
            .map(|p| std::path::Path::new(workdir).join(lossy(p)))
            .and_then(|p| std::fs::symlink_metadata(p).ok());
        match on_disk {
            Some(meta) => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                format!("disk:{}:{modified}", meta.len())
            }
            None => "none".into(),
        }
    };
    format!("{}|{}", side(delta.old_file()), side(delta.new_file()))
}

/// Unified-diff text of one file in a stageable scope (`Unstaged` or
/// `Staged`), for `git apply`. `None` when the file has no changes.
pub fn patch_text(
    repo_path: &str,
    path: &str,
    old_path: Option<&str>,
    scope: &DiffScope,
    options: &DiffOptions,
) -> Result<Option<String>, PatchTextError> {
    let repo = open_repo(repo_path)?;
    let workdir = workdir(&repo)?;
    validate_rel_path_lexically(&workdir, path)?;
    let paths: Vec<&str> = std::iter::once(path).chain(old_path).collect();
    let mut diff = make_diff(&repo, scope, &paths, options)?;
    find_similar(&mut diff, scope);
    let Some((index, _)) = find_delta(&diff, path, old_path) else {
        return Ok(None);
    };
    let Ok(Some(mut patch)) = Patch::from_diff(&diff, index) else {
        return Ok(None);
    };
    let Ok(buffer) = patch.to_buf() else {
        return Ok(None);
    };
    // Strictly UTF-8: a lossy decode would turn other encodings' bytes into
    // U+FFFD, which a partial patch then writes into the index or file.
    match std::str::from_utf8(&buffer) {
        Ok(text) => Ok(Some(text.to_string())),
        Err(_) => Err(PatchTextError::Build(BuildError::NotUtf8)),
    }
}

/// Why `patch_text` failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchTextError {
    Git(GitError),
    Build(BuildError),
}

impl From<GitError> for PatchTextError {
    fn from(error: GitError) -> Self {
        PatchTextError::Git(error)
    }
}

impl std::fmt::Display for PatchTextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchTextError::Git(error) => error.fmt(f),
            PatchTextError::Build(error) => error.fmt(f),
        }
    }
}

/// A revision (branch, tag, id, `HEAD~2`, ...) as a full commit id.
pub fn resolve_commit(repo_path: &str, revision: &str) -> Option<String> {
    resolve_commits(repo_path, &[revision]).remove(revision)
}

/// `resolve_commit` for several revisions, opening the repository once.
/// Revisions that don't resolve are left out.
pub fn resolve_commits(repo_path: &str, revisions: &[&str]) -> HashMap<String, String> {
    with_repo(repo_path, |repo| {
        let mut ids = HashMap::new();
        for revision in revisions {
            if ids.contains_key(*revision) {
                continue;
            }
            if let Ok(commit) = peel_commit(repo, revision) {
                ids.insert(revision.to_string(), commit.id().to_string());
            }
        }
        ids
    })
    .unwrap_or_default()
}

/// Remote-tracking branches (`origin/main`) whose tip is `commit` (a full
/// id), in one pass over the refs. `<remote>/HEAD` aliases are left out.
pub fn remote_branches_at(commit: &str, repo_path: &str) -> Vec<String> {
    if commit.len() != 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Vec::new();
    }
    let Ok(wanted) = Oid::from_str(commit) else {
        return Vec::new();
    };
    with_repo(repo_path, |repo| {
        let Ok(references) = repo.references_glob("refs/remotes/*") else {
            return Vec::new();
        };
        let prefix = "refs/remotes/";
        references
            .flatten()
            .filter(|reference| {
                reference.kind() == Some(git2::ReferenceType::Direct)
                    && reference.target() == Some(wanted)
            })
            .map(|reference| lossy(reference.name_bytes()))
            .filter(|name| name.starts_with(prefix) && !name.ends_with("/HEAD"))
            .map(|name| name[prefix.len()..].to_string())
            .collect()
    })
    .unwrap_or_default()
}

/// The branch to compare against: the remote's HEAD (`origin/HEAD` to
/// `origin/main`), else a local `main`, `master`, `trunk` or `develop`.
pub fn default_base_branch(repo_path: &str) -> Option<String> {
    with_repo(repo_path, default_base_branch_in).ok().flatten()
}

pub(crate) fn default_base_branch_in(repo: &Repository) -> Option<String> {
    if let Ok(reference) = repo.find_reference("refs/remotes/origin/HEAD") {
        if let Some(target) = reference.symbolic_target_bytes() {
            let name = lossy(target);
            return Some(
                name.strip_prefix("refs/remotes/")
                    .map(str::to_string)
                    .unwrap_or(name),
            );
        }
    }
    ["main", "master", "trunk", "develop"]
        .into_iter()
        .find(|candidate| repo.find_branch(candidate, git2::BranchType::Local).is_ok())
        .map(str::to_string)
}

// MARK: Diff construction

/// A libgit2 diff for `scope`, limited to `pathspec` when it isn't empty.
pub(crate) fn make_diff<'r>(
    repo: &'r Repository,
    scope: &DiffScope,
    pathspec: &[&str],
    diff_options: &DiffOptions,
) -> Result<Diff<'r>, GitError> {
    let mut options = git2::DiffOptions::new();
    options
        .context_lines(diff_options.context_lines.max(0) as u32)
        .ignore_whitespace(diff_options.ignore_whitespace);
    if scope.includes_working_tree() {
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .show_untracked_content(true);
    }
    if !pathspec.is_empty() {
        options.disable_pathspec_match(true);
        for path in pathspec {
            options.pathspec(path);
        }
    }
    let with_working_tree = scope.includes_working_tree();
    if with_working_tree || matches!(scope, DiffScope::Staged) {
        plain_index::ensure(repo);
    }
    if with_working_tree {
        return left_out::diff(repo, &mut options, |options| {
            scope_diff(repo, scope, Some(options), pathspec, diff_options)
        });
    }
    scope_diff(repo, scope, Some(&mut options), pathspec, diff_options)
}

/// Pair renames in `diff`. Working-tree snapshot diffs compare `from_tree`
/// straight to disk so newly created or moved paths start as `Untracked`;
/// enabling `for_untracked` lets `git mv` (and plain moves) pair up.
fn find_similar(diff: &mut Diff, scope: &DiffScope) {
    if matches!(scope, DiffScope::Snapshot { to: None, .. }) {
        let mut options = git2::DiffFindOptions::new();
        options.renames(true).for_untracked(true);
        let _ = diff.find_similar(Some(&mut options));
    } else {
        let _ = diff.find_similar(None);
    }
}

/// The real git index for working-tree snapshot diffs, used to tell staged
/// additions (`Added`) apart from genuinely untracked files (`Untracked`).
fn snapshot_index(repo: &Repository, scope: &DiffScope) -> Option<Index> {
    matches!(scope, DiffScope::Snapshot { to: None, .. })
        .then(|| repo.index().ok())
        .flatten()
}

fn scope_diff<'r>(
    repo: &'r Repository,
    scope: &DiffScope,
    options: Option<&mut git2::DiffOptions>,
    pathspec: &[&str],
    diff_options: &DiffOptions,
) -> Result<Diff<'r>, GitError> {
    let diff = match scope {
        DiffScope::Uncommitted => {
            repo.diff_tree_to_workdir_with_index(head_tree(repo).as_ref(), options)
        }
        DiffScope::Unstaged => repo.diff_index_to_workdir(None, options),
        DiffScope::Staged => repo.diff_tree_to_index(head_tree(repo).as_ref(), None, options),
        DiffScope::Branch { base } => {
            let base_tree = merge_base_tree(repo, base)?;
            repo.diff_tree_to_workdir_with_index(Some(&base_tree), options)
        }
        DiffScope::Commit { sha } => {
            let commit = peel_commit(repo, sha)?;
            let new_tree = commit.tree()?;
            let parent_tree = if commit.parent_count() > 0 {
                commit.parent(0).ok().and_then(|parent| parent.tree().ok())
            } else {
                None
            };
            repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&new_tree), options)
        }
        DiffScope::Range { from, to } => {
            let from_tree = peel_commit(repo, from)?.tree()?;
            let to_tree = peel_commit(repo, to)?.tree()?;
            repo.diff_tree_to_tree(Some(&from_tree), Some(&to_tree), options)
        }
        DiffScope::Stash { index } => {
            let stash = peel_commit(repo, &format!("stash@{{{index}}}"))?;
            let stash_tree = stash.tree()?;
            let base = stash
                .parent(0)
                .map_err(|_| GitError::new("Stash has no base commit"))?;
            let base_tree = base.tree()?;
            // `--include-untracked` keeps the untracked files in a third
            // parent; without them, dropping a reviewed stash could lose
            // files never seen.
            match stash.parent(2).ok().filter(|_| stash.parent_count() >= 3) {
                Some(untracked) => {
                    let combined = combined_index(&stash_tree, &untracked.tree()?)?;
                    repo.diff_tree_to_index(Some(&base_tree), Some(&combined), options)
                }
                None => repo.diff_tree_to_tree(Some(&base_tree), Some(&stash_tree), options),
            }
        }
        DiffScope::Snapshot { from, to } => {
            let from_tree = peel_commit(repo, from)?.tree()?;
            match to {
                Some(to) => {
                    let to_tree = peel_commit(repo, to)?.tree()?;
                    repo.diff_tree_to_tree(Some(&from_tree), Some(&to_tree), options)
                }
                // Straight to the files: by way of the index, what the
                // snapshot holds but the index doesn't (an untracked file)
                // would count as deleted, and what differs from the index
                // only as it did then as changed.
                None => {
                    return snapshot_workdir_diff(repo, &from_tree, options, pathspec, diff_options)
                }
            }
        }
    };
    Ok(diff?)
}

/// Diff `from_tree` against the working tree, also merging in any paths that
/// were force-added (`git add -f`) into the real index since `from_tree`
/// (which `diff_tree_to_workdir` would otherwise skip as `.gitignore`d).
fn snapshot_workdir_diff<'r>(
    repo: &'r Repository,
    from_tree: &Tree<'r>,
    options: Option<&mut git2::DiffOptions>,
    pathspec: &[&str],
    diff_options: &DiffOptions,
) -> Result<Diff<'r>, GitError> {
    let diff = repo.diff_tree_to_workdir(Some(from_tree), options)?;
    let Ok(index) = repo.index() else {
        return Ok(diff);
    };
    let mut idx_opts = git2::DiffOptions::new();
    if !pathspec.is_empty() {
        idx_opts.disable_pathspec_match(true);
        for path in pathspec {
            idx_opts.pathspec(path);
        }
    }
    let Ok(idx_diff) = repo.diff_tree_to_index(Some(from_tree), Some(&index), Some(&mut idx_opts))
    else {
        return Ok(diff);
    };
    let in_diff: HashSet<Vec<u8>> = diff
        .deltas()
        .filter_map(|d| d.new_file().path_bytes().map(|p| p.to_vec()))
        .collect();
    let skip_flag = git2::IndexEntryExtendedFlag::SKIP_WORKTREE.bits();
    let mut missing: Vec<Vec<u8>> = Vec::new();
    for delta in idx_diff.deltas() {
        if delta.status() != Delta::Added {
            continue;
        }
        let Some(path) = delta.new_file().path_bytes() else {
            continue;
        };
        if in_diff.contains(path) {
            continue;
        }
        let skipped = std::str::from_utf8(path)
            .ok()
            .and_then(|p| crate::raw::index_entry(&index, p))
            .is_some_and(|e| e.flags_extended & skip_flag != 0);
        if !skipped {
            missing.push(path.to_vec());
        }
    }
    if !missing.is_empty() {
        let mut extra_opts = git2::DiffOptions::new();
        extra_opts
            .context_lines(diff_options.context_lines.max(0) as u32)
            .ignore_whitespace(diff_options.ignore_whitespace)
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .show_untracked_content(true)
            .disable_pathspec_match(true);
        for path in &missing {
            extra_opts.pathspec(path.as_slice());
        }
        let mut extra =
            repo.diff_tree_to_workdir_with_index(Some(from_tree), Some(&mut extra_opts))?;
        // Merge `diff` onto `extra` (not the other way around): when a
        // force-added file is unmodified on disk, libgit2 leaves `extra`'s
        // `new_src` as the index, and `git_diff_merge` copies `from->new_src`
        // onto `onto->new_src`. Merging `diff` (whose `new_src` is the
        // working tree) last preserves working-tree reads for untracked files.
        extra.merge(&diff)?;
        return Ok(extra);
    }
    Ok(diff)
}

/// An in-memory index holding `tree`'s files plus `extra`'s.
fn combined_index(tree: &Tree, extra: &Tree) -> Result<Index, GitError> {
    let mut index = Index::new()?;
    index.read_tree(tree)?;
    let mut failure = None;
    extra.walk(TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(ObjectType::Blob) {
            return TreeWalkResult::Ok;
        }
        let mut path = root.as_bytes().to_vec();
        path.extend_from_slice(entry.name_bytes());
        let added = index.add(&IndexEntry {
            ctime: IndexTime::new(0, 0),
            mtime: IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: entry.filemode() as u32,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: entry.id(),
            flags: 0,
            flags_extended: 0,
            path,
        });
        match added {
            Ok(()) => TreeWalkResult::Ok,
            Err(error) => {
                failure = Some(error);
                TreeWalkResult::Abort
            }
        }
    })?;
    match failure {
        Some(error) => Err(error.into()),
        None => Ok(index),
    }
}

pub(crate) fn peel_commit<'r>(
    repo: &'r Repository,
    revision: &str,
) -> Result<Commit<'r>, GitError> {
    let object = repo
        .revparse_single(revision)
        .map_err(|_| GitError(format!("Unknown revision '{revision}'")))?;
    object
        .peel_to_commit()
        .map_err(|_| GitError(format!("'{revision}' is not a commit")))
}

/// The tree of merge-base(base, HEAD).
fn merge_base_tree<'r>(repo: &'r Repository, base: &str) -> Result<Tree<'r>, GitError> {
    let base_commit = peel_commit(repo, base)?;
    let head_commit = peel_commit(repo, "HEAD")?;
    let merge_base = repo
        .merge_base(base_commit.id(), head_commit.id())
        .map_err(|_| GitError(format!("No common ancestor with '{base}'")))?;
    Ok(repo.find_commit(merge_base)?.tree()?)
}

// MARK: Extraction

/// The delta of `path`: the one that ends up there, else one that started
/// there or at `old_path` (a copy's source can have changed too, and comes
/// before the copy when its name sorts first).
fn find_delta<'d>(
    diff: &'d Diff,
    path: &str,
    old_path: Option<&str>,
) -> Option<(usize, DiffDelta<'d>)> {
    let is = |file: git2::DiffFile, path: Option<&str>| {
        path.is_some() && file.path_bytes().map(lossy).as_deref() == path
    };
    let find = |matches: &dyn Fn(&DiffDelta) -> bool| {
        diff.deltas()
            .enumerate()
            .find(|(_, delta)| matches(delta))
            .map(|(index, _)| index)
    };
    let index = find(&|delta| is(delta.new_file(), Some(path))).or_else(|| {
        find(&|delta| is(delta.old_file(), Some(path)) || is(delta.old_file(), old_path))
    })?;
    Some((index, diff.get_delta(index)?))
}

pub(crate) fn change_status(status: Delta) -> ChangeStatus {
    match status {
        Delta::Added => ChangeStatus::Added,
        Delta::Deleted => ChangeStatus::Deleted,
        Delta::Renamed | Delta::Copied => ChangeStatus::Renamed,
        Delta::Typechange => ChangeStatus::TypeChanged,
        Delta::Untracked => ChangeStatus::Untracked,
        Delta::Conflicted => ChangeStatus::Conflicted,
        _ => ChangeStatus::Modified,
    }
}

fn status_for_delta(delta: &DiffDelta, index: Option<&Index>) -> ChangeStatus {
    let status = change_status(delta.status());
    if status == ChangeStatus::Untracked {
        if let Some(index) = index {
            let tracked = delta
                .new_file()
                .path_bytes()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .is_some_and(|path| crate::raw::index_entry(index, path).is_some());
            if tracked {
                return ChangeStatus::Added;
            }
        }
    }
    status
}

fn extract_file_diff(
    diff: &Diff,
    index: usize,
    delta: &DiffDelta,
    path: &str,
    language: String,
    git_index: Option<&Index>,
) -> FileDiff {
    let status = status_for_delta(delta, git_index);
    let old_path = if status == ChangeStatus::Renamed {
        delta.old_file().path_bytes().map(lossy)
    } else {
        None
    };
    let blank = |is_binary: bool, too_large: bool| FileDiff {
        path: path.into(),
        old_path: old_path.clone(),
        status,
        language: language.clone(),
        is_binary,
        too_large,
        truncated: false,
        added: 0,
        removed: 0,
        hunks: Vec::new(),
        hunk_ids: Vec::new(),
        old_missing_newline_at_end: false,
        new_missing_newline_at_end: false,
        content_id: String::new(),
    };

    if delta.flags().is_binary() {
        return blank(true, false);
    }
    if delta.new_file().size() > MAX_DIFF_CONTENT_SIZE
        || delta.old_file().size() > MAX_DIFF_CONTENT_SIZE
    {
        return blank(false, true);
    }
    let Ok(Some(patch)) = Patch::from_diff(diff, index) else {
        return blank(true, false);
    };
    if patch.delta().flags().is_binary() {
        return blank(true, false);
    }

    let mut hunks = Vec::new();
    let mut hunk_ids = Vec::new();
    let mut added = 0;
    let mut removed = 0;
    let mut total_lines = 0;
    let mut truncated = false;
    let mut old_missing_newline = false;
    let mut new_missing_newline = false;

    for hunk_index in 0..patch.num_hunks() {
        if hunks.len() >= MAX_DIFF_HUNKS || total_lines >= MAX_DIFF_TOTAL_LINES {
            truncated = true;
            break;
        }
        let Ok((raw_hunk, lines_in_hunk)) = patch.hunk(hunk_index) else {
            break;
        };
        let mut lines = Vec::new();
        for line_index in 0..lines_in_hunk {
            let Ok(raw_line) = patch.line_in_hunk(hunk_index, line_index) else {
                continue;
            };
            // "\ No newline at end of file" markers are attributes of the
            // line before them, not lines of their own (as in the patch
            // text).
            let kind = match raw_line.origin() {
                '=' => {
                    old_missing_newline = true;
                    new_missing_newline = true;
                    continue;
                }
                // The old side lacked a final newline; the new side adds one.
                '>' => {
                    old_missing_newline = true;
                    continue;
                }
                // The new side lacks a final newline.
                '<' => {
                    new_missing_newline = true;
                    continue;
                }
                '+' => DiffLineKind::Added,
                '-' => DiffLineKind::Removed,
                _ => DiffLineKind::Context,
            };
            let content = line_content(&raw_line);
            if content.len() > MAX_DIFF_LINE_LENGTH {
                return blank(false, true);
            }
            match kind {
                DiffLineKind::Added => added += 1,
                DiffLineKind::Removed => removed += 1,
                DiffLineKind::Context => {}
            }
            lines.push(DiffLine {
                kind,
                old_lineno: raw_line.old_lineno(),
                new_lineno: raw_line.new_lineno(),
                content,
                spans: Vec::new(),
            });
            total_lines += 1;
            if total_lines >= MAX_DIFF_TOTAL_LINES {
                truncated = true;
            }
        }
        assign_word_spans(&mut lines);
        let hunk = DiffHunk {
            old_start: raw_hunk.old_start(),
            old_lines: raw_hunk.old_lines(),
            new_start: raw_hunk.new_start(),
            new_lines: raw_hunk.new_lines(),
            header: hunk_header(raw_hunk.header()),
            lines,
        };
        hunk_ids.push(hunk_identity(&hunk));
        hunks.push(hunk);
        if truncated {
            break;
        }
    }

    FileDiff {
        path: path.into(),
        old_path,
        status,
        language,
        is_binary: false,
        too_large: false,
        truncated,
        added,
        removed,
        hunks,
        hunk_ids,
        old_missing_newline_at_end: old_missing_newline,
        new_missing_newline_at_end: new_missing_newline,
        content_id: String::new(),
    }
}

/// A hunk's stable identity: its changed lines, not its position (which
/// shifts when hunks above it are staged).
pub fn hunk_identity(hunk: &DiffHunk) -> String {
    change_identity(std::slice::from_ref(hunk))
}

/// The same identity over every changed line of `hunks`, however they're
/// grouped (more context merges neighboring hunks).
pub fn change_identity(hunks: &[DiffHunk]) -> String {
    let mut hasher = Sha256::new();
    for line in hunks.iter().flat_map(|h| &h.lines) {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        hasher.update(if line.kind == DiffLineKind::Added {
            b"+"
        } else {
            b"-"
        });
        hasher.update(line.content.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
