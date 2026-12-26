//! `RepoReader`, one walk on a kept repository, against the two reads it
//! stands for: `snapshot` and `all_statuses`, each on a repository just
//! opened.

use crate::common;

use common::messy;
use common::{setup, RemoveOnDrop, TempRepo};
use impulse_git::scoped_diff::{changed_files_in_scope, file_diff};
use impulse_git::{
    all_statuses, base_content, snapshot, ChangeStatus, DiffOptions, DiffScope, FileChange,
    RepoReader, RepoStatus,
};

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

/// The paths `git status` lists as staged, changed and untracked.
fn by_git(repo: &TempRepo) -> [Vec<String>; 3] {
    let text = repo
        // The branch first, as `git` trims what's before the first letters.
        .git(&["status", "--porcelain", "-b", "-uall", "--no-renames"])
        .unwrap();
    let with = |is: &dyn Fn(char, char) -> bool| {
        let lines = text.lines().skip(1).filter(|line| {
            let mut letters = line.chars();
            is(letters.next().unwrap(), letters.next().unwrap())
        });
        lines.map(|line| line[3..].to_string()).collect()
    };
    [
        with(&|staged, _| staged != ' ' && staged != '?'),
        with(&|_, changed| changed != ' ' && changed != '?'),
        with(&|staged, _| staged == '?'),
    ]
}

/// The files read are those git lists.
#[track_caller]
fn compare_with_git(read: &RepoStatus, repo: &TempRepo, context: &str) {
    let snapshot = read.snapshot.as_ref().expect("a snapshot");
    let paths = |changes: &[FileChange]| -> Vec<String> {
        let mut paths: Vec<_> = changes.iter().map(|c| c.path.clone()).collect();
        paths.sort();
        paths
    };
    let found = [
        paths(&snapshot.staged),
        paths(&snapshot.unstaged),
        paths(&snapshot.untracked),
    ];
    assert_eq!(found, by_git(repo), "{context}");
}

/// Whether the index has the extension `name`.
fn index_has(repo: &TempRepo, name: &[u8; 4]) -> bool {
    let index = std::fs::read(format!("{}/.git/index", repo.root)).unwrap();
    index.windows(4).any(|bytes| bytes == name)
}

#[test]
fn a_sparse_index_is_read() {
    setup();
    let repo = TempRepo::create();
    let deep: Vec<String> = (0..5).map(|i| format!("deep/x/y{i}.txt")).collect();
    let mut files: Vec<(&str, &str)> = deep.iter().map(|path| (path.as_str(), "1\n")).collect();
    files.extend([("keep/z.txt", "1\n"), ("src/b.txt", "1\n")]);
    repo.commit(&files, "one");
    repo.git(&["checkout", "-qb", "other"]).unwrap();
    repo.commit(&[("deep/x/y1.txt", "theirs\n")], "theirs");
    repo.git(&["checkout", "-q", "main"]).unwrap();
    repo.commit(&[("deep/x/y1.txt", "ours\n")], "ours");
    let cone = ["sparse-checkout", "set", "--cone", "--sparse-index", "keep"];
    repo.git(&cone).unwrap();

    // A conflict outside the cone: git writes every entry again.
    assert!(repo.git(&["merge", "-q", "other"]).is_err());
    assert!(!index_has(&repo, b"sdir"));
    let mut reader = RepoReader::new(&repo.root);
    let read = compare(&mut reader, &repo.root, "conflicted");
    assert_eq!(read.snapshot.unwrap().conflicted.len(), 1);

    // Resolved, its folders are single entries, which libgit2 can't read.
    repo.write("deep/x/y1.txt", "resolved\n");
    repo.git(&["add", "--sparse", "."]).unwrap();
    repo.git(&["commit", "-qm", "merged"]).unwrap();
    repo.git(&["sparse-checkout", "reapply"]).unwrap();
    assert!(index_has(&repo, b"sdir"));
    repo.write("keep/z.txt", "edited\n");
    repo.write("keep/new.txt", "new\n");
    for context in ["sparse", "sparse, again"] {
        let read = compare(&mut reader, &repo.root, context);
        compare_with_git(&read, &repo, context);
        assert_eq!(read.snapshot.unwrap().unstaged.len(), 1, "{context}");
    }
    repo.git(&["add", "keep/z.txt"]).unwrap();
    assert!(index_has(&repo, b"sdir"));
    repo.write("keep/z.txt", "edited more\n");
    let read = compare(&mut reader, &repo.root, "sparse, staged");
    compare_with_git(&read, &repo, "sparse, staged");
    let snapshot = read.snapshot.unwrap();
    assert_eq!((snapshot.staged.len(), snapshot.unstaged.len()), (1, 1));
    // So do its diffs and an editor's marks.
    let z = format!("{}/keep/z.txt", repo.root);
    assert_eq!(base_content(&z).as_deref(), Some("edited\n"));
    for (scope, line) in [
        (DiffScope::Staged, "edited"),
        (DiffScope::Unstaged, "edited more"),
    ] {
        let files = changed_files_in_scope(&repo.root, &scope).unwrap();
        assert!(files.iter().any(|f| f.path == "keep/z.txt"), "{scope:?}");
        let options = DiffOptions::default();
        let diff = file_diff(&repo.root, "keep/z.txt", None, &scope, &options).unwrap();
        assert_eq!(diff.hunks[0].lines[1].content, line, "{scope:?}");
    }
    repo.git(&["reset", "-q", "keep/z.txt"]).unwrap();

    // And back to one it can.
    repo.git(&["sparse-checkout", "disable"]).unwrap();
    let read = compare(&mut reader, &repo.root, "disabled");
    assert_eq!(read.snapshot.unwrap().unstaged.len(), 1);
}

