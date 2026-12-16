//! Files a sparse checkout leaves out: in the index, marked as not in the
//! working tree. libgit2 takes them for deleted ones, all of them.

use std::ffi::{c_char, c_int, c_void};

use git2::{Index, IndexEntryExtendedFlag, Repository, Status, StatusEntry};
use libgit2_sys as raw;

use crate::raw::index_entry;

/// Whether the index marks `path` as left out of the working tree.
fn is_left_out(index: &Index, path: &[u8]) -> bool {
    let flag = IndexEntryExtendedFlag::SKIP_WORKTREE.bits();
    std::str::from_utf8(path)
        .ok()
        .and_then(|path| index_entry(index, path))
        .is_some_and(|entry| entry.flags_extended & flag != 0)
}

/// `entry`'s status, without the deletion of a file left out.
pub(crate) fn status_of(entry: &StatusEntry, index: Option<&Index>) -> Status {
    let status = entry.status();
    let left_out = status.intersects(Status::WT_DELETED)
        && index.is_some_and(|index| is_left_out(index, entry.path_bytes()));
    match left_out {
        true => status - Status::WT_DELETED,
        false => status,
    }
}

/// Makes a diff with the working tree (`make`, with `options`) that lists no
/// file left out as deleted. They are kept out while it's made, not taken
/// out of it after: there can be very many, which renames would be looked
/// for among.
pub(crate) fn diff<R>(
    repo: &Repository,
    options: &mut git2::DiffOptions,
    make: impl FnOnce(&mut git2::DiffOptions) -> R,
) -> R {
    let Ok(index) = repo.index() else {
        return make(options);
    };
    // SAFETY: the options are a plain C struct in `options`, borrowed here
    // for as long as they're used, and `index` outlives the call that makes
    // the diff: libgit2 calls back only while it adds a file to it.
    let raw = unsafe { options.raw() }.cast_mut();
    unsafe {
        (*raw).notify_cb = Some(keep_out);
        (*raw).payload = (&raw const index).cast_mut().cast();
    }
    let diff = make(options);
    unsafe {
        (*raw).notify_cb = None;
        (*raw).payload = std::ptr::null_mut();
    }
    diff
}

/// libgit2's callback for a file about to be added to a diff: 1 skips it.
extern "C" fn keep_out(
    _diff: *const raw::git_diff,
    delta: *const raw::git_diff_delta,
    _pathspec: *const c_char,
    index: *mut c_void,
) -> c_int {
    // SAFETY: libgit2 passes the delta it's adding, whose path is a C string,
    // and the payload `diff` set.
    let (index, delta) = unsafe { (&*index.cast::<Index>(), &*delta) };
    if delta.status != raw::GIT_DELTA_DELETED || delta.old_file.path.is_null() {
        return 0;
    }
    let path = unsafe { std::ffi::CStr::from_ptr(delta.old_file.path) };
    c_int::from(is_left_out(index, path.to_bytes()))
}
