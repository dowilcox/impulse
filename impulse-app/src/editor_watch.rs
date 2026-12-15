//! Editors follow their files on disk (the Swift `EditorTab` file
//! watcher): the folders of open files are watched (FSEvents on macOS,
//! inotify on Linux), and when one of their files changes, by an agent,
//! git or another app, a clean editor shows it and one with unsaved edits
//! says so. Folders rather than files, so an atomic write (a new file
//! renamed over the old) is seen too.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{Context, Task, Window};

use crate::tree_watch::folder_watch::{paths_key, FolderWatch, Seen};
use crate::workbench::Workbench;
use crate::workspace::Surface;

/// Writes come in bursts (a formatter, a checkout): wait this long for the
/// rest before reloading.
const DEBOUNCE: Duration = Duration::from_millis(100);

pub(crate) struct EditorWatch {
    folders: FolderWatch,
    _task: Option<Task<()>>,
}

impl EditorWatch {
    pub(crate) fn new() -> Self {
        EditorWatch {
            folders: FolderWatch::new("open files", |kind| {
                !matches!(kind, notify::EventKind::Access(_))
            }),
            _task: None,
        }
    }
}

impl Workbench {
    /// Start handing file changes to the editors that show them.
    pub(crate) fn start_editor_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(receiver) = self.editor_watch.folders.take_receiver() else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = receiver.recv().await {
                cx.background_executor().timer(DEBOUNCE).await;
                let mut seen = vec![first];
                while let Ok(more) = receiver.try_recv() {
                    seen.push(more);
                }
                let changed: HashSet<PathBuf> = seen
                    .into_iter()
                    .filter_map(|seen| match seen {
                        Seen::Changed(path) => Some(path),
                        Seen::Watching(_) => None,
                    })
                    .flat_map(|p| {
                        let canonical = p.canonicalize().ok();
                        std::iter::once(p).chain(canonical)
                    })
                    .collect();
                let gone = this
                    .update_in(cx, |w, window, cx| w.files_changed(&changed, window, cx))
                    .is_err();
                if gone {
                    break;
                }
            }
        });
        self.editor_watch._task = Some(task);
    }

    fn files_changed(
        &mut self,
        changed: &HashSet<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editors: Vec<_> = self
            .workspaces
            .iter()
            .flat_map(|w| w.tabs.iter())
            .flat_map(|t| t.panes.values())
            .filter_map(Surface::editor)
            .cloned()
            .collect();
        for editor in editors {
            let path = editor.read(cx).path.clone();
            let canonical = path.canonicalize().ok();
            if changed.contains(&path) || canonical.is_some_and(|c| changed.contains(&c)) {
                editor.update(cx, |e, cx| e.disk_changed(window, cx));
            }
        }
    }

    /// Watch exactly the folders of the files open in editors.
    pub(crate) fn sync_editor_watch(&mut self, cx: &Context<Self>) {
        // Every frame: compare the open files' key before building a set.
        let files = || {
            self.workspaces
                .iter()
                .flat_map(|w| w.all_surfaces())
                .filter_map(Surface::editor)
                .map(|e| e.read(cx).path.as_path())
        };
        let key = paths_key(files());
        if self.editor_watch.folders.needs(key) {
            let wanted = files()
                .filter_map(Path::parent)
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .collect();
            self.editor_watch.folders.watch(wanted, cx);
        }
    }
}