/// The files a sparse checkout leaves out aren't deleted ones, in a plain
/// index either.
#[test]
fn files_a_sparse_checkout_leaves_out_arent_deleted() {
    setup();
    let repo = TempRepo::create();
    repo.commit(
        &[
            ("keep/a.txt", "1\n"),
            ("keep/b.txt", "2\n"),
            ("out/c.txt", "3\n"),
            ("out/deep/d.txt", "4\n"),
        ],
        "one",
    );
    let cone = ["sparse-checkout", "set", "--cone", "--no-sparse-index"];
    repo.git(&[&cone[..], &["keep"]].concat()).unwrap();
    assert!(!index_has(&repo, b"sdir"));
    let mut reader = RepoReader::new(&repo.root);
    let read = compare(&mut reader, &repo.root, "clean");
    compare_with_git(&read, &repo, "clean");
    assert!(read.statuses.is_empty(), "{:?}", read.statuses);

    repo.write("keep/a.txt", "edited\n");
    repo.remove("keep/b.txt");
    let read = compare(&mut reader, &repo.root, "changed");
    compare_with_git(&read, &repo, "changed");
    let files = |scope: &DiffScope| -> Vec<String> {
        let files = changed_files_in_scope(&repo.root, scope).unwrap();
        files.into_iter().map(|file| file.path).collect()
    };
    for scope in [DiffScope::Uncommitted, DiffScope::Unstaged] {
        assert_eq!(files(&scope), ["keep/a.txt", "keep/b.txt"], "{scope:?}");
    }

    // One removed from the index is gone, left out or not.
    repo.git(&["rm", "-q", "--sparse", "--cached", "out/c.txt"])
        .unwrap();
    let read = compare(&mut reader, &repo.root, "removed");
    compare_with_git(&read, &repo, "removed");
    assert_eq!(files(&DiffScope::Staged), ["out/c.txt"]);
    let all = files(&DiffScope::Uncommitted);
    assert_eq!(all, ["keep/a.txt", "keep/b.txt", "out/c.txt"]);
}

#[test]
fn a_split_index_is_read() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")], "1");
    let mut reader = RepoReader::new(&repo.root);
    compare(&mut reader, &repo.root, "whole");
    repo.git(&["update-index", "--split-index"]).unwrap();
    assert!(index_has(&repo, b"link"));
    compare(&mut reader, &repo.root, "split");
    // An entry replaced in the shared index has no path in this one.
    repo.write("b.txt", "changed\n");
    repo.git(&["add", "b.txt"]).unwrap();
    repo.write("a.txt", "changed\n");
    for context in ["split, staged", "split, again"] {
        let read = compare(&mut reader, &repo.root, context);
        compare_with_git(&read, &repo, context);
        let snapshot = read.snapshot.unwrap();
        assert_eq!(snapshot.staged[0].path, "b.txt", "{context}");
        assert_eq!(snapshot.unstaged[0].path, "a.txt", "{context}");
    }
    repo.git(&["update-index", "--no-split-index"]).unwrap();
    let read = compare(&mut reader, &repo.root, "whole again");
    assert_eq!(read.snapshot.unwrap().staged.len(), 1);
}

#[test]
fn an_index_that_goes_is_gone() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a\n")], "one");
    let mut reader = RepoReader::new(&repo.root);
    compare(&mut reader, &repo.root, "there");
    repo.remove(".git/index");
    let read = compare(&mut reader, &repo.root, "gone");
    assert_eq!(read.snapshot.unwrap().staged.len(), 1);
}

#[test]
fn ahead_and_behind_follow_a_clone_made_deeper() {
    setup();
    let origin = TempRepo::create();
    for i in 0..6 {
        origin.commit(&[("a.txt", &format!("{i}\n"))], &format!("{i}"));
    }
    origin
        .git(&["checkout", "-q", "-b", "side", "HEAD~3"])
        .unwrap();
    origin.commit(&[("b.txt", "b\n")], "side");
    let clone = format!("{}-clone", origin.root);
    let _remove = RemoveOnDrop(clone.clone());
    let url = format!("file://{}", origin.root);
    let shallow = ["clone", "-q", "--depth=2", "--no-single-branch"];
    origin
        .git(&[&shallow[..], &["-b", "main", &url, &clone]].concat())
        .unwrap();
    let repo = TempRepo::at(&clone);
    repo.git(&["branch", "-q", "-u", "origin/side"]).unwrap();
    let mut reader = RepoReader::new(&clone);
    let counts = |read: RepoStatus| {
        let snapshot = read.snapshot.unwrap();
        (snapshot.ahead, snapshot.behind)
    };
    let shallow = counts(compare(&mut reader, &clone, "shallow"));
    repo.git(&["fetch", "-q", "--deepen=1"]).unwrap();
    compare(&mut reader, &clone, "deeper");
    repo.git(&["fetch", "-q", "--unshallow"]).unwrap();
    let whole = counts(compare(&mut reader, &clone, "whole"));
    assert_eq!(whole, (3, 1));
    assert_ne!(shallow, whole, "the boundary was in the way");
}
