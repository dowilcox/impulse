//! What a repository tells Impulse about itself, and what Impulse works out
//! from it (the Swift `ImpulseKit/Project` folder): the project settings
//! (`.impulse/project.toml` and the local `.git/impulse/project.toml`),
//! Project Setup's suggestions and the way it writes them back, each task's
//! own ports and values, its Compose override, the commands for changed
//! dependency files, and folders cloned into new tasks.

pub mod compose_file;
pub mod config;
pub mod dependency_changes;
pub mod detector;
pub mod folder_clone;
pub mod settings_file;
pub mod task_environment;

/// The most of a repository's file read for its settings or suggestions
/// (project.toml, a Compose file, package.json and the like).
pub const FILE_LIMIT: u64 = 1024 * 1024;

/// The bytes of `relative` in `folder`, when it's a regular file of at most
/// [`FILE_LIMIT`] reached through no link: these files come with the
/// repository, which can make them anything.
pub fn read_file(folder: &str, relative: &str) -> Option<Vec<u8>> {
    crate::safe_fs::read_inside(
        std::path::Path::new(folder),
        std::path::Path::new(relative),
        FILE_LIMIT,
    )
    .ok()
}

/// [`read_file`] as UTF-8 text.
pub fn read_text(folder: &str, relative: &str) -> Option<String> {
    String::from_utf8(read_file(folder, relative)?).ok()
}
