//! Repositories with every kind of change at once, to compare two ways of
//! reading the same thing.

use super::TempRepo;
use impulse_git::DiffScope;

pub struct Messy {
    /// Every scope, all with changes in them.
    pub scopes: Vec<DiffScope>,
}

fn lines(name: &str, count: usize) -> String {
    (0..count).map(|i| format!("{name} line {i}\n")).collect()
}

/// `path` as a symlink to `target`, in place of what's there.
fn link(repo: &TempRepo, path: &str, target: &str) {
    let path = format!("{}/{path}", repo.root);
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(target, &path).unwrap();
}

fn make_dir(repo: &TempRepo, path: &str) {
    std::fs::create_dir_all(std::path::Path::new(&repo.root).join(path)).unwrap();
}

/// Renames, binary, large, long and truncated files, files without a final
/// newline, untracked and ignored files and folders (empty ones too), a
/// nested repository, symlinks where files were and a file where a symlink
/// was, odd names, and a merge conflict; staged, unstaged, committed and stashed.
pub fn build(repo: &TempRepo) -> Messy {
    let long = lines("long", 32_000);
    let wide = "x".repeat(25_000);
    let huge = "0123456789abcdef\n".repeat(80_000);
    repo.commit(
        &[
            (".gitignore", "ignored/\n*.log\n"),
            (".gitattributes", "*.dat binary\n"),
            ("src/edited.rs", &lines("edited", 60)),
            ("src/both.rs", &lines("both", 60)),
            ("src/moved.rs", &lines("moved", 60)),
            ("src/moved_and_edited.rs", &lines("moved and edited", 60)),
            ("src/moved_huge.txt", &huge),
            ("src/deleted.rs", &lines("deleted", 20)),
            ("src/deleted_huge.txt", &huge.replace('a', "b")),
            ("src/deleted_staged.rs", &lines("deleted staged", 20)),
            ("src/uncached/only.rs", &lines("uncached", 20)),
            ("src/link.txt", "soon a link\n"),
            ("src/link_staged.txt", "soon a staged link\n"),
            ("src/link_committed.txt", "soon a committed link\n"),
            ("src/no newline.txt", "one\ntwo"),
            ("src/spaces.txt", "a b\nc d\n"),
            ("src/été.txt", "un\n"),
            ("long.txt", &long),
            ("wide.txt", "narrow\n"),
            ("attributed.dat", "one\n"),
            ("conflict.txt", "base\n"),
            ("kept/deep/down/file.txt", "kept\n"),
        ],
        "base",
    );
    repo.write_bytes("image.bin", b"\0\x01\x02one");
    repo.write_bytes("large.bin", &b"\0\x01".repeat(700_000));
    repo.git(&["add", "."]).unwrap();
    repo.git(&["commit", "-qm", "binaries"]).unwrap();

    // A branch to compare with, and to conflict with later.
    repo.git(&["checkout", "-qb", "other"]).unwrap();
    repo.commit(&[("conflict.txt", "theirs\n")], "theirs");
    repo.git(&["checkout", "-q", "main"]).unwrap();
    repo.commit(&[("conflict.txt", "ours\n")], "ours");

    // A commit with renames, deletions and large files.
    repo.git(&["mv", "src/moved_huge.txt", "src/renamed_huge.txt"])
        .unwrap();
    repo.git(&["mv", "long.txt", "longer.txt"]).unwrap();
    repo.write("longer.txt", &long.replace("long line 1", "longer line 1"));
    repo.git(&["rm", "-q", "src/deleted_huge.txt"]).unwrap();
    repo.write_bytes("large.bin", &b"\0\x02".repeat(700_000));
    repo.write_bytes("added.bin", b"\0added");
    repo.write("added_huge.txt", &huge.replace('c', "d"));
    repo.write("attributed.dat", "two\n");
    repo.write("new.dat", "new\n");
    link(repo, "src/link_committed.txt", "edited.rs");
    repo.git(&["add", "."]).unwrap();
    repo.git(&["commit", "-qm", "large changes"]).unwrap();

    // A stash with an untracked file in it.
    repo.write("src/edited.rs", &lines("stashed", 60));
    repo.write("stashed_untracked.txt", "kept in the stash\n");
    repo.git(&["stash", "push", "-q", "-u"]).unwrap();

    // Conflicted, then everything staged and unstaged on top of it.
    assert!(repo.git(&["merge", "-q", "other"]).is_err());
    repo.write(
        "src/edited.rs",
        &lines("edited", 60)
            .replace("edited line 10\n", "edited line ten\n")
            .replace("edited line 50\n", ""),
    );
    repo.write(
        "src/both.rs",
        &lines("both", 60).replace("both line 5\n", "both line five\n"),
    );
    repo.git(&["add", "src/both.rs"]).unwrap();
    repo.write(
        "src/both.rs",
        &lines("both", 60).replace("both line 40\n", "both line forty\n"),
    );
    repo.git(&["mv", "src/moved.rs", "src/renamed.rs"]).unwrap();
    repo.git(&["mv", "src/moved_and_edited.rs", "aaa_renamed_and_edited.rs"])
        .unwrap();
    repo.write(
        "aaa_renamed_and_edited.rs",
        &lines("moved and edited", 60).replace("line 7\n", "line seven\n"),
    );
    repo.git(&["add", "aaa_renamed_and_edited.rs"]).unwrap();
    repo.write(
        "aaa_renamed_and_edited.rs",
        &lines("moved and edited", 60).replace("line 8\n", "line eight\n"),
    );
    std::fs::remove_file(format!("{}/src/deleted.rs", repo.root)).unwrap();
    repo.git(&["rm", "-q", "src/deleted_staged.rs"]).unwrap();
    repo.git(&["rm", "-q", "--cached", "src/uncached/only.rs"])
        .unwrap();
    // Where a renamed file was, an untracked one.
    repo.write("src/moved.rs", "something else\n");
    link(repo, "src/link.txt", "edited.rs");
    link(repo, "src/link_staged.txt", "both.rs");
    repo.remove("src/link_committed.txt");
    repo.write("src/link_committed.txt", "a file again\n");
    repo.git(&["add", "src/link_staged.txt", "src/link_committed.txt"])
        .unwrap();
    repo.write("src/no newline.txt", "one\ntwo\n");
    repo.write("src/spaces.txt", "a  b\nc d\n");
    repo.write("src/été.txt", "deux\n");
    repo.write("longer.txt", &long.replace("long line 2", "longer line 2"));
    repo.write("wide.txt", &wide);
    repo.write("attributed.dat", "three\n");
    repo.write_bytes("image.bin", b"\0\x01\x02two");
    repo.write_bytes("large.bin", &b"\0\x03".repeat(700_000));
    repo.write("staged_new.txt", "staged\n");
    repo.write("staged_huge.txt", &huge.replace('e', "f"));
    repo.git(&["rm", "-q", "added_huge.txt"]).unwrap();
    repo.git(&["add", "staged_new.txt", "staged_huge.txt"])
        .unwrap();
    untracked(repo);
    repo.git(&["update-ref", "refs/impulse/test", "HEAD~1"])
        .unwrap();

    let sha = |revision: &str| repo.git(&["rev-parse", revision]).unwrap();
    Messy {
        scopes: vec![
            DiffScope::Uncommitted,
            DiffScope::Unstaged,
            DiffScope::Staged,
            DiffScope::Branch {
                base: "other".into(),
            },
            DiffScope::Commit { sha: "HEAD".into() },
            // The first commit, with no parent.
            DiffScope::Commit { sha: sha("HEAD~3") },
            DiffScope::Range {
                from: sha("HEAD~3"),
                to: "HEAD".into(),
            },
            DiffScope::Stash { index: 0 },
            DiffScope::Snapshot {
                from: "refs/impulse/test".into(),
                to: None,
            },
            DiffScope::Snapshot {
                from: "refs/impulse/test".into(),
                to: Some("HEAD".into()),
            },
        ],
    }
}

