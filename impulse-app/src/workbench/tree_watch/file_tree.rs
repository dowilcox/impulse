//! The file tree's rows: the active workspace's open folders flattened,
//! kept until a listing, the open folders or the root change. Only the
//! folders on show have a listing (`Workspace::children`), read when one
//! comes on show; folders whose entries changed are read again in the
//! background, and only what differs is taken.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _, Context};

use crate::settings::store::SettingsStore;
use crate::workbench::workspace::{list_dir, Kind, Surface, Workspace};
use crate::workbench::Workbench;

/// A folder's entries, as `Workspace::children` holds them.
type Entries = Vec<(String, bool)>;

/// How long a look at whether a tab's folder exists holds.
const LOOKED: Duration = Duration::from_secs(2);

/// One row of the file tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TreeRow {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
}

#[derive(Default)]
pub(crate) struct FileTree {
    rows: Option<(RowsKey, Rc<Vec<TreeRow>>)>,
    /// Counts the changes made here to any listing or open folder.
    edition: u64,
    /// Counts the readings asked for, so one that finishes late doesn't
    /// replace a newer one.
    asked: u64,
    /// The reading each listed folder's entries are from.
    read: HashMap<PathBuf, u64>,
    /// The tab's folder last looked at, and whether it was there.
    looked: RefCell<Option<(PathBuf, bool, Instant)>>,
}

/// What the rows were made from: the workspace, its root, `edition`, and
/// `state_key`.
#[derive(Clone, Debug, PartialEq)]
struct RowsKey {
    workspace: u64,
    root: PathBuf,
    edition: u64,
    state: u64,
}

/// A key for the open folders and the listings held (which ones, not what
/// each says), so a change made without counting it in `edition` shows too.
fn state_key(workspace: &Workspace) -> u64 {
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let listings = workspace
        .children
        .iter()
        .map(|(dir, entries)| hasher.hash_one((dir, entries.as_ptr() as usize, entries.len())));
    let open = workspace
        .expanded_dirs
        .iter()
        .map(|dir| hasher.hash_one(dir));
    listings.chain(open).fold(0, u64::wrapping_add)
}

/// The rows under `root`: its entries, and those of every open folder on
/// show. Leaves `children` with the listings used and no others; one that's
/// missing is read by `list`.
fn flatten(
    children: &mut HashMap<PathBuf, Entries>,
    open: &HashSet<PathBuf>,
    root: &Path,
    list: &mut dyn FnMut(&Path) -> Entries,
) -> Vec<TreeRow> {
    struct Walk<'a> {
        children: HashMap<PathBuf, Entries>,
        used: HashMap<PathBuf, Entries>,
        open: &'a HashSet<PathBuf>,
        list: &'a mut dyn FnMut(&Path) -> Entries,
        rows: Vec<TreeRow>,
    }
    impl Walk<'_> {
        fn folder(&mut self, dir: &Path, depth: usize) {
            let listing = self.children.remove(dir);
            let entries = listing.unwrap_or_else(|| (self.list)(dir));
            for (name, is_dir) in &entries {
                let path = dir.join(name);
                let open = (*is_dir && self.open.contains(&path)).then(|| path.clone());
                self.rows.push(TreeRow {
                    path,
                    name: name.clone(),
                    is_dir: *is_dir,
                    depth,
                });
                if let Some(folder) = open {
                    self.folder(&folder, depth + 1);
                }
            }
            self.used.insert(dir.to_path_buf(), entries);
        }
    }
    let mut walk = Walk {
        children: std::mem::take(children),
        used: HashMap::new(),
        open,
        list,
        rows: Vec::new(),
    };
    walk.folder(root, 0);
    *children = walk.used;
    walk.rows
}

/// What a reading found: the folders' entries, and the folders gone.
struct Reading {
    asked: u64,
    listed: Vec<(PathBuf, Entries)>,
    gone: HashSet<PathBuf>,
}

