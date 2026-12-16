//! An index libgit2 can read, for repositories whose own it can't: a sparse
//! index (folders outside the sparse checkout as single entries) or a split
//! one (most entries in a shared file). Without it such a repository shows
//! no changes at all. git writes the same entries out as a plain index,
//! outside the repository, and the opened repository reads that one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use git2::{Index, Repository};

use crate::cli::{self, RunOptions};
use crate::raw::{open_repo, stamp, workdir, Stamp};
use crate::safety::{copy_regular, MAX_INDEX_BYTES};
use crate::GitError;

/// `open_repo`, for reading its index or comparing with it.
pub(crate) fn open_repo_with_index(path: &str) -> Result<Repository, GitError> {
    let repo = open_repo(path)?;
    ensure(&repo);
    Ok(repo)
}

/// Has `repo` read a plain copy of its index when libgit2 can't read that
/// itself; the index's stamp when it does. libgit2 has read the index then,
/// which it does once per repository. An index git can't read either is left
/// as it is.
pub(crate) fn ensure(repo: &Repository) -> Option<Stamp> {
    if repo.index().is_ok() {
        return None;
    }
    let root = workdir(repo).ok()?;
    let (stamp, copy) = plain_copy(&root, repo.path())?;
    let mut index = Index::open(&copy.0).ok()?;
    repo.set_index(&mut index).ok()?;
    Some(stamp)
}

/// A plain index on disk, removed once nothing uses it.
struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The last copy of one repository's index, and what that was like; no copy
/// when it couldn't be made, which isn't tried again for the same index.
#[derive(Default)]
struct Last {
    stamp: Stamp,
    copy: Option<Arc<Copy>>,
}

/// Every repository's last copy, by its git folder. One being made holds
/// only its own lock: reads of the same repository wait for it and share it.
static COPIES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Last>>>>> = LazyLock::new(Mutex::default);

fn plain_copy(root: &str, git_dir: &Path) -> Option<(Stamp, Arc<Copy>)> {
    let last = {
        let mut copies = COPIES.lock().unwrap();
        copies.entry(git_dir.to_path_buf()).or_default().clone()
    };
    let mut last = last.lock().unwrap();
    // Before it's copied: written meanwhile, it's copied again next time.
    let now = stamp(&git_dir.join("index"));
    now?;
    let gone = last.copy.as_ref().is_some_and(|copy| !copy.0.exists());
    if last.stamp != now || gone {
        *last = Last {
            stamp: now,
            copy: write_plain(root, git_dir).map(Arc::new),
        };
    }
    Some((now, last.copy.clone()?))
}

/// Writes `root`'s index out plain. It runs none of the repository's
/// programs: this is a read, made in any folder.
fn write_plain(root: &str, git_dir: &Path) -> Option<Copy> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let copy = Copy(folder()?.join(number.to_string()));
    copy_regular(&git_dir.join("index"), &copy.0, MAX_INDEX_BYTES).ok()?;
    let base = crate::operations::environment();
    let mut environment = cli::restricted_environment(root, &base)?;
    environment.insert(
        "GIT_INDEX_FILE".into(),
        copy.0.to_string_lossy().into_owned(),
    );
    let arguments = [
        "-c",
        "index.sparse=false",
        "-c",
        "core.splitIndex=false",
        "update-index",
        "--no-split-index",
        "--force-write-index",
    ];
    let options = RunOptions {
        environment: Some(&environment),
        timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    };
    match cli::run(&arguments, root, options) {
        Ok(_) => Some(copy),
        Err(error) => {
            log::warn!("Couldn't read the index of {root}: {error}");
            None
        }
    }
}

/// This run's folder for copies, only the user's; what runs no longer there
/// left behind is removed.
fn folder() -> Option<PathBuf> {
    static FOLDER: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let temp = std::env::temp_dir();
        remove_left_over(&temp);
        let since = std::time::UNIX_EPOCH.elapsed().ok()?.as_nanos();
        let folder = temp.join(format!("{PREFIX}{}-{since}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails for one that's there, whoever made it.
        builder.create(&folder).ok()?;
        Some(folder)
    });
    FOLDER.clone()
}

const PREFIX: &str = "impulse-index-";

fn remove_left_over(temp: &Path) {
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.split('-').next()?.parse().ok());
        // SAFETY: signal 0 only asks whether the process is there.
        let ended = |pid: i32| {
            pid > 0
                && unsafe { libc::kill(pid, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        if pid.is_some_and(ended) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
