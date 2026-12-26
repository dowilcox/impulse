//! `diffs_in_scope`, which diffs a scope once, against what it stands for:
//! `changed_files_in_scope` and a `file_diff` for each file.

use crate::common;

use common::messy::{self, Messy};
use common::{setup, TempRepo};
use impulse_git::operations::{self, OperationError, PatchTarget};
use impulse_git::patch::PatchSelection;
use impulse_git::scoped_diff::{changed_files_in_scope, diffs_in_scope, file_diff, ScopeDiff};
use impulse_git::{ChangeStatus, DiffOptions, DiffScope, FileChange, FileDiff, GitError};

type Files = (Vec<FileChange>, Vec<Result<FileDiff, GitError>>);

fn at_once(root: &str, scope: &DiffScope, options: &DiffOptions) -> Result<Files, GitError> {
    let mut files: Option<Vec<FileChange>> = None;
    let mut diffs = Vec::new();
    diffs_in_scope(root, scope, options, |part| {
        match part {
            ScopeDiff::Files(changes) => {
                assert!(files.is_none() && diffs.is_empty(), "the list comes first");
                files = Some(changes);
            }
            ScopeDiff::Diff(diff) => diffs.push(*diff),
        }
        true
    })?;
    Ok((files.expect("a file list"), diffs))
}

fn one_by_one(root: &str, scope: &DiffScope, options: &DiffOptions) -> Result<Files, GitError> {
    let changes = changed_files_in_scope(root, scope)?;
    let diffs = changes
        .iter()
        .map(|c| file_diff(root, &c.path, c.old_path.as_deref(), scope, options))
        .collect();
    Ok((changes, diffs))
}

/// Compares the two in `scope`, and returns how many files it has.
fn compare(root: &str, scope: &DiffScope, context: &str) -> usize {
    let mut count = 0;
    for options in [
        DiffOptions::default(),
        DiffOptions {
            context_lines: 0,
            ignore_whitespace: true,
        },
        DiffOptions {
            context_lines: 100_000,
            ignore_whitespace: false,
        },
    ] {
        let context = format!("{context}, {scope:?}, {options:?}");
        let (actual, expected) = match (
            at_once(root, scope, &options),
            one_by_one(root, scope, &options),
        ) {
            (Ok(actual), Ok(expected)) => (actual, expected),
            (Err(actual), Err(expected)) => {
                assert_eq!(actual, expected, "{context}");
                continue;
            }
            (actual, expected) => panic!(
                "{context}: {:?} and {:?}",
                actual.map(|_| ()),
                expected.map(|_| ())
            ),
        };
        let names = |changes: &[FileChange]| -> Vec<_> {
            changes
                .iter()
                .map(|c| (c.path.clone(), c.old_path.clone(), c.status))
                .collect()
        };
        assert_eq!(names(&actual.0), names(&expected.0), "{context}");
        assert_eq!(actual.1.len(), expected.1.len(), "{context}");
        for (a, e) in actual.1.iter().zip(&expected.1) {
            let same = a == e;
            let path = e.as_ref().map(|d| d.path.clone());
            assert!(same, "{context}: {path:?}\n{a:#.1200?}\n!=\n{e:#.1200?}");
        }
        count = actual.0.len();
    }
    count
}

#[test]
fn one_diff_of_a_scope_is_each_files_diff() {
    setup();
    let repo = TempRepo::create();
    let Messy { scopes } = messy::build(&repo);
    for scope in scopes {
        let files = compare(&repo.root, &scope, "messy");
        assert!(files > 0, "{scope:?} has nothing to compare");
    }
    // Scopes that can't be read fail alike.
    compare(
        &repo.root,
        &DiffScope::Commit {
            sha: "nothing".into(),
        },
        "missing",
    );
}

#[test]
fn copies_and_their_sources_keep_their_own_diffs() {
    setup();
    let repo = TempRepo::create();
    repo.git(&["config", "diff.renames", "copies"]).unwrap();
    let text: String = (0..40).map(|i| format!("line {i}\n")).collect();
    repo.commit(&[("a.txt", &text)], "one");
    repo.write("a.txt", &text.replace("line 3\n", "line three\n"));
    repo.write("b.txt", &text.replace("line 30\n", "line thirty\n"));
    repo.git(&["add", "."]).unwrap();
    compare(&repo.root, &DiffScope::Staged, "copies");
    let (changes, diffs) =
        at_once(&repo.root, &DiffScope::Staged, &DiffOptions::default()).unwrap();
    assert_eq!(changes[1].old_path.as_deref(), Some("a.txt"));
    let copy = diffs[1].as_ref().unwrap();
    assert!(copy.hunks[0]
        .lines
        .iter()
        .any(|l| l.content == "line thirty"));
}

