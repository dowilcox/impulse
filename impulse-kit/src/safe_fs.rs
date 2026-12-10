//! File work that stays where it was meant to. A repository, a branch or a
//! planted `.git` folder can hold symlinks anywhere, and the plain `std::fs`
//! calls follow them: a write, copy or delete Impulse makes on its own under
//! a folder it was handed must land under that folder, and a temporary file
//! must never write through something already at its name.
//!
//! - `inside`: a path under a root that passes through no symlink there.
//! - `create_dirs`: missing folders made one at a time, none followed.
//! - `write_atomically` / `write_inside`: a private temporary file created
//!   new (`O_EXCL`), renamed over the target; never through a symlink.
//! - `copy_inside`, `remove_dir_all_inside`: copies and deletes kept inside.
//! - `read_limited`: a regular file only (never a FIFO or a device), and
//!   at most so many bytes of it.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn refused(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Whether `path` is a symlink itself (not followed).
pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// `root` joined with `relative`, when `relative` is a plain relative path
/// (no `..`, no root, not empty) and no folder on the way to its last
/// component, below `root`, is a symlink. The last component isn't judged:
/// callers decide what an existing entry there means (`write_inside`
/// refuses a symlink). Folders not there yet pass.
pub fn inside(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let parts: Vec<&std::ffi::OsStr> = relative
        .components()
        .map(|c| match c {
            Component::Normal(part) => Ok(part),
            Component::CurDir => Err(()),
            _ => Err(()),
        })
        .collect::<Result<_, _>>()
        .map_err(|()| refused(format!("{} leaves its folder", relative.display())))?;
    if parts.is_empty() {
        return Err(refused("an empty path".into()));
    }
    let mut path = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(refused(format!("{} is a symlink", path.display())));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(refused(format!("{} isn't a folder", path.display())));
            }
            Ok(_) => {}
            // Not there yet: nothing below it can be a link either.
            Err(_) => break,
        }
    }
    Ok(root.join(relative))
}

/// Make the folders of `relative` under `root` that are missing, one at a
/// time, refusing any that is (or turns into) a symlink. `root` itself is
/// the caller's, made if missing.
pub fn create_dirs(root: &Path, relative: &Path) -> io::Result<()> {
    inside(root, &relative.join("x"))?;
    fs::create_dir_all(root)?;
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(refused(format!("{} leaves its folder", relative.display())));
        };
        path.push(part);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() {
            return Err(refused(format!("{} isn't a folder", path.display())));
        }
    }
    Ok(())
}

/// A temporary name beside `path` that no other write shares.
fn temporary_name(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut random = [0u8; 8];
    let _ = getrandom::fill(&mut random);
    path.with_file_name(format!(
        ".{name}.{}.{}.{:016x}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        u64::from_ne_bytes(random)
    ))
}

/// Write `data` to `path` atomically: a new temporary file beside it,
/// created exclusively, then renamed over `path`. With a `mode` it's
/// readable by no one else (0600) while it fills and gets `mode` before the
/// rename; without one it's a new file's default (0666 less the umask).
/// Nothing already at the temporary name is ever written through, and a
/// symlink at `path` is refused, not followed or replaced. Its folder is the
/// caller's to vouch for (`write_inside` checks it).
pub fn write_atomically(path: &Path, data: &[u8], mode: Option<u32>) -> io::Result<()> {
    if is_symlink(path) {
        return Err(refused(format!("{} is a symlink", path.display())));
    }
    let temp = temporary_name(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let created = if mode.is_some() { 0o600 } else { 0o666 };
        options.mode(created).custom_flags(libc::O_NOFOLLOW);
    }
    let written = options.open(&temp).and_then(|mut file| {
        file.write_all(data)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.sync_all()
    });
    written
        .and_then(|()| fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
}

/// `write_atomically` to `relative` under `root`, its missing folders made
/// (`create_dirs`): nothing on the way may be a symlink.
pub fn write_inside(
    root: &Path,
    relative: &Path,
    data: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    let path = inside(root, relative)?;
    if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_dirs(root, parent)?;
    }
    write_atomically(&path, data, mode)
}

/// Copy `relative` from `source` to the same place under `destination`:
/// a file, a folder with everything in it, or a symlink copied as a link.
/// No folder on the way, on either side, may be a symlink, and nothing at
/// the destination is replaced (`AlreadyExists`).
pub fn copy_inside(source: &Path, destination: &Path, relative: &Path) -> io::Result<()> {
    let from = inside(source, relative)?;
    let to = inside(destination, relative)?;
    if fs::symlink_metadata(&to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists", to.display()),
        ));
    }
    if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_dirs(destination, parent)?;
    }
    copy_item(&from, &to)
}

/// A copy of a file, link or whole folder, links copied as links, never
/// over anything already at `to`.
pub fn copy_item(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, to);
        #[cfg(not(unix))]
        return Err(refused(format!("{} is a symlink", target.display())));
    }
    if metadata.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_item(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, metadata.permissions())?;
        return Ok(());
    }
    if !metadata.is_file() {
        return Err(refused(format!("{} isn't a regular file", from.display())));
    }
    let mut input = fs::File::open(from)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut output = options.open(to)?;
    io::copy(&mut input, &mut output)?;
    output.set_permissions(metadata.permissions())
}