impl FileTree {
    /// Whether `dir` is a folder, looked up now and then rather than for
    /// every frame.
    fn is_dir(&self, dir: &Path) -> bool {
        let mut looked = self.looked.borrow_mut();
        match &*looked {
            Some((last, true, at)) if last == dir && at.elapsed() < LOOKED => true,
            _ => {
                let is_dir = dir.is_dir();
                *looked = Some((dir.to_path_buf(), is_dir, Instant::now()));
                is_dir
            }
        }
    }

    /// Take a reading into the workspaces' listings, except where a newer
    /// one was taken. True when anything differs.
    fn take(&mut self, reading: Reading, workspaces: &mut [Workspace]) -> bool {
        let Reading {
            asked,
            listed,
            gone,
        } = reading;
        let mut differs = false;
        let newest = |read: &HashMap<PathBuf, u64>, dir: &PathBuf| {
            read.get(dir).is_none_or(|last| *last < asked)
        };
        for workspace in workspaces.iter_mut() {
            for (dir, entries) in &listed {
                if !newest(&self.read, dir) {
                    continue;
                }
                if let Some(current) = workspace.children.get_mut(dir) {
                    if current != entries {
                        current.clone_from(entries);
                        differs = true;
                    }
                }
            }
            // A folder that's gone takes its listing with it.
            let gone = |dir: &PathBuf| gone.contains(dir) && newest(&self.read, dir);
            let before = (workspace.children.len(), workspace.expanded_dirs.len());
            workspace.children.retain(|dir, _| !gone(dir));
            workspace.expanded_dirs.retain(|dir| !gone(dir));
            differs |= before != (workspace.children.len(), workspace.expanded_dirs.len());
        }
        for (dir, _) in listed {
            let last = self.read.entry(dir).or_default();
            *last = asked.max(*last);
        }
        self.read
            .retain(|dir, _| workspaces.iter().any(|w| w.children.contains_key(dir)));
        if differs {
            self.edition += 1;
        }
        differs
    }
}

impl Workbench {
    /// The folder the file tree shows: a folder workspace's root, or for
    /// Scratch the active tab's folder (for a file, where the tree was when
    /// it opened: `tree_dirs`).
    pub(crate) fn tree_root(&self, cx: &App) -> PathBuf {
        let workspace = self.workspace();
        match workspace.kind {
            Kind::Folder => workspace.root.clone(),
            Kind::Scratch => self
                .focused_surface()
                .and_then(|s| {
                    let opened_at = match s {
                        Surface::Editor(e) => self.tree_dirs.get(&e.entity_id()),
                        Surface::Image(i) => self.tree_dirs.get(&i.entity_id()),
                        _ => None,
                    };
                    opened_at.cloned().or_else(|| s.directory(cx))
                })
                .filter(|d| self.file_tree.is_dir(d))
                .unwrap_or_else(|| workspace.root.clone()),
        }
    }

    /// The rows on show in the file tree.
    pub(crate) fn tree_rows(&mut self, cx: &mut Context<Self>) -> Rc<Vec<TreeRow>> {
        let root = self.tree_root(cx);
        let workspace = &mut self.workspaces[self.active];
        let mut key = RowsKey {
            workspace: workspace.id,
            root: root.clone(),
            edition: self.file_tree.edition,
            state: state_key(workspace),
        };
        if let Some((made_from, rows)) = &self.file_tree.rows {
            if *made_from == key {
                return rows.clone();
            }
        }
        let show_hidden = SettingsStore::get(cx).sidebar_show_hidden;
        let FileTree { asked, read, .. } = &mut self.file_tree;
        let mut lists = false;
        let rows = flatten(
            &mut workspace.children,
            &workspace.expanded_dirs,
            &root,
            &mut |dir| {
                lists = true;
                *asked += 1;
                read.insert(dir.to_path_buf(), *asked);
                list_dir(dir, show_hidden)
            },
        );
        let rows = Rc::new(rows);
        key.state = state_key(workspace);
        self.file_tree.rows = Some((key, rows.clone()));
        if lists {
            // Watched from now on: the frame being drawn looked at what's
            // watched before it got here, and there may be no other soon.
            let this = cx.entity();
            cx.defer(move |cx| this.update(cx, |this, cx| this.sync_tree_watch(cx)));
        }
        rows
    }

