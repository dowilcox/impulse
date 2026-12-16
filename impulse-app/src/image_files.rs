//! The pictures shown from files (a Markdown preview's, an image tab's, the
//! one an image path in a terminal names) as the files are now. GPUI keeps
//! each it has loaded, by its path, for as long as the app runs, so a file
//! written again since would go on showing what it held before.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui_kit::{App, ImgResourceLoader, Resource};

/// What tells one version of a file from another: when it was written, and
/// its size.
pub(crate) type Version = (Option<SystemTime>, u64);

thread_local! {
    /// The version of each file shown, as of when it was last looked at.
    static SHOWN: RefCell<HashMap<PathBuf, Version>> = RefCell::default();
}

/// The file's version now. Reads the disk: off the main thread.
pub(crate) fn version(path: &Path) -> Option<Version> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    Some((meta.modified().ok(), meta.len()))
}

/// `path` is shown and is at `version`: when it was shown at another, its
/// picture is let go of and read again, in every window that shows it.
pub(crate) fn show(path: &Path, version: Version, cx: &mut App) {
    let before = SHOWN.with_borrow_mut(|shown| shown.insert(path.to_path_buf(), version));
    if before.is_none_or(|before| before == version) {
        return;
    }
    let resource = Resource::Path(path.to_path_buf().into());
    if let Some(Ok(image)) = cx.fetch_asset::<ImgResourceLoader>(&resource) {
        cx.drop_image(image, None);
    }
    cx.remove_asset::<ImgResourceLoader>(&resource);
    cx.refresh_windows();
}
