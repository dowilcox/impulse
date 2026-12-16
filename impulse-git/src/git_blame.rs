//! Whole-file blame (the git CLI's porcelain format), and the "base" text an
//! editor diffs its buffer against (the index version).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use git2::{Oid, Repository};

use crate::operations::{git_with, Call};
use crate::plain_index::open_repo_with_index;
use crate::raw::{canonical_path, index_entry, stamp, unix_time, workdir, Stamp};
use crate::MAX_DIFF_CONTENT_SIZE;

/// Who last changed a line.
#[derive(Clone, Debug, PartialEq)]
pub struct BlameLine {
    pub sha: String,
    pub author: String,
    pub author_time: SystemTime,
    pub summary: String,
}

impl BlameLine {
    /// A line not committed yet (git reports the zero id).
    pub fn is_uncommitted(&self) -> bool {
        self.sha.chars().all(|c| c == '0')
    }
}

/// `git blame --porcelain` output by final line number.
pub fn parse_porcelain(text: &str) -> HashMap<usize, BlameLine> {
    #[derive(Clone)]
    struct CommitInfo {
        author: String,
        time: SystemTime,
        summary: String,
    }
    let empty = CommitInfo {
        author: String::new(),
        time: SystemTime::UNIX_EPOCH,
        summary: String::new(),
    };
    let mut commits: HashMap<String, CommitInfo> = HashMap::new();
    let mut result = HashMap::new();
    let mut current: Option<(String, usize)> = None;

    for raw_line in text.split('\n') {
        if raw_line.starts_with('\t') {
            // A content line ends the entry.
            if let Some((sha, line)) = current.take() {
                let info = commits.get(&sha).cloned().unwrap_or_else(|| empty.clone());
                result.insert(
                    line,
                    BlameLine {
                        sha,
                        author: info.author,
                        author_time: info.time,
                        summary: info.summary,
                    },
                );
            }
            continue;
        }
        let parts: Vec<&str> = raw_line.split(' ').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3
            && parts[0].len() >= 40
            && parts[0].chars().all(|c| c.is_ascii_hexdigit())
        {
            if let Ok(final_line) = parts[2].parse::<usize>() {
                commits
                    .entry(parts[0].to_string())
                    .or_insert_with(|| empty.clone());
                current = Some((parts[0].to_string(), final_line));
                continue;
            }
        }
        let Some((sha, _)) = &current else {
            continue;
        };
        let Some(info) = commits.get_mut(sha) else {
            continue;
        };
        if let Some(author) = raw_line.strip_prefix("author ") {
            info.author = author.to_string();
        } else if let Some(seconds) = raw_line.strip_prefix("author-time ") {
            if let Ok(seconds) = seconds.parse::<f64>() {
                info.time = unix_time(seconds);
            }
        } else if let Some(summary) = raw_line.strip_prefix("summary ") {
            info.summary = summary.to_string();
        }
    }
    result
}

/// Blame of the file as saved on disk, by line. Empty on failure
/// (untracked, binary).
pub fn blame(path: &str, root: &str) -> HashMap<usize, BlameLine> {
    match git_with(
        &["blame", "--porcelain", "--no-textconv", "--", path],
        root,
        Call {
            timeout: Duration::from_secs(30),
            ..Default::default()
        },
    ) {
        Ok(result) => parse_porcelain(&result.stdout),
        Err(_) => HashMap::new(),
    }
}

/// What the editor diffs its buffer against: the file's index version
/// (what's staged, or HEAD's when nothing is). "" for an untracked file
/// (every line is new); `None` when it isn't in a repository, is ignored, or
/// is binary.
pub fn base_content(absolute_path: &str) -> Option<String> {
    let canonical = canonical_path(absolute_path).unwrap_or_else(|| absolute_path.to_string());
    base_in(&open_repo_with_index(absolute_path).ok()?, &canonical, None)?.ok()
}

/// Which index version of a file `base_content` gave, to read it again only
/// when it's another one (`base_content_if_changed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseVersion {
    file: String,
    entry: Oid,
    index: PathBuf,
    written: Stamp,
}

/// `base_content`, unless the file's index entry is still the one `known`
/// tells of: then `None`. While the index wasn't written since, that takes
/// no reading of it (20 ms in a large repository). `known` is kept up for
/// the next time: empty for a file that isn't in the index, whose answer
/// ignore files change too.
pub fn base_content_if_changed(
    absolute_path: &str,
    known: &mut Option<BaseVersion>,
) -> Option<Option<String>> {
    let file = canonical_path(absolute_path).unwrap_or_else(|| absolute_path.to_string());
    let before = known.take().filter(|known| known.file == file);
    if let Some(before) = &before {
        if before.written.is_some() && stamp(&before.index) == before.written {
            *known = Some(before.clone());
            return None;
        }
    }
    let Ok(repo) = open_repo_with_index(absolute_path) else {
        return Some(None);
    };
    let index = repo.path().join("index");
    // Before it's read: written meanwhile, it's read again next time.
    let written = stamp(&index);
    let mut entry = None;
    let content = base_in(&repo, &file, Some((&mut entry, before.map(|b| b.entry))));
    *known = entry.map(|entry| BaseVersion {
        file,
        entry,
        index,
        written,
    });
    match content {
        Some(Err(Unchanged)) => None,
        content => Some(content.and_then(Result::ok)),
    }
}

/// The file's index entry is the one already known.
struct Unchanged;

/// `base_content` of the file at `canonical` in `repo`. With `version`, the
/// file's index entry goes in its first part, and one that's the second part
/// isn't read again.
fn base_in(
    repo: &Repository,
    canonical: &str,
    version: Option<(&mut Option<Oid>, Option<Oid>)>,
) -> Option<Result<String, Unchanged>> {
    let workdir = workdir(repo).ok()?;
    let prefix = if workdir.ends_with('/') {
        workdir
    } else {
        format!("{workdir}/")
    };
    let relative = canonical.strip_prefix(&prefix)?;

    let index = repo.index().ok()?;
    let Some(entry) = index_entry(&index, relative) else {
        // Not in the index: untracked (all new) unless ignored.
        if repo.is_path_ignored(relative).unwrap_or(false) {
            return None;
        }
        return Some(Ok(String::new()));
    };
    if let Some((found, known)) = version {
        *found = Some(entry.id);
        if known == Some(entry.id) {
            return Some(Err(Unchanged));
        }
    }
    let blob = repo.find_blob(entry.id).ok()?;
    if blob.is_binary() || blob.size() as u64 > MAX_DIFF_CONTENT_SIZE {
        return None;
    }
    String::from_utf8(blob.content().to_vec()).ok().map(Ok)
}
