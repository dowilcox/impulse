//! The file tree follows the disk (the Swift `FileTreeDataController`'s
//! watchers): every folder the tree has listed is watched (FSEvents on
//! macOS, inotify on Linux, each folder on its own so a large repository
//! doesn't take a watch per directory), and a folder whose entries change
//! (an agent's new file, a checkout, a `rm` in the terminal) is listed
//! again. A `.git` coming or going (`git init`, a clone, `rm -rf .git`)
//! makes the app look for each folder's repository again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{Context, Task, Window};

use self::folder_watch::{paths_key, FolderWatch, Seen};
use crate::repository_state::RepositoryStore;
use crate::settings_store::SettingsStore;
use crate::workbench::Workbench;

pub(crate) mod folder_watch;

/// Changes come in bursts (a checkout, a build): wait for the rest.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Whether a `.git` folder (or a worktree's `.git` file) came, went or
/// was renamed among the changed paths.
fn touches_git_dir(changed: &HashSet<PathBuf>) -> bool {
    changed
        .iter()
        .any(|path| path.file_name().is_some_and(|name| name == ".git"))
}

pub(crate) struct TreeWatch {
    folders: FolderWatch,
    _task: Option<Task<()>>,
}

impl TreeWatch {
    pub(crate) fn new() -> Self {
        // Only entries coming and going (and renames) change a listing.
        let folders = FolderWatch::new("the file tree", |kind| {
            matches!(
                kind,
                notify::EventKind::Create(_)
                    | notify::EventKind::Remove(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                    | notify::EventKind::Any
                    | notify::EventKind::Other
            )
        });
        TreeWatch {
            folders,
            _task: None,
        }
    }
}

impl Workbench {
    /// Start listing folders again when their entries change.
    pub(crate) fn start_tree_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(receiver) = self.tree_watch.folders.take_receiver() else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = receiver.recv().await {
                cx.background_executor().timer(DEBOUNCE).await;
                let mut changed = HashSet::new();
                // A folder is listed before it's watched: again now, for
                // what changed in between.
                let mut dirs = HashSet::new();
                let mut next = Some(first);
                while let Some(seen) = next {
                    match seen {
                        Seen::Changed(path) => {
                            dirs.extend(path.parent().map(Path::to_path_buf));
                            changed.insert(path);
                        }
                        Seen::Watching(dir) => {
                            dirs.insert(dir);
                        }
                    }
                    next = receiver.try_recv().ok();
                }
                let gone = this
                    .update(cx, |w, cx| w.tree_entries_changed(&changed, &dirs, cx))
                    .is_err();
                if gone {
                    break;
                }
            }
        });
        self.tree_watch._task = Some(task);
    }

    /// Entries of `dirs` came or went, `changed` among them.
    fn tree_entries_changed(
        &mut self,
        changed: &HashSet<PathBuf>,
        dirs: &HashSet<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let show_hidden = SettingsStore::get(cx).sidebar_show_hidden;
        let mut any = false;
        if touches_git_dir(changed) {
            // `sync_git` (every render) holds the new repository, or lets
            // go of the removed one.
            RepositoryStore::forget_roots(cx);
            any = true;
        }
        for workspace in &mut self.workspaces {
            // A folder that's gone takes its listing with it.
            workspace.children.retain(|dir, _| dir.is_dir());
            workspace.expanded_dirs.retain(|dir| dir.is_dir());
            for dir in dirs {
                if workspace.children.contains_key(dir) {
                    let entries = crate::workspace::list_dir(dir, show_hidden);
                    workspace.children.insert(dir.clone(), entries);
                    any = true;
                }
            }
        }
        if any {
            cx.notify();
        }
    }

    /// Watch exactly the folders the tree has listed.
    pub(crate) fn sync_tree_watch(&mut self, cx: &Context<Self>) {
        // Every frame: compare a key before building any set.
        let listed = || self.workspaces.iter().flat_map(|w| w.children.keys());
        let key = paths_key(listed().map(PathBuf::as_path));
        if self.tree_watch.folders.needs(key) {
            let wanted = listed().cloned().collect();
            self.tree_watch.folders.watch(wanted, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_folder_coming_or_going_is_noticed() {
        let changed = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<HashSet<_>>();
        assert!(touches_git_dir(&changed(&["/p/.git"])));
        assert!(touches_git_dir(&changed(&[
            "/p/src/main.rs",
            "/p/sub/.git"
        ])));
        assert!(!touches_git_dir(&changed(&[
            "/p/.gitignore",
            "/p/.git/HEAD"
        ])));
        assert!(!touches_git_dir(&changed(&["/p/notes.git"])));
    }
}
