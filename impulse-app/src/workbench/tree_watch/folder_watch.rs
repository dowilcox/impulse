//! A changing set of folders, watched with one `notify` watcher (FSEvents
//! on macOS, inotify on Linux), each on its own rather than with what's
//! under it. The file tree (`tree_watch.rs`) and the open editors
//! (`editor_watch.rs`) each have one. On macOS a change to the set restarts
//! the watcher's stream, so a new set is taken in one go, off the main
//! thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _};
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher, WatcherKind};

/// How long a folder that couldn't be watched waits to be tried again.
const RETRY: Duration = Duration::from_secs(2);

/// What a watch reports.
#[derive(Debug)]
pub(crate) enum Seen {
    /// Something at this path changed.
    Changed(PathBuf),
    /// This folder is watched from now on, or again: what changed in it
    /// since it was last read may not have been reported.
    Watching(PathBuf),
}

/// The watcher and the folders it watches.
struct Watched<W> {
    watcher: Option<W>,
    dirs: HashSet<PathBuf>,
    /// No longer watched, though the watcher may still have them.
    left: HashSet<PathBuf>,
}

impl<W: Watcher> Watched<W> {
    /// Watch exactly `wanted`, as one change to the watcher. A folder that
    /// can't be watched is left out and the others still are, and one of
    /// `lost` is watched anew. Returns the folders to read again.
    fn watch(&mut self, wanted: &HashSet<PathBuf>, lost: HashSet<PathBuf>) -> Vec<PathBuf> {
        let Some(watcher) = self.watcher.as_mut() else {
            return Vec::new();
        };
        self.left
            .extend(lost.into_iter().filter(|dir| self.dirs.remove(dir)));
        let gone: Vec<PathBuf> = self.dirs.difference(wanted).cloned().collect();
        // One that isn't there would fail, after stopping the stream.
        let new: Vec<&PathBuf> = wanted
            .difference(&self.dirs)
            .filter(|dir| dir.exists())
            .collect();
        if gone.is_empty() && new.is_empty() {
            return Vec::new();
        }
        let mut paths = watcher.paths_mut();
        for dir in gone.iter().chain(&self.left) {
            let _ = paths.remove(dir);
        }
        let added: Vec<PathBuf> = new
            .into_iter()
            .filter(|dir| paths.add(dir, RecursiveMode::NonRecursive).is_ok())
            .cloned()
            .collect();
        let committed = paths.commit();
        self.dirs.retain(|dir| wanted.contains(dir));
        self.dirs.extend(added.iter().cloned());
        self.left.clear();
        if let Err(error) = committed {
            // Nothing is watched: all of them are tried again.
            log::warn!("couldn't watch folders: {error}");
            self.left = std::mem::take(&mut self.dirs);
            return Vec::new();
        }
        if W::kind() == WatcherKind::Fsevent {
            // The stream was stopped and started again, from then on.
            return self.dirs.iter().cloned().collect();
        }
        added
    }
}

/// Whether a watch on a folder ends with it: inotify's does, and one made
/// in its place at once looks no different from the one before. FSEvents
/// watches paths, whatever is there.
fn ends_with_folder(kind: WatcherKind) -> bool {
    kind == WatcherKind::Inotify
}

pub(crate) struct FolderWatch {
    watched: Arc<Mutex<Watched<RecommendedWatcher>>>,
    wanted: Arc<Mutex<HashSet<PathBuf>>>,
    /// Wanted folders that went, and maybe came back, since they were
    /// watched.
    lost: Arc<Mutex<HashSet<PathBuf>>>,
    /// Some wanted folder isn't watched.
    failed: Arc<AtomicBool>,
    /// `paths_key` of what the set was last built from.
    key: (u64, usize),
    asked: Instant,
    sender: async_channel::Sender<Seen>,
    receiver: Option<async_channel::Receiver<Seen>>,
}

