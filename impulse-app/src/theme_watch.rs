//! Watches the user themes folder (`impulse_kit::theme::user_themes_dir`) for
//! `.toml` creations, edits, renames, and deletions so custom themes
//! hot-reload without restarting Impulse.
//!
//! Windows and views observe [`ThemeGeneration`] to re-resolve themes and
//! refresh theme pickers whenever the folder changes.

use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{App, Global};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const DEBOUNCE: Duration = Duration::from_millis(100);

/// Monotonic counter incremented whenever `.toml` files in the user themes
/// directory change.
pub struct ThemeGeneration(pub u64);

impl Global for ThemeGeneration {}

/// Current user-themes generation counter (`0` before [`init`] or before any
/// observed change).
pub fn generation(cx: &App) -> u64 {
    cx.try_global::<ThemeGeneration>().map_or(0, |g| g.0)
}

/// Increment [`ThemeGeneration`], prompting every window, `SettingsView`, and
/// `QuickTerminalView` to re-read themes from disk immediately.
pub fn bump(cx: &mut App) {
    let next = generation(cx).wrapping_add(1);
    cx.set_global(ThemeGeneration(next));
}

/// Snapshot of one `.toml` file in the user themes directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ThemeFileStamp {
    pub file_name: String,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub inode: u64,
    pub content_hash: u64,
}

/// Deterministic fingerprint of every `.toml` file in `dir`.
///
/// Returns an empty `Vec` if `dir` does not exist or cannot be read.
/// Non-`.toml` files and subdirectories (even if named `*.toml/`) are ignored.
/// Entries are sorted by `file_name`.
pub(crate) fn themes_dir_fingerprint(dir: &Path) -> Vec<ThemeFileStamp> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut stamps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !has_toml_extension(&path) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(content_hash) = fnv1a_file(&path) else {
            continue;
        };
        stamps.push(ThemeFileStamp {
            file_name: entry.file_name().to_string_lossy().into_owned(),
            len: meta.len(),
            modified: meta.modified().ok(),
            inode: metadata_inode(&meta),
            content_hash,
        });
    }
    stamps.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    stamps
}

fn has_toml_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("toml")
}

fn metadata_inode(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

fn fnv1a_file(path: &Path) -> std::io::Result<u64> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for &byte in &buf[..n] {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Ok(hash)
}

#[cfg(unix)]
type DirIdentity = (u64, u64);

#[cfg(not(unix))]
type DirIdentity = ();

fn dir_identity(dir: &Path) -> Option<DirIdentity> {
    let meta = std::fs::metadata(dir).ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        Some(())
    }
}

/// Start watching the user themes directory and bump [`ThemeGeneration`]
/// whenever `.toml` theme files change.
pub fn init(cx: &mut App) {
    cx.set_global(ThemeGeneration(0));
    let Some(dir) = impulse_kit::theme::user_themes_dir() else {
        return;
    };
    let initial_seen = themes_dir_fingerprint(&dir);
    let (tx, rx) = async_channel::bounded::<()>(1);
    if let Err(error) = std::thread::Builder::new()
        .name("impulse-theme-watch".into())
        .spawn(move || watch_loop(dir, initial_seen, tx, POLL_INTERVAL, DEBOUNCE))
    {
        log::warn!("couldn't spawn themes watcher thread: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(bump);
        }
    })
    .detach();
}

fn sync_watch(
    dir: &Path,
    watcher: &mut Option<RecommendedWatcher>,
    watching: &mut bool,
    watched_dir_id: &mut Option<DirIdentity>,
) {
    let Some(w) = watcher.as_mut() else {
        *watching = false;
        *watched_dir_id = None;
        return;
    };
    match dir_identity(dir) {
        Some(id) => {
            if !*watching || *watched_dir_id != Some(id) {
                if *watching {
                    let _ = w.unwatch(dir);
                }
                match w.watch(dir, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        *watching = true;
                        *watched_dir_id = Some(id);
                    }
                    Err(error) => {
                        log::debug!("couldn't watch themes dir {}: {error}", dir.display());
                        *watching = false;
                        *watched_dir_id = None;
                    }
                }
            }
        }
        None => {
            if *watching {
                let _ = w.unwatch(dir);
                *watching = false;
                *watched_dir_id = None;
            }
        }
    }
}