    /// Change the active workspace's open folders, remembered for next time.
    pub(crate) fn change_open_folders(
        &mut self,
        change: impl FnOnce(&mut HashSet<PathBuf>),
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace_mut();
        change(&mut workspace.expanded_dirs);
        workspace.save_expanded();
        self.file_tree.edition += 1;
        cx.notify();
    }

    /// Read every listed folder again (files were created, moved or deleted).
    pub(crate) fn reload_tree(&mut self, cx: &mut Context<Self>) {
        let dirs = self
            .workspaces
            .iter()
            .flat_map(|w| w.children.keys().cloned())
            .collect();
        self.read_folders(dirs, cx);
    }

    /// Read the listed ones of `dirs` again in the background, and look
    /// which open folders are gone; the tree changes where they differ.
    pub(crate) fn read_folders(&mut self, dirs: HashSet<PathBuf>, cx: &mut Context<Self>) {
        self.file_tree.looked.take();
        let show_hidden = SettingsStore::get(cx).sidebar_show_hidden;
        let listed = |dir: &PathBuf| self.workspaces.iter().any(|w| w.children.contains_key(dir));
        let dirs: Vec<PathBuf> = dirs.into_iter().filter(listed).collect();
        let held: HashSet<PathBuf> = self
            .workspaces
            .iter()
            .flat_map(|w| w.children.keys().chain(&w.expanded_dirs).cloned())
            .collect();
        self.file_tree.asked += 1;
        let asked = self.file_tree.asked;
        let reading = cx.background_spawn(async move {
            let gone: HashSet<PathBuf> = held.into_iter().filter(|dir| !dir.is_dir()).collect();
            Reading {
                asked,
                listed: dirs
                    .into_iter()
                    .filter(|dir| !gone.contains(dir))
                    .map(|dir| {
                        let entries = list_dir(&dir, show_hidden);
                        (dir, entries)
                    })
                    .collect(),
                gone,
            }
        });
        cx.spawn(async move |this, cx| {
            let reading = reading.await;
            let _ = this.update(cx, |this, cx| {
                if this.file_tree.take(reading, &mut this.workspaces) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(names: &[(&str, bool)]) -> Entries {
        names.iter().map(|(n, d)| (n.to_string(), *d)).collect()
    }

    #[test]
    fn only_folders_on_show_keep_a_listing() {
        let disk = |dir: &Path| match dir.to_str().unwrap() {
            "/p" => entries(&[("a", true), ("x.rs", false)]),
            "/p/a" => entries(&[("b", true)]),
            "/p/a/b" => entries(&[("y.rs", false)]),
            other => panic!("{other} isn't on show"),
        };
        let paths = |rows: &[TreeRow]| -> Vec<(String, usize)> {
            rows.iter()
                .map(|r| (r.path.display().to_string(), r.depth))
                .collect()
        };
        let mut children = HashMap::from([("/old".into(), entries(&[("z", false)]))]);
        let mut open: HashSet<PathBuf> = ["/p/a", "/p/a/b"].map(PathBuf::from).into();
        let rows = flatten(&mut children, &open, Path::new("/p"), &mut |d| disk(d));
        assert_eq!(
            paths(&rows),
            [
                ("/p/a", 0),
                ("/p/a/b", 1),
                ("/p/a/b/y.rs", 2),
                ("/p/x.rs", 0)
            ]
            .map(|(p, d)| (p.to_string(), d))
        );
        assert_eq!(children.len(), 3);
        // `a` collapsed: `b` is still open, but not on show.
        open.remove(Path::new("/p/a"));
        let rows = flatten(&mut children, &open, Path::new("/p"), &mut |_| {
            panic!("what's on show is listed already")
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(children.keys().collect::<Vec<_>>(), [Path::new("/p")]);
    }
}