impl FolderWatch {
    /// `what` names it in the log; `counts` says which events are reported.
    pub(crate) fn new(what: &'static str, counts: fn(&EventKind) -> bool) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        let events = sender.clone();
        let wanted: Arc<Mutex<HashSet<PathBuf>>> = Default::default();
        let lost: Arc<Mutex<HashSet<PathBuf>>> = Default::default();
        let (watched, went) = (wanted.clone(), lost.clone());
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return;
            };
            let goes = matches!(
                event.kind,
                EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
            );
            if goes && ends_with_folder(RecommendedWatcher::kind()) {
                // Not `watched`'s own set: that's held while the watcher
                // changes, which waits for the thread this runs on.
                let watched = watched.lock().unwrap();
                let gone = event.paths.iter().filter(|path| watched.contains(*path));
                went.lock().unwrap().extend(gone.cloned());
            }
            if counts(&event.kind) {
                for path in event.paths {
                    let _ = events.try_send(Seen::Changed(path));
                }
            }
        })
        .map_err(|error| log::warn!("couldn't watch {what}: {error}"))
        .ok();
        FolderWatch {
            watched: Arc::new(Mutex::new(Watched {
                watcher,
                dirs: HashSet::new(),
                left: HashSet::new(),
            })),
            wanted,
            lost,
            failed: Default::default(),
            key: (0, 0),
            asked: Instant::now(),
            sender,
            receiver: Some(receiver),
        }
    }

    /// What it sees, for the one task that follows it.
    pub(crate) fn take_receiver(&mut self) -> Option<async_channel::Receiver<Seen>> {
        self.receiver.take()
    }

    /// Whether the set has to be asked for again: `key` (`paths_key` of
    /// what it's built from) changed, a folder went, or one waits to be tried
    /// again.
    /// Cheap, for every frame.
    pub(crate) fn needs(&mut self, key: (u64, usize)) -> bool {
        let retry = self.failed.load(Ordering::Relaxed) && self.asked.elapsed() >= RETRY;
        if key == self.key && !retry && self.lost.lock().unwrap().is_empty() {
            return false;
        }
        self.key = key;
        self.asked = Instant::now();
        true
    }

    /// Watch exactly `wanted`, in the background.
    pub(crate) fn watch(&self, wanted: HashSet<PathBuf>, cx: &App) {
        *self.wanted.lock().unwrap() = wanted;
        let (watched, wanted) = (self.watched.clone(), self.wanted.clone());
        let (failed, sender) = (self.failed.clone(), self.sender.clone());
        let lost = std::mem::take(&mut *self.lost.lock().unwrap());
        cx.background_spawn(async move {
            // One change at a time, each to the set asked for last, so the
            // order they run in doesn't matter.
            let mut watched = watched.lock().unwrap();
            let wanted = wanted.lock().unwrap().clone();
            for dir in watched.watch(&wanted, lost) {
                let _ = sender.try_send(Seen::Watching(dir));
            }
            let all = watched.watcher.is_none() || watched.dirs.len() == wanted.len();
            failed.store(!all, Ordering::Relaxed);
        })
        .detach();
    }
}

