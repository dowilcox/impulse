//! The saved replies the user cleared from Agent Activity, in the
//! repository's `.git/impulse/cleared-replies.json`, and which saved
//! replies belong to a task that's archived. Both only hide replies there:
//! `replies.json` stays as it is, as agents read it (`impulse tasks reply`,
//! get_task_reply).

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::task_messages::{self, SavedReply};
use crate::git::ended_tasks::EndedTask;
use crate::git::task_registry::{join, TaskRegistry};
use crate::safe_fs;

const FILE: &str = "cleared-replies.json";

/// The most of the file that's read back.
const LIMIT: u64 = 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct Cleared {
    replies: Vec<String>,
}

/// What tells a saved reply from every other, also from one that has the
/// same id from another run.
pub fn key(reply: &SavedReply) -> String {
    format!(
        "{}:{}:{}:{}",
        reply.sent, reply.id, reply.sender_root, reply.target_folder
    )
}

pub fn path(common_git_directory: &str) -> String {
    join(&TaskRegistry::directory(common_git_directory), FILE)
}

/// The keys of the replies cleared in a repository; none when the file is
/// missing or unreadable. Refuses symlinks under `.git/impulse`.
pub fn load(common_git_directory: &str) -> HashSet<String> {
    safe_fs::read_inside(
        Path::new(common_git_directory),
        &Path::new("impulse").join(FILE),
        LIMIT,
    )
    .ok()
    .and_then(|data| serde_json::from_slice::<Cleared>(&data).ok())
    .map(|saved| saved.replies.into_iter().collect())
    .unwrap_or_default()
}

/// Clear the replies with these keys. Keys of replies the repository no
/// longer keeps are dropped, so the file stays as small as `replies.json`
/// is long; if `replies.json` cannot be read or parsed, existing cleared
/// keys are preserved rather than pruned. Written through nothing planted
/// in `.git/impulse`.
pub fn clear(common_git_directory: &str, keys: impl IntoIterator<Item = String>) -> io::Result<()> {
    static CHANGING: Mutex<()> = Mutex::new(());
    let _changing = CHANGING.lock();
    let mut cleared = load(common_git_directory);
    cleared.extend(keys);
    let replies: Vec<String> = match task_messages::load_saved_replies(common_git_directory) {
        Ok(Some(saved)) => {
            let mut seen = HashSet::new();
            saved
                .iter()
                .map(key)
                .filter(|k| cleared.contains(k) && seen.insert(k.clone()))
                .collect()
        }
        Ok(None) => Vec::new(),
        Err(_) => {
            let mut kept: Vec<String> = cleared.into_iter().collect();
            kept.sort();
            kept
        }
    };
    let data = serde_json::to_vec_pretty(&Cleared { replies })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let common = Path::new(common_git_directory);
    safe_fs::create_dirs(common, Path::new("impulse"))?;
    safe_fs::write_inside(common, &Path::new("impulse").join(FILE), &data, Some(0o600))
}

