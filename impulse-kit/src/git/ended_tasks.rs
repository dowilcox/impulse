//! The tasks a repository had that are archived now, the last few, in its
//! `.git/impulse/ended-tasks.json`: what became of each one (merged into
//! what, its branch kept or deleted), for the agents that still ask about
//! it by name. Restoring a task takes it out again. Nothing here runs git.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::last_path_component;
use super::task_registry::{canonical, iso8601, join, TaskRegistry};
use crate::safe_fs;

/// The most tasks a repository's file keeps; the oldest go first.
pub const KEPT: usize = 100;

/// The most of the file that's read back.
const LIMIT: u64 = 4 * 1024 * 1024;

const FILE: &str = "ended-tasks.json";

/// A task whose folder Impulse removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndedTask {
    /// The folder it had (canonical).
    pub path: String,
    pub branch: String,
    #[serde(with = "iso8601")]
    pub archived: DateTime<Utc>,
    /// What its branch was merged into (`origin/main`) when it was archived
    /// as a merged task (Finish Task, Archive Merged Tasks); `None` when it
    /// was archived without looking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_into: Option<String>,
    /// The merge commit, when Finish made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub branch_deleted: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct EndedTasks {
    tasks: Vec<EndedTask>,
}

impl EndedTask {
    /// The task's name, as `impulse tasks` gave it: its folder's.
    pub fn name(&self) -> &str {
        last_path_component(&self.path)
    }

    /// What became of it, in a sentence or two.
    pub fn describe(&self) -> String {
        let branch = &self.branch;
        let mut text = match (&self.merged_into, &self.commit) {
            (Some(target), Some(commit)) => format!(
                "It was merged into {target} as {} and archived: its folder is removed",
                commit.chars().take(7).collect::<String>()
            ),
            (Some(target), None) => format!(
                "Its branch is merged into {target}, and it was archived: its folder is removed"
            ),
            (None, _) => "It was archived: its folder is removed".to_string(),
        };
        text += &if self.branch_deleted {
            format!(" and its branch {branch} deleted.")
        } else {
            format!(", its branch {branch} kept.")
        };
        if self.merged_into.is_none() && !self.branch_deleted {
            text += " Archiving merges nothing, so its commits may be only on that branch.";
        }
        text
    }
}

/// The repository's archived tasks, oldest first; none when the file is
/// missing or unreadable.
pub fn load(common_git_directory: &str) -> Vec<EndedTask> {
    let path = join(&TaskRegistry::directory(common_git_directory), FILE);
    safe_fs::read_limited(Path::new(&path), LIMIT)
        .ok()
        .and_then(|data| serde_json::from_slice::<EndedTasks>(&data).ok())
        .map(|saved| saved.tasks)
        .unwrap_or_default()
}

/// The last archived task called `name`: its folder's name, its branch, or
/// its folder's absolute path.
pub fn find<'a>(tasks: &'a [EndedTask], name: &str) -> Option<&'a EndedTask> {
    let name = name.trim();
    if name.starts_with('/') {
        let path = canonical(name);
        return tasks.iter().rev().find(|t| t.path == path);
    }
    tasks
        .iter()
        .rev()
        .find(|t| t.name() == name || t.branch == name)
}

/// Note that a task is archived, in place of an earlier one at its path.
pub fn add(common_git_directory: &str, task: EndedTask) -> io::Result<()> {
    change(common_git_directory, |tasks| {
        tasks.retain(|t| t.path != task.path);
        tasks.push(task);
        let extra = tasks.len().saturating_sub(KEPT);
        tasks.drain(..extra);
    })
}

/// The task at `path` is back.
pub fn remove(common_git_directory: &str, path: &str) -> io::Result<()> {
    let path = canonical(path);
    change(common_git_directory, |tasks| {
        tasks.retain(|t| t.path != path)
    })
}

/// Written through nothing planted in `.git/impulse`
/// (`safe_fs::write_inside`), one change at a time.
fn change(common_git_directory: &str, body: impl FnOnce(&mut Vec<EndedTask>)) -> io::Result<()> {
    static CHANGING: Mutex<()> = Mutex::new(());
    let _changing = CHANGING.lock();
    let mut tasks = load(common_git_directory);
    let before = tasks.clone();
    body(&mut tasks);
    if tasks == before {
        return Ok(());
    }
    let data = serde_json::to_vec_pretty(&EndedTasks { tasks })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let common = Path::new(common_git_directory);
    safe_fs::create_dirs(common, Path::new("impulse"))?;
    safe_fs::write_inside(common, &Path::new("impulse").join(FILE), &data, Some(0o600))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(path: &str, branch: &str) -> EndedTask {
        EndedTask {
            path: path.into(),
            branch: branch.into(),
            archived: DateTime::from_timestamp(1_790_000_000, 0).unwrap(),
            merged_into: None,
            commit: None,
            branch_deleted: false,
        }
    }

    #[test]
    fn says_what_became_of_a_task() {
        let mut task = ended("/r.worktrees/fix", "fix");
        assert_eq!(
            task.describe(),
            "It was archived: its folder is removed, its branch fix kept. Archiving merges nothing, so its commits may be only on that branch."
        );
        task.merged_into = Some("origin/main".into());
        assert_eq!(
            task.describe(),
            "Its branch is merged into origin/main, and it was archived: its folder is removed, its branch fix kept."
        );
        task.commit = Some("abcdef0123".into());
        task.branch_deleted = true;
        assert_eq!(
            task.describe(),
            "It was merged into origin/main as abcdef0 and archived: its folder is removed and its branch fix deleted."
        );
    }

    #[test]
    fn archived_tasks_are_found_until_restored() {
        let dir = tempfile::tempdir().unwrap();
        let base = canonical(&dir.path().to_string_lossy());
        let common = format!("{base}/.git");
        std::fs::create_dir(&common).unwrap();
        assert!(load(&common).is_empty());
        let (one, two) = (format!("{base}/w/one"), format!("{base}/w/two"));
        add(&common, ended(&one, "team/one")).unwrap();
        add(&common, ended(&two, "two")).unwrap();
        // Archived again: once, with what happened last.
        let again = EndedTask {
            branch_deleted: true,
            ..ended(&one, "team/one")
        };
        add(&common, again.clone()).unwrap();
        let tasks = load(&common);
        assert_eq!(tasks.len(), 2);
        assert_eq!(find(&tasks, "one"), Some(&again));
        assert_eq!(find(&tasks, "team/one"), Some(&again));
        assert_eq!(find(&tasks, &format!("{one}/")), Some(&again));
        assert_eq!(find(&tasks, "three"), None);
        remove(&common, &one).unwrap();
        assert_eq!(find(&load(&common), "one"), None);
        for n in 0..KEPT + 5 {
            add(&common, ended(&format!("{base}/w/n{n}"), "n")).unwrap();
        }
        let tasks = load(&common);
        assert_eq!(tasks.len(), KEPT);
        assert_eq!(tasks[0].name(), "n5");
    }
}