fn watch_loop(
    dir: PathBuf,
    mut seen: Vec<ThemeFileStamp>,
    tx: async_channel::Sender<()>,
    poll_interval: Duration,
    debounce: Duration,
) {
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(ev_tx)
        .map_err(|error| log::warn!("couldn't watch user themes: {error}"))
        .ok();
    let mut watching = false;
    let mut watched_dir_id = None;

    sync_watch(&dir, &mut watcher, &mut watching, &mut watched_dir_id);

    // Catch anything that changed between initial fingerprinting and attaching
    // the watcher.
    let now = themes_dir_fingerprint(&dir);
    if now != seen {
        seen = now;
        match tx.try_send(()) {
            Ok(()) | Err(async_channel::TrySendError::Full(())) => {}
            Err(async_channel::TrySendError::Closed(())) => return,
        }
    }

    while !tx.is_closed() {
        let got_event = if watcher.is_some() && watching {
            match ev_rx.recv_timeout(poll_interval) {
                Ok(_) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => {
                    watcher = None;
                    watching = false;
                    watched_dir_id = None;
                    std::thread::sleep(poll_interval);
                    false
                }
            }
        } else {
            std::thread::sleep(poll_interval);
            false
        };

        if tx.is_closed() {
            break;
        }

        // Drain bursts (e.g. atomic temp-file + rename writes) before
        // fingerprinting so one save triggers a single reload.
        if got_event && !debounce.is_zero() {
            let deadline = Instant::now() + debounce;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                match ev_rx.recv_timeout(remaining) {
                    Ok(_) => continue,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        watcher = None;
                        watching = false;
                        watched_dir_id = None;
                        break;
                    }
                }
            }
        }

        if tx.is_closed() {
            break;
        }

        sync_watch(&dir, &mut watcher, &mut watching, &mut watched_dir_id);

        let now = themes_dir_fingerprint(&dir);
        if now != seen {
            seen = now;
            match tx.try_send(()) {
                Ok(()) | Err(async_channel::TrySendError::Full(())) => {}
                Err(async_channel::TrySendError::Closed(())) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "impulse-theme-watch-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_directory_returns_empty_fingerprint() {
        let root = TempDir::new("missing");
        let themes = root.path().join("does-not-exist");
        assert!(themes_dir_fingerprint(&themes).is_empty());
    }

    #[test]
    fn creating_directory_and_adding_toml_changes_fingerprint() {
        let root = TempDir::new("create");
        let themes = root.path().join("themes");

        let before = themes_dir_fingerprint(&themes);
        assert!(before.is_empty());

        std::fs::create_dir_all(&themes).unwrap();
        assert_eq!(themes_dir_fingerprint(&themes), before);

        std::fs::write(themes.join("custom.toml"), "bg = \"#112233\"\n").unwrap();
        let after = themes_dir_fingerprint(&themes);
        assert_ne!(after, before);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].file_name, "custom.toml");
    }

    #[test]
    fn modifying_toml_with_same_length_changes_fingerprint() {
        let root = TempDir::new("same-len");
        let path = root.path().join("custom.toml");

        std::fs::write(&path, "bg = \"#112233\"\n").unwrap();
        let before = themes_dir_fingerprint(root.path());
        assert_eq!(before.len(), 1);

        std::fs::write(&path, "bg = \"#445566\"\n").unwrap();
        let after = themes_dir_fingerprint(root.path());
        assert_eq!(after.len(), 1);
        assert_eq!(before[0].len, after[0].len);
        assert_ne!(before[0].content_hash, after[0].content_hash);
        assert_ne!(before, after);
    }

    #[test]
    fn deleting_toml_changes_fingerprint() {
        let root = TempDir::new("delete");
        let path = root.path().join("custom.toml");

        std::fs::write(&path, "bg = \"#112233\"\n").unwrap();
        let before = themes_dir_fingerprint(root.path());
        assert_eq!(before.len(), 1);

        std::fs::remove_file(&path).unwrap();
        let after = themes_dir_fingerprint(root.path());
        assert!(after.is_empty());
        assert_ne!(before, after);
    }

    #[test]
    fn non_toml_files_are_ignored() {
        let root = TempDir::new("non-toml");
        let baseline = themes_dir_fingerprint(root.path());
        assert!(baseline.is_empty());

        std::fs::write(root.path().join(".DS_Store"), "junk").unwrap();
        std::fs::write(root.path().join("notes.txt"), "hello").unwrap();
        std::fs::write(root.path().join(".tmp"), "scratch").unwrap();
        std::fs::write(root.path().join("custom.toml.tmp"), "atomic").unwrap();

        assert_eq!(themes_dir_fingerprint(root.path()), baseline);

        std::fs::write(root.path().join("real.toml"), "bg = \"#112233\"\n").unwrap();
        let with_theme = themes_dir_fingerprint(root.path());
        assert_eq!(with_theme.len(), 1);
        assert_eq!(with_theme[0].file_name, "real.toml");

        // Editing ignored files does not alter the fingerprint.
        std::fs::write(root.path().join("notes.txt"), "updated").unwrap();
        assert_eq!(themes_dir_fingerprint(root.path()), with_theme);
    }

    #[test]
    fn subdirectories_named_toml_are_ignored() {
        let root = TempDir::new("subdir");
        std::fs::create_dir(root.path().join("foo.toml")).unwrap();
        std::fs::write(root.path().join("foo.toml").join("nested.toml"), "x = 1\n").unwrap();

        assert!(themes_dir_fingerprint(root.path()).is_empty());
    }

    #[test]
    fn lowercase_toml_extension_matches_theme_discovery_and_sorts() {
        let root = TempDir::new("case-sort");
        std::fs::write(root.path().join("zeta.toml"), "a = 1\n").unwrap();
        std::fs::write(root.path().join("alpha.toml"), "b = 2\n").unwrap();
        std::fs::write(root.path().join("upper.TOML"), "c = 3\n").unwrap();
        std::fs::write(root.path().join("mixed.Toml"), "d = 4\n").unwrap();

        let names: Vec<String> = themes_dir_fingerprint(root.path())
            .into_iter()
            .map(|s| s.file_name)
            .collect();
        assert_eq!(names, vec!["alpha.toml", "zeta.toml"]);
    }

    #[test]
    fn watch_loop_detects_deferred_dir_creation_edit_delete_and_exits_on_close() {
        let root = TempDir::new("loop");
        let themes = root.path().join("themes");
        let initial_seen = themes_dir_fingerprint(&themes);
        let (tx, rx) = async_channel::bounded::<()>(1);
        let dir = themes.clone();
        let handle = std::thread::spawn(move || {
            watch_loop(
                dir,
                initial_seen,
                tx,
                Duration::from_millis(25),
                Duration::from_millis(15),
            );
        });

        let wait_for_change = |label: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if rx.try_recv().is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out waiting for theme change notification: {label}");
        };

        // Directory created after startup + initial theme file added.
        std::fs::create_dir_all(&themes).unwrap();
        let file = themes.join("campfire.toml");
        std::fs::write(&file, "bg = \"#112233\"\n").unwrap();
        wait_for_change("create");

        // Same-length in-place modification.
        std::fs::write(&file, "bg = \"#445566\"\n").unwrap();
        wait_for_change("modify");

        // Deletion.
        std::fs::remove_file(&file).unwrap();
        wait_for_change("delete");

        // Dropping receiver causes background thread to exit promptly.
        drop(rx);
        handle.join().expect("theme watch thread exited cleanly");
    }
}