/// An order-independent key for a set of folders (the sum of their
/// hashes, and how many), so a frame can tell nothing changed without
/// building the set.
pub(crate) fn paths_key<'a>(paths: impl Iterator<Item = &'a Path>) -> (u64, usize) {
    use std::hash::{BuildHasher, BuildHasherDefault};
    let hasher = BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default();
    paths.fold((0u64, 0usize), |(sum, count), path| {
        (sum.wrapping_add(hasher.hash_one(path)), count + 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(dirs: &[&Path]) -> HashSet<PathBuf> {
        dirs.iter().map(|d| d.to_path_buf()).collect()
    }

    #[test]
    fn a_folder_that_cannot_be_watched_leaves_the_others_watched() {
        let root = std::env::temp_dir().join(format!("impulse-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let (a, b, gone) = (root.join("a"), root.join("b"), root.join("gone"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let (sender, events) = std::sync::mpsc::channel();
        let mut watched = Watched {
            watcher: notify::recommended_watcher(sender).ok(),
            dirs: HashSet::new(),
            left: HashSet::new(),
        };
        let none = HashSet::new;
        assert_eq!(
            watched.watch(&set(&[&a, &gone]), none()),
            std::slice::from_ref(&a)
        );
        assert_eq!(watched.dirs, set(&[&a]));
        // It's there now, and `a` isn't wanted any more.
        std::fs::create_dir(&gone).unwrap();
        let mut added = watched.watch(&set(&[&b, &gone]), none());
        added.sort();
        assert_eq!(added, [b.clone(), gone.clone()]);
        assert_eq!(watched.dirs, set(&[&b, &gone]));
        assert!(watched.watch(&set(&[&b, &gone]), none()).is_empty());

        std::fs::write(b.join("new"), "").unwrap();
        let seen = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(20)).ok())
            .filter_map(Result::ok)
            .any(|event| event.paths.contains(&b.join("new")));
        assert!(seen, "a file made in a watched folder is reported");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Has the paths it was given, and fails to start when told to.
    struct Fake<const KIND: u8> {
        paths: Vec<PathBuf>,
        fails: bool,
    }

    impl<const KIND: u8> Watcher for Fake<KIND> {
        fn new<F: notify::EventHandler>(_: F, _: notify::Config) -> notify::Result<Self> {
            unimplemented!()
        }
        fn watch(&mut self, path: &Path, _: RecursiveMode) -> notify::Result<()> {
            self.paths.push(path.to_path_buf());
            Ok(())
        }
        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            self.paths.retain(|p| p != path);
            Ok(())
        }
        fn paths_mut<'me>(&'me mut self) -> Box<dyn notify::PathsMut + 'me> {
            Box::new(FakePaths(self))
        }
        fn kind() -> WatcherKind {
            match KIND {
                0 => WatcherKind::Fsevent,
                _ => WatcherKind::Inotify,
            }
        }
    }

    struct FakePaths<'a, const KIND: u8>(&'a mut Fake<KIND>);

    impl<const KIND: u8> notify::PathsMut for FakePaths<'_, KIND> {
        fn add(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
            self.0.watch(path, mode)
        }
        fn remove(&mut self, path: &Path) -> notify::Result<()> {
            self.0.unwatch(path)
        }
        fn commit(self: Box<Self>) -> notify::Result<()> {
            match self.0.fails {
                true => Err(notify::Error::generic("unable to start")),
                false => Ok(()),
            }
        }
    }

    fn fake<const KIND: u8>(fails: bool) -> Watched<Fake<KIND>> {
        Watched {
            watcher: Some(Fake {
                paths: Vec::new(),
                fails,
            }),
            dirs: HashSet::new(),
            left: HashSet::new(),
        }
    }

    fn sorted(mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
        dirs.sort();
        dirs
    }

    #[test]
    fn folders_a_failed_start_left_unwatched_are_tried_again() {
        let (a, b) = (Path::new("/"), Path::new("/usr"));
        let mut watched = fake::<0>(true);
        assert!(watched.watch(&set(&[a, b]), HashSet::new()).is_empty());
        assert!(watched.dirs.is_empty());
        watched.watcher.as_mut().unwrap().fails = false;
        let read = watched.watch(&set(&[a, b]), HashSet::new());
        assert_eq!(sorted(read), [a, b]);
        let paths = watched.watcher.unwrap().paths;
        assert_eq!(sorted(paths), [a, b], "each once");
    }

    #[test]
    fn a_restarted_stream_has_every_folder_read_again() {
        let (a, b) = (Path::new("/"), Path::new("/usr"));
        let mut watched = fake::<0>(false);
        watched.watch(&set(&[a]), HashSet::new());
        let read = watched.watch(&set(&[a, b]), HashSet::new());
        assert_eq!(sorted(read), [a, b]);
        // inotify goes on watching the others meanwhile.
        let mut watched = fake::<1>(false);
        watched.watch(&set(&[a]), HashSet::new());
        assert_eq!(watched.watch(&set(&[a, b]), HashSet::new()), [b]);
    }

    #[test]
    fn a_folder_made_again_is_watched_anew() {
        let (a, b) = (Path::new("/"), Path::new("/usr"));
        let mut watched = fake::<1>(false);
        watched.watch(&set(&[a, b]), HashSet::new());
        assert_eq!(watched.watch(&set(&[a, b]), set(&[b])), [b]);
        let paths = watched.watcher.unwrap().paths;
        assert_eq!(sorted(paths), [a, b], "each once");
    }

    #[test]
    fn the_key_ignores_order() {
        let (a, b) = (Path::new("/a"), Path::new("/b"));
        assert_eq!(paths_key([a, b].into_iter()), paths_key([b, a].into_iter()));
        assert_ne!(paths_key([a].into_iter()), paths_key([b].into_iter()));
    }
}