/// A file replaced by a symlink is deleted and added to git: one changed file
/// here, with both sides, acted on only as a whole.
#[test]
fn a_link_in_a_file_s_place_is_one_file_with_both_sides() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a file\nof two\n"), ("b.txt", "b\n")], "one");
    repo.remove("a.txt");
    std::os::unix::fs::symlink("b.txt", format!("{}/a.txt", repo.root)).unwrap();
    let options = DiffOptions::default();
    for staged in [false, true] {
        if staged {
            repo.git(&["add", "-A"]).unwrap();
        }
        let scope = match staged {
            true => DiffScope::Staged,
            false => DiffScope::Unstaged,
        };
        for scope in [scope, DiffScope::Uncommitted] {
            assert_eq!(compare(&repo.root, &scope, "a link"), 1);
            let (changes, diffs) = at_once(&repo.root, &scope, &options).unwrap();
            assert_eq!(changes[0].status, ChangeStatus::TypeChanged);
            let diff = diffs[0].as_ref().unwrap();
            assert_eq!((diff.added, diff.removed), (1, 2));
            assert_eq!(diff.hunks[0].lines[0].content, "a file");
            assert_eq!(diff.hunks[1].lines[0].content, "b.txt");
            assert_eq!(diff.hunk_ids.len(), 2);
            assert!(diff.whole_file_only().is_some());
            let counted = &changed_files_in_scope(&repo.root, &scope).unwrap()[0];
            assert_eq!((counted.added, counted.removed), (Some(1), Some(2)));
        }
        let (target, scope) = match staged {
            true => (PatchTarget::Unstage, DiffScope::Staged),
            false => (PatchTarget::Stage, DiffScope::Unstaged),
        };
        let diff = file_diff(&repo.root, "a.txt", None, &scope, &options).unwrap();
        let result = operations::apply(
            target,
            &PatchSelection::whole_hunks(&[0]),
            "a.txt",
            None,
            &[(0, diff.hunk_ids[0].clone())].into(),
            &options,
            &repo.root,
        );
        let reason = diff.whole_file_only().unwrap();
        assert_eq!(result, Err(OperationError::Invalid(reason.into())));
    }
}

#[test]
fn a_link_in_a_file_s_place_is_the_same_beside_a_rename() {
    setup();
    let repo = TempRepo::create();
    let text: String = (0..40).map(|i| format!("line {i}\n")).collect();
    repo.commit(
        &[("a.txt", "a file\n"), ("b.txt", "b\n"), ("c.txt", &text)],
        "one",
    );
    // libgit2 sorts a diff again once it has found a rename in it, and the
    // diff of one file has none.
    repo.git(&["mv", "c.txt", "d.txt"]).unwrap();
    for staged in [false, true] {
        repo.remove("a.txt");
        std::os::unix::fs::symlink("b.txt", format!("{}/a.txt", repo.root)).unwrap();
        if staged {
            repo.git(&["add", "-A"]).unwrap();
        }
        for scope in [
            DiffScope::Uncommitted,
            DiffScope::Unstaged,
            DiffScope::Staged,
        ] {
            compare(&repo.root, &scope, &format!("staged: {staged}"));
        }
    }
}

#[test]
fn random_changes_diff_the_same_at_once() {
    setup();
    for seed in 0..12 {
        let repo = TempRepo::create();
        let scopes = messy::random(&repo, seed);
        for scope in scopes {
            compare(&repo.root, &scope, &format!("seed {seed}"));
        }
    }
}

#[test]
fn a_reader_can_stop() {
    setup();
    let repo = TempRepo::create();
    repo.write("a.txt", "a\n");
    repo.write("b.txt", "b\n");
    repo.write("c.txt", "c\n");
    let mut seen = 0;
    diffs_in_scope(
        &repo.root,
        &DiffScope::Unstaged,
        &DiffOptions::default(),
        |part| {
            if let ScopeDiff::Diff(_) = part {
                seen += 1;
            }
            seen < 2
        },
    )
    .unwrap();
    assert_eq!(seen, 2);
}
