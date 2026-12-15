//! `RepoReader`, one walk on a kept repository, against the two reads it
//! stands for: `snapshot` and `all_statuses`, each on a repository just
//! opened.

mod common;

use common::messy;
use common::{setup, RemoveOnDrop, TempRepo};
use impulse_git::{all_statuses, snapshot, ChangeStatus, RepoReader, RepoStatus};

#[track_caller]
fn compare(reader: &mut RepoReader, root: &str, context: &str) -> RepoStatus {
    // Line counts are kept by what they depend on, and a rename counted
    // again without the other files may pair up another way: both reads
    // start from the same counts.
    let _ = snapshot(root, true);
    let read = reader.read();
    assert_eq!(read.snapshot, snapshot(root, true), "{context}: snapshot");
    let expected = all_statuses(root, false).unwrap_or_default();
    for (folder, names) in &expected {
        assert_eq!(
            read.statuses.get(folder),
            Some(names),
            "{context}: {folder}"
        );
    }
    assert_eq!(read.statuses.len(), expected.len(), "{context}: folders");
    read
}

#[test]
fn one_walk_reads_what_two_did() {
    setup();
    let repo = TempRepo::create();
    let mut reader = RepoReader::new(&repo.root);
    compare(&mut reader, &repo.root, "unborn");
    messy::build(&repo);
    let read = compare(&mut reader, &repo.root, "messy");
    let snapshot = read.snapshot.unwrap();
    // Every kind is there to compare.
    assert!(snapshot
        .staged
        .iter()
        .any(|c| c.status == ChangeStatus::Renamed));
    assert!(!snapshot.conflicted.is_empty());
    for path in [
        "untracked/deep/two.txt",
        "untracked/nested/",
        "nested/",
        "kept/deep/new/file.txt",
        "src/moved.rs",
    ] {
        assert!(
            snapshot.untracked.iter().any(|c| c.path == path),
            "{path}: {:?}",
            snapshot.untracked
        );
    }
    let root = &read.statuses[&repo.root];
    assert_eq!(root["untracked"], "?");
    assert_eq!(root["only_logs"], "I");
    assert_eq!(root["empty"], "I");
    let src = &read.statuses[&format!("{}/src", repo.root)];
    assert_eq!(src["renamed.rs"], "A");
    assert_eq!(src["moved.rs"], "?", "deleted, and a new file there");
    // From a folder inside it, as the app never asks but could.
    let inside = format!("{}/src", repo.root);
    compare(&mut RepoReader::new(&inside), &inside, "inside");
}

#[test]
fn a_kept_reader_follows_random_changes() {
    setup();
    for seed in 100..116 {
        let repo = TempRepo::create();
        if seed % 4 == 0 {
            repo.git(&["config", "diff.renames", "copies"]).unwrap();
        }
        let mut reader = RepoReader::new(&repo.root);
        messy::random(&repo, seed);
        compare(&mut reader, &repo.root, &format!("seed {seed}"));
        repo.git(&["add", "-A"]).unwrap();
        compare(&mut reader, &repo.root, &format!("seed {seed}, staged"));
        repo.git(&["commit", "-qm", "all"]).unwrap();
        compare(&mut reader, &repo.root, &format!("seed {seed}, committed"));
    }
}

#[test]
fn a_kept_reader_sees_what_changes_under_it() {
    setup();
    let repo = TempRepo::create();
    let mut reader = RepoReader::new(&repo.root);
    repo.commit(&[("a.txt", "a\n"), ("b.txt", "b\r\n")], "one");
    compare(&mut reader, &repo.root, "a commit");

    // An ignore file, in the tree and in the git folder.
    repo.write("out/x.txt", "x\n");
    repo.write("logs/x.txt", "x\n");
    compare(&mut reader, &repo.root, "untracked");
    repo.write(".gitignore", "out/\n");
    let read = compare(&mut reader, &repo.root, "ignored");
    assert_eq!(read.statuses[&repo.root]["out"], "I");
    repo.write(".git/info/exclude", "logs/\n");
    let read = compare(&mut reader, &repo.root, "excluded");
    assert_eq!(read.statuses[&repo.root]["logs"], "I");

    // The configuration: another excludes file, then an upstream.
    repo.write("new.tmp", "x\n");
    let excludes = format!("{}/.git/more-excludes", repo.root);
    repo.write(".git/more-excludes", "*.tmp\n");
    repo.git(&["config", "core.excludesFile", &excludes])
        .unwrap();
    let read = compare(&mut reader, &repo.root, "core.excludesFile");
    assert_eq!(read.statuses[&repo.root]["new.tmp"], "I");
    repo.git(&["branch", "base"]).unwrap();
    repo.git(&["branch", "-u", "base"]).unwrap();
    repo.commit(&[("c.txt", "c\n")], "two");
    let read = compare(&mut reader, &repo.root, "an upstream").snapshot;
    assert_eq!(read.as_ref().unwrap().upstream.as_deref(), Some("base"));
    assert_eq!(read.unwrap().ahead, 1);

    // Packed and pruned.
    repo.git(&["gc", "-q", "--prune=now"]).unwrap();
    repo.write("a.txt", "changed\n");
    compare(&mut reader, &repo.root, "gc");
    repo.commit(&[("d.txt", "d\n")], "three");
    repo.git(&["gc", "-q", "--prune=now"]).unwrap();
    repo.write("a.txt", "changed again\n");
    compare(&mut reader, &repo.root, "gc again");

    // A detached HEAD, a stash, another repository in its place, and none.
    repo.git(&["stash", "-q"]).unwrap();
    repo.git(&["checkout", "-q", "--detach", "HEAD~1"]).unwrap();
    let read = compare(&mut reader, &repo.root, "detached").snapshot;
    assert!(read.as_ref().unwrap().is_detached);
    assert_eq!(read.unwrap().stash_count, 1);
    repo.remove(".git");
    repo.git(&["init", "-q", "-b", "fresh"]).unwrap();
    let read = compare(&mut reader, &repo.root, "made again").snapshot;
    assert_eq!(read.unwrap().branch.as_deref(), Some("fresh"));
    repo.remove(".git");
    assert_eq!(reader.read(), RepoStatus::default());
}

#[test]
fn a_worktree_is_read_as_itself() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a\n")], "one");
    let other = format!("{}-worktree", repo.root);
    let _remove = RemoveOnDrop(other.clone());
    repo.git(&["worktree", "add", "-q", "-b", "task", &other])
        .unwrap();
    let mut reader = RepoReader::new(&other);
    TempRepo::at(&other).write("a.txt", "b\n");
    let read = compare(&mut reader, &other, "worktree").snapshot.unwrap();
    assert_eq!(read.branch.as_deref(), Some("task"));
    assert_eq!(read.unstaged.len(), 1);
}

#[test]
fn many_untracked_files_are_cut_off_alike() {
    setup();
    let repo = TempRepo::create();
    for i in 0..2_100 {
        repo.write(&format!("new{}/{i}.txt", i % 7), "x\n");
    }
    repo.write("new3.txt", "sorts between the folders\n");
    let read = compare(&mut RepoReader::new(&repo.root), &repo.root, "many");
    assert!(read.snapshot.unwrap().untracked_truncated);
}
