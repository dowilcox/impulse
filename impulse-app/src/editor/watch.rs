//! Editors follow their files on disk (the Swift `EditorTab` file
//! watcher): the folders of open files are watched (FSEvents on macOS,
//! inotify on Linux), and when one of their files changes, by an agent,
//! git or another app, a clean editor shows it and one with unsaved edits
//! says so. Folders rather than files, so an atomic write (a new file
//! renamed over the old) is seen too. The images in Markdown previews and
//! in tabs of their own are followed the same way.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{Context, Task, Window};

use crate::workbench::tree_watch::folder_watch::{paths_key, FolderWatch, Seen};
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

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
                let mut changed = HashSet::new();
                // A file is read before its folder is watched: looked at
                // again, for what changed in between.
                let mut dirs = HashSet::new();
                for seen in seen {
                    match seen {
                        Seen::Changed(path) => {
                            changed.extend(path.canonicalize().ok());
                            changed.insert(path);
                        }
                        Seen::Watching(dir) => {
                            dirs.insert(dir);
                        }
                    }
                }
                let gone = this
                    .update_in(cx, |w, window, cx| {
                        w.files_changed(&changed, &dirs, window, cx)
                    })
                    .is_err();
                if gone {
                    break;
                }
            }
        });
        self.editor_watch._task = Some(task);
    }

    /// Files in `changed` did change; any in the folders `dirs` may have.
    fn files_changed(
        &mut self,
        changed: &HashSet<PathBuf>,
        dirs: &HashSet<PathBuf>,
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
        let looked = |path: &Path| {
            changed.contains(path) || path.parent().is_some_and(|dir| dirs.contains(dir))
        };
        let canonical = |path: &Path| path.canonicalize().is_ok_and(|c| changed.contains(&c));
        // A document can have many images: only a file of the same name is
        // looked up.
        let names: HashSet<_> = changed.iter().filter_map(|c| c.file_name()).collect();
        let image_looked = |path: &Path| {
            looked(path) || path.file_name().is_some_and(|n| names.contains(n)) && canonical(path)
        };
        for editor in editors {
            let path = editor.read(cx).path.clone();
            if looked(&path) || canonical(&path) {
                editor.update(cx, |e, cx| e.disk_changed(window, cx));
            }
            if let Some((preview, _)) = editor.read(cx).shown_preview() {
                preview.update(cx, |preview, cx| preview.look_at_images(image_looked, cx));
            }
        }
        let images = self.workspaces.iter().flat_map(|w| w.all_surfaces());
        let images: Vec<_> = images.filter_map(Surface::image).cloned().collect();
        for image in images {
            if image_looked(&image.read(cx).path) {
                image.update(cx, |image, cx| image.look_again(cx));
            }
        }
        // A folder that went may be back already.
        self.sync_editor_watch(cx);
    }

    /// Watch exactly the folders of the files open in editors, of the
    /// images in their previews and of those in tabs of their own.
    pub(crate) fn sync_editor_watch(&mut self, cx: &Context<Self>) {
        // Every frame: compare the open files' key before building a set.
        let surfaces = || self.workspaces.iter().flat_map(|w| w.all_surfaces());
        let editors = || surfaces().filter_map(Surface::editor).map(|e| e.read(cx));
        let files = || {
            let previews = editors().filter_map(|e| e.preview_view.as_ref());
            let images = surfaces().filter_map(Surface::image);
            editors()
                .map(|e| e.path.as_path())
                .chain(previews.flat_map(|p| p.read(cx).images()))
                .chain(images.map(|i| i.read(cx).path.as_path()))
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