/// Whether a reply was to or from a task that's archived. A later task may
/// take the same folder: what was sent since is that one's.
pub fn is_from_archived_task(reply: &SavedReply, ended: &[EndedTask]) -> bool {
    ended.iter().any(|task| {
        (task.path == reply.target_folder || task.path == reply.sender_root)
            && reply.sent <= u64::try_from(task.archived.timestamp()).unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::task_messages::{Reply, TurnEnd};

    fn reply(id: &str, sent: u64, target: &str) -> SavedReply {
        SavedReply {
            id: id.into(),
            sender_root: "/r/main".into(),
            sender_label: "main".into(),
            target_folder: target.into(),
            target_name: "fix".into(),
            target_is_main: false,
            agent: "Codex".into(),
            body: "Status?".into(),
            reply: Reply {
                text: Some("Done.".into()),
                ended: TurnEnd::Finished,
            },
            sent,
            answered: sent + 5,
        }
    }

    fn repository() -> (tempfile::TempDir, String) {
        let folder = tempfile::tempdir().unwrap();
        let common = folder.path().canonicalize().unwrap();
        std::fs::create_dir_all(common.join("impulse")).unwrap();
        let common = common.to_string_lossy().into_owned();
        (folder, common)
    }

    #[test]
    fn clearing_hides_replies_for_good_and_deletes_nothing() {
        let (_folder, common) = repository();
        let (old, new) = (reply("m1", 100, "/r/a"), reply("m1", 200, "/r/b"));
        task_messages::save_reply(&common, old.clone()).unwrap();
        clear(&common, [key(&old)]).unwrap();
        task_messages::save_reply(&common, new.clone()).unwrap();

        // Read again from the file, as after a restart.
        let cleared = load(&common);
        assert!(cleared.contains(&key(&old)));
        assert!(!cleared.contains(&key(&new)));
        // Agents still read both.
        let replies = task_messages::saved_replies(&common);
        assert_eq!(replies.len(), 2);
        assert!(task_messages::saved_reply(&replies, "/r/main", "/r/a").is_some());

        // A second clear keeps the first one's.
        clear(&common, [key(&new)]).unwrap();
        assert_eq!(load(&common).len(), 2);
    }

    #[test]
    fn a_later_answer_from_the_same_workspace_shows_again() {
        let (_folder, common) = repository();
        let first = reply("m1", 100, "/r/a");
        task_messages::save_reply(&common, first.clone()).unwrap();
        clear(&common, [key(&first)]).unwrap();
        // It takes the first one's place, whose key is forgotten.
        let second = reply("m2", 300, "/r/a");
        task_messages::save_reply(&common, second.clone()).unwrap();
        assert!(!load(&common).contains(&key(&second)));
        clear(&common, []).unwrap();
        assert!(load(&common).is_empty());
    }

    #[test]
    fn replies_of_archived_tasks_are_told_by_folder() {
        let ended = [EndedTask {
            path: "/r/a".into(),
            branch: "a".into(),
            archived: chrono::Utc::now(),
            merged_into: None,
            commit: None,
            branch_deleted: false,
        }];
        assert!(is_from_archived_task(&reply("m1", 1, "/r/a"), &ended));
        assert!(!is_from_archived_task(&reply("m1", 1, "/r/b"), &ended));
        // A new task in the archived one's folder.
        let since = chrono::Utc::now().timestamp() as u64 + 60;
        assert!(!is_from_archived_task(&reply("m1", since, "/r/a"), &ended));
        let mut from = reply("m1", 1, "/r/b");
        from.sender_root = "/r/a".into();
        assert!(is_from_archived_task(&from, &ended));
    }

    #[test]
    fn clear_preserves_keys_on_corrupt_replies_and_deduplicates_non_adjacent() {
        let (_folder, common) = repository();
        let a = reply("m1", 100, "/r/a");
        let b = reply("m2", 200, "/r/b");
        // Write non-adjacent duplicate keys directly into replies.json.
        let dup_json = serde_json::json!({ "replies": [&a, &b, &a] });
        std::fs::write(
            task_messages::saved_replies_path(&common),
            serde_json::to_vec(&dup_json).unwrap(),
        )
        .unwrap();
        clear(&common, [key(&a), key(&b)]).unwrap();
        let raw: Cleared =
            serde_json::from_slice(&std::fs::read(path(&common)).unwrap()).unwrap();
        assert_eq!(raw.replies, vec![key(&a), key(&b)]);

        // Corrupt replies.json: clear must not prune existing cleared keys.
        std::fs::write(task_messages::saved_replies_path(&common), b"{not json").unwrap();
        clear(&common, ["extra:key".into()]).unwrap();
        let kept = load(&common);
        assert!(kept.contains(&key(&a)));
        assert!(kept.contains(&key(&b)));
        assert!(kept.contains("extra:key"));

        // Missing replies.json still prunes stale keys.
        std::fs::remove_file(task_messages::saved_replies_path(&common)).unwrap();
        clear(&common, []).unwrap();
        assert!(load(&common).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn load_refuses_symlinks() {
        let (folder, common) = repository();
        let outside = folder.path().join("outside.json");
        std::fs::write(&outside, r#"{"replies":["k1"]}"#).unwrap();
        std::os::unix::fs::symlink(&outside, path(&common)).unwrap();
        assert!(load(&common).is_empty());
    }
}