/// Untracked and ignored files and folders, some of them empty.
fn untracked(repo: &TempRepo) {
    repo.write("untracked.txt", "untracked\n");
    repo.write("untracked/one.txt", "one\n");
    repo.write("untracked/deep/two.txt", "two\n");
    repo.write("untracked/deep/noise.log", "log\n");
    repo.write("only_logs/noise.log", "log\n");
    repo.write("ignored/one.txt", "one\n");
    repo.write("kept/noise.log", "log\n");
    repo.write("kept/deep/new/file.txt", "new\n");
    make_dir(repo, "empty");
    make_dir(repo, "kept/deep/empty");
    make_dir(repo, "untracked/empty");
    repo.write("nested/file.txt", "nested\n");
    let nested = format!("{}/nested", repo.root);
    repo.git(&["init", "-q", &nested]).unwrap();
    repo.write("untracked/nested/file.txt", "nested\n");
    let nested = format!("{}/untracked/nested", repo.root);
    repo.git(&["init", "-q", &nested]).unwrap();
}

/// A repository after random edits, moves, deletions and staging, the same
/// for the same seed, and the scopes to look at it in.
pub fn random(repo: &TempRepo, seed: u64) -> Vec<DiffScope> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let name = |i: usize| format!("d{}/e{}/f{i}.txt", i % 4, i % 3);
    repo.write(".gitignore", "*.log\nout/\n");
    for i in 0..24 {
        repo.write(&name(i), &lines(&format!("file {}", i % 8), 10 + i));
    }
    repo.git(&["add", "."]).unwrap();
    repo.git(&["commit", "-qm", "one"]).unwrap();
    for round in 0..2 {
        for _ in 0..30 {
            let i = next(30);
            let path = name(i);
            let full = format!("{}/{path}", repo.root);
            let exists = std::path::Path::new(&full).is_file();
            match next(9) {
                0 | 1 => {
                    let text = std::fs::read_to_string(&full).unwrap_or_default();
                    let cut = next(text.lines().count() + 1);
                    let mut edited: Vec<String> = text.lines().map(str::to_string).collect();
                    edited.insert(cut, format!("edit {}", next(1000)));
                    repo.write(&path, &(edited.join("\n") + "\n"));
                }
                2 if exists => std::fs::remove_file(&full).unwrap(),
                3 if exists => {
                    let to = format!("moved/g{}/{}.txt", next(3), next(1000));
                    make_dir(repo, "moved/g0");
                    make_dir(repo, "moved/g1");
                    make_dir(repo, "moved/g2");
                    let _ = repo.git(&["mv", &path, &to]);
                }
                4 => {
                    let _ = repo.git(&["add", "-A", "--", &path]);
                }
                5 => {
                    let _ = repo.git(&["rm", "-q", "--cached", "--", &path]);
                }
                6 => repo.write(&format!("new{}/n{}/x.txt", next(3), next(3)), "new\n"),
                7 => repo.write(&format!("new{}/n{}/x.log", next(5), next(3)), "log\n"),
                _ => make_dir(repo, &format!("new{}/n{}", next(6), next(3))),
            }
        }
        if round == 0 {
            repo.git(&["add", "-A", "d0", "d1"]).unwrap();
            repo.git(&["commit", "-q", "--allow-empty", "-m", "two"])
                .unwrap();
        }
    }
    vec![
        DiffScope::Uncommitted,
        DiffScope::Unstaged,
        DiffScope::Staged,
        DiffScope::Commit { sha: "HEAD".into() },
        DiffScope::Snapshot {
            from: "HEAD~1".into(),
            to: None,
        },
    ]
}