/// Remove `relative` under `root` and everything in it, when no folder on
/// the way is a symlink (`remove_dir_all` itself never follows one inside).
/// A symlink at `relative` itself is removed as a link. Missing is fine.
pub fn remove_dir_all_inside(root: &Path, relative: &Path) -> io::Result<()> {
    let path = inside(root, relative)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path),
        Ok(_) => fs::remove_file(&path),
    }
}

/// The bytes of `path` when it's a regular file (after symlinks) of at most
/// `limit` bytes. Never blocks on a FIFO and never reads a device without
/// end.
pub fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(refused(format!("{} isn't a regular file", path.display())));
    }
    if meta.len() > limit {
        return Err(refused(format!("{} is too large", path.display())));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(refused(format!("{} is too large", path.display())));
    }
    Ok(bytes)
}

/// `read_limited` of `relative` under `root` when nothing on the way, the
/// file included, is a symlink (`inside`).
pub fn read_inside(root: &Path, relative: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let path = inside(root, relative)?;
    if is_symlink(&path) {
        return Err(refused(format!("{} is a symlink", path.display())));
    }
    read_limited(&path, limit)
}

/// `read_limited` as UTF-8 text.
pub fn read_text_limited(path: &Path, limit: u64) -> io::Result<String> {
    String::from_utf8(read_limited(path, limit)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn inside_refuses_links_and_leaving() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("real")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, root.join("link")).unwrap();
        assert!(inside(&root, Path::new("real/a")).is_ok());
        assert!(inside(&root, Path::new("missing/deeper/a")).is_ok());
        // The last component isn't judged.
        assert!(inside(&root, Path::new("link")).is_ok());
        assert!(inside(&root, Path::new("link/a")).is_err());
        assert!(inside(&root, Path::new("../a")).is_err());
        assert!(inside(&root, Path::new("/etc/passwd")).is_err());
        assert!(inside(&root, Path::new("")).is_err());
    }

    #[test]
    fn writes_never_go_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("victim"), "keep").unwrap();
        // A link as the file, and as a folder on the way.
        symlink(outside.join("victim"), root.join("file")).unwrap();
        symlink(&outside, root.join("folder")).unwrap();
        assert!(write_inside(&root, Path::new("file"), b"x", None).is_err());
        assert!(write_inside(&root, Path::new("folder/victim"), b"x", None).is_err());
        assert!(write_inside(&root, Path::new("folder/new"), b"x", None).is_err());
        assert_eq!(fs::read_to_string(outside.join("victim")).unwrap(), "keep");
        assert!(!outside.join("new").exists());

        write_inside(&root, Path::new("a/b/c.txt"), b"hello", Some(0o640)).unwrap();
        let written = root.join("a/b/c.txt");
        assert_eq!(fs::read_to_string(&written).unwrap(), "hello");
        let mode = fs::metadata(&written).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        // No temporary file left behind.
        assert_eq!(fs::read_dir(root.join("a/b")).unwrap().count(), 1);
    }

    #[test]
    fn copies_and_deletes_stay_inside() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        let outside = dir.path().join("outside");
        fs::create_dir_all(source.join("cfg")).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::create_dir_all(outside.join("victim")).unwrap();
        fs::write(source.join("cfg/.env"), "SECRET=1").unwrap();
        fs::write(outside.join("victim/keep"), "x").unwrap();
        fs::write(outside.join("id_ed25519"), "key").unwrap();

        // The destination's folder is a link out: nothing is copied.
        symlink(&outside, destination.join("cfg")).unwrap();
        assert!(copy_inside(&source, &destination, Path::new("cfg/.env")).is_err());
        assert!(!outside.join(".env").exists());
        fs::remove_file(destination.join("cfg")).unwrap();
        copy_inside(&source, &destination, Path::new("cfg/.env")).unwrap();
        assert_eq!(
            fs::read_to_string(destination.join("cfg/.env")).unwrap(),
            "SECRET=1"
        );
        // The source's folder is a link out: nothing from outside comes in.
        symlink(&outside, source.join("keys")).unwrap();
        assert!(copy_inside(&source, &destination, Path::new("keys/id_ed25519")).is_err());

        // A delete through a linked folder is refused.
        let git = dir.path().join("git");
        fs::create_dir_all(git.join("impulse")).unwrap();
        symlink(&outside, git.join("impulse/tasks")).unwrap();
        assert!(remove_dir_all_inside(&git, Path::new("impulse/tasks/victim")).is_err());
        assert!(outside.join("victim/keep").exists());
        // The link itself goes as a link.
        remove_dir_all_inside(&git, Path::new("impulse/tasks")).unwrap();
        assert!(outside.join("victim/keep").exists());
    }

    #[test]
    fn reads_only_regular_files_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.toml");
        fs::write(&file, "x = 1\n").unwrap();
        assert_eq!(read_text_limited(&file, 100).unwrap(), "x = 1\n");
        assert!(read_limited(&file, 3).is_err());
        assert!(read_limited(Path::new("/dev/zero"), 100).is_err());
        let fifo = dir.path().join("fifo");
        let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read_limited(&fifo, 100).is_err());
        let link = dir.path().join("link");
        symlink("/dev/zero", &link).unwrap();
        assert!(read_limited(&link, 100).is_err());
    }
}
