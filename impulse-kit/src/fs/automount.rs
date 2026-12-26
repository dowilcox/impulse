//! Paths under an automounter's folder (`/net/<host>/…`, `/Network/…`):
//! merely looking one up mounts a share from the host it names, so a path
//! that text Impulse didn't write chose must never be looked up there.
//!
//! - `named`: the path, worked out by name alone (`.` dropped, `..` taken
//!   back, the folders' names compared without regard to case, as the
//!   Mac's file system does), starts in one. No file is touched, so it's
//!   cheap enough for the main thread.
//! - `reached`: following the path's symlinks would reach one. Each link
//!   is read with `readlink`, never followed by the system, and no name
//!   under an automounter's folder is ever looked up, so the check itself
//!   contacts no host.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The automounters' folders.
const ROOTS: [&str; 2] = ["net", "Network"];

/// The most symlinks one lookup follows, as the system's own limit.
const MAX_LINKS: usize = 40;

/// Whether `path`, by name alone, is in an automounter's folder (or is
/// one). A relative path is judged as it stands: resolve it first.
pub fn named(path: &Path) -> bool {
    let mut parts: Vec<OsString> = Vec::new();
    let mut rooted = false;
    for part in path.components() {
        match part {
            Component::RootDir | Component::Prefix(_) => {
                rooted = true;
                parts.clear();
            }
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(name) => parts.push(name.to_os_string()),
        }
    }
    rooted && parts.first().is_some_and(|first| is_root_name(first))
}

/// Whether looking `path` up, its symlinks followed, would go through an
/// automounter's folder; also true for more symlinks than the system
/// follows. A relative path is taken from the current folder.
pub fn reached(path: &Path) -> bool {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(dir) => dir.join(path),
            Err(_) => return true,
        }
    };
    if named(&absolute) {
        return true;
    }
    // The components still to walk, the next one last.
    let mut pending: Vec<OsString> = Vec::new();
    push_components(&mut pending, &absolute);
    let mut resolved = PathBuf::from("/");
    let mut links = 0;
    while let Some(name) = pending.pop() {
        if name == "." {
            continue;
        }
        if name == ".." {
            resolved.pop();
            continue;
        }
        let next = resolved.join(&name);
        // `resolved` holds no symlink, so the name alone says it.
        if named(&next) {
            return true;
        }
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                links += 1;
                if links > MAX_LINKS {
                    return true;
                }
                let Ok(target) = std::fs::read_link(&next) else {
                    return false;
                };
                if target.is_absolute() {
                    resolved = PathBuf::from("/");
                }
                push_components(&mut pending, &target);
            }
            Ok(_) => resolved = next,
            // Nothing there: a lookup stops here, so whatever follows is
            // judged by name.
            Err(_) => {
                resolved = next;
            }
        }
    }
    false
}

/// `path`'s names pushed so the first is popped first (a root dropped).
fn push_components(pending: &mut Vec<OsString>, path: &Path) {
    let names: Vec<OsString> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some("..".into()),
            Component::CurDir => Some(".".into()),
            Component::RootDir | Component::Prefix(_) => None,
        })
        .collect();
    pending.extend(names.into_iter().rev());
}

fn is_root_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    ROOTS.iter().any(|root| root.eq_ignore_ascii_case(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_worked_out_before_they_are_compared() {
        for path in [
            "/net/host/share",
            "/net",
            "/Network/Servers/x",
            "/NET/host/x",
            "/network/servers/x",
            "/tmp/../net/host/x",
            "/./net/host",
            "//net/host",
            "/a/b/../../net/host",
            "/../net/host",
        ] {
            assert!(named(Path::new(path)), "{path}");
        }
        for path in [
            "/tmp/net/host",
            "/Users/me/net",
            "/netx/host",
            "net/host",
            "/tmp/a/../net/x",
        ] {
            assert!(!named(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn symlinks_are_read_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink("/net/host.example/share", dir.join("away")).unwrap();
        std::os::unix::fs::symlink("../..", dir.join("up")).unwrap();
        std::os::unix::fs::symlink("away/x", dir.join("chained")).unwrap();
        std::fs::write(dir.join("plain.txt"), "x").unwrap();
        assert!(reached(&dir.join("away/file.png")));
        assert!(reached(&dir.join("chained")));
        assert!(!reached(&dir.join("plain.txt")));
        assert!(!reached(&dir.join("missing/../plain.txt")));
        assert!(reached(Path::new("/tmp/../NET/host")));
        // A link to its own folder, over and over: more than the system
        // follows.
        std::os::unix::fs::symlink("loop", dir.join("loop")).unwrap();
        assert!(reached(&dir.join("loop")));
        // `up` climbs by the link's target, not by name: how far depends
        // on where the folder is, but it never leaves for an automounter.
        assert!(!reached(&dir.join("up/x")));
    }
}
