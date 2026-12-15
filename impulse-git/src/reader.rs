//! What a repository's state is refreshed with: `snapshot` and
//! `all_statuses` together, from one walk of the working tree on a
//! repository kept open between refreshes. Walking it, and reading the index
//! and the repository's configuration again, is most of what either costs in
//! a large repository.
//!
//! The two ask for different things: the snapshot lists every file of an
//! untracked folder and pairs up staged renames, while the file tree's
//! letters have an untracked folder as one entry, ignored files, and a
//! rename as a deletion and an addition. The walk is the second's, with
//! renames paired: each rename is split again for the letters, and the
//! untracked folders alone are walked once more for the snapshot's list.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use git2::{Repository, Status, StatusOptions, StatusShow};

use crate::raw::{canonical_path, lexically_normalized, lossy, open_repo, workdir};
use crate::snapshot::{snapshot_of, RepoSnapshot, StatusSections};
use crate::status::{by_folder, status_code};

/// A kept handle is opened again after this long whatever its files say:
/// its configuration can include files `Stamp`s don't cover.
const HANDLE_LIFETIME: Duration = Duration::from_secs(60);

/// A repository's snapshot (with line counts) and status letters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    /// As `snapshot(root, true)`.
    pub snapshot: Option<RepoSnapshot>,
    /// As `all_statuses(root, false)`, empty where that has none.
    pub statuses: HashMap<String, HashMap<String, String>>,
}

/// Reads one repository's `RepoStatus`, again and again.
pub struct RepoReader {
    root: String,
    kept: Option<Kept>,
}

struct Kept {
    repo: Repository,
    opened: Instant,
    stamps: Vec<(PathBuf, Stamp)>,
}

/// Which file a path is and when it was last written; `None` for none.
type Stamp = Option<(u64, SystemTime, u64)>;

fn stamp(path: &PathBuf) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let id = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let id = 0;
    // A folder's time changes with every file written in it: only which
    // folder it is counts.
    if meta.is_dir() {
        return Some((id, SystemTime::UNIX_EPOCH, 0));
    }
    Some((id, meta.modified().ok()?, meta.len()))
}

impl Kept {
    /// libgit2 notices by itself when the index, a ref, a pack or an ignore
    /// file changed, but reads the configuration once: the repository is
    /// opened again when one of its files changed, or the git folder was
    /// replaced.
    fn new(repo: Repository) -> Self {
        let mut paths = vec![
            repo.path().to_path_buf(),
            repo.commondir().join("config"),
            repo.path().join("config.worktree"),
        ];
        paths.extend(git2::Config::find_global());
        paths.extend(git2::Config::find_xdg());
        paths.extend(git2::Config::find_system());
        // Where they'd be, for one that's made later.
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            paths.push(home.join(".gitconfig"));
            paths.push(home.join(".config/git/config"));
        }
        Kept {
            stamps: paths.into_iter().map(|p| (p.clone(), stamp(&p))).collect(),
            opened: Instant::now(),
            repo,
        }
    }

    fn is_current(&self) -> bool {
        self.opened.elapsed() < HANDLE_LIFETIME
            && self.stamps.iter().all(|(path, was)| stamp(path) == *was)
    }
}

impl RepoReader {
    /// For the repository `root` is in.
    pub fn new(root: impl Into<String>) -> Self {
        RepoReader {
            root: root.into(),
            kept: None,
        }
    }

    pub fn read(&mut self) -> RepoStatus {
        let kept = match self.kept.take().filter(Kept::is_current) {
            Some(kept) => self.kept.insert(kept),
            None => {
                let path =
                    canonical_path(&self.root).unwrap_or_else(|| lexically_normalized(&self.root));
                let Ok(repo) = open_repo(&path) else {
                    return RepoStatus::default();
                };
                self.kept.insert(Kept::new(repo))
            }
        };
        let Ok(repo_root) = workdir(&kept.repo) else {
            return RepoStatus::default();
        };
        let mut letters = HashMap::new();
        let snapshot = snapshot_of(&mut kept.repo, |repo| {
            let (sections, statuses) = walk(repo).unwrap_or_default();
            letters = statuses;
            sections
        });
        let letters = letters
            .into_iter()
            .filter_map(|(path, status)| Some((path, status_code(status)?)));
        RepoStatus {
            statuses: by_folder(letters, &repo_root, &self.root),
            snapshot,
        }
    }
}

/// The snapshot's sections, with line counts, and each path's status as the
/// file tree has it.
fn walk(repo: &Repository) -> Option<(StatusSections, HashMap<String, Status>)> {
    let mut options = StatusOptions::new();
    options
        .show(StatusShow::IndexAndWorkdir)
        .include_untracked(true)
        .include_ignored(true)
        .renames_head_to_index(true)
        .sort_case_sensitively(true);
    let statuses = repo.statuses(Some(&mut options)).ok()?;

    let mut sections = StatusSections::default();
    let mut letters: HashMap<String, Status> = HashMap::new();
    let mut untracked: Vec<Vec<u8>> = Vec::new();
    let mut folders: Vec<Vec<u8>> = Vec::new();
    for entry in statuses.iter() {
        let status = entry.status();
        let mut letter = |path: &[u8], status: Status| {
            *letters.entry(lossy(path)).or_insert(Status::CURRENT) |= status;
        };
        let staged = entry.head_to_index();
        let moved = staged.as_ref().and_then(|delta| {
            let (old, new) = (
                delta.old_file().path_bytes()?,
                delta.new_file().path_bytes()?,
            );
            (old != new).then_some((old, new))
        });
        match moved {
            // A rename, or a copy: a new file, and the old one gone.
            Some((old, new)) => {
                if status.intersects(Status::INDEX_RENAMED) {
                    letter(old, Status::INDEX_DELETED);
                }
                let kept = status - Status::INDEX_RENAMED - Status::INDEX_MODIFIED;
                letter(new, kept | Status::INDEX_NEW);
            }
            None => letter(entry.path_bytes(), status),
        }
        // Untracked, and not conflicted: gathered here, folders apart.
        if status.intersects(Status::WT_NEW) && !status.intersects(Status::CONFLICTED) {
            if let Some(path) = entry
                .index_to_workdir()
                .and_then(|delta| delta.new_file().path_bytes().map(<[u8]>::to_vec))
            {
                match path.ends_with(b"/") {
                    true => folders.push(path),
                    false => untracked.push(path),
                }
            }
        }
        sections.add(&entry);
    }
    if !folders.is_empty() {
        untracked.extend(files_in(repo, &folders)?);
    }
    sections.add_untracked(untracked);
    sections.count_lines(repo);
    Some((sections, letters))
}

/// The untracked files in `folders`, which hold nothing tracked.
fn files_in(repo: &Repository, folders: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    let mut options = StatusOptions::new();
    options
        .show(StatusShow::Workdir)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .disable_pathspec_match(true);
    for folder in folders {
        options.pathspec(folder.as_slice());
    }
    let statuses = repo.statuses(Some(&mut options)).ok()?;
    Some(
        statuses
            .iter()
            .filter(|entry| entry.status().intersects(Status::WT_NEW))
            .filter_map(|entry| {
                let delta = entry.index_to_workdir()?;
                Some(delta.new_file().path_bytes()?.to_vec())
            })
            .collect(),
    )
}
