//! Ignored files and nested repositories in a working tree, checked against
//! `git check-ignore`, and reads in folders that aren't trusted running
//! nothing the repository names (`IgnoredFilesTests.swift`).

use crate::common;

use std::time::{Duration, SystemTime};

use common::{git_overrides, setup, RemoveOnDrop, TempRepo};
use impulse_git::cli::restricted_environment;
use impulse_git::file_index::{self, DEFAULT_LIMIT};
use impulse_git::ignored::{ignored_entries, ignored_entry_list, nested_repositories};
use impulse_git::operations;

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items
}

#[test]
fn lists_ignored_files_and_whole_folders() {
    setup();
    let repo = TempRepo::create();
    repo.commit(
        &[
            (".gitignore", ".env\nnode_modules/\n*.log\n"),
            ("a.txt", "a\n"),
        ],
        "commit",
    );
    assert!(ignored_entries(&repo.root, false).is_empty());

    repo.write(".env", "SECRET=1\n");
    repo.write("node_modules/pkg/index.js", "x\n");
    repo.write("web/debug.log", "x\n");
    repo.write("notes.txt", "untracked, not ignored\n");
    let entries = ignored_entries(&repo.root, false);
    assert_eq!(
        sorted(entries.clone()),
        [".env", "node_modules/", "web/debug.log"]
    );
    // The oracle: git itself says each one is ignored, and the untracked file
    // that isn't stays out.
    for entry in &entries {
        assert_eq!(&repo.git(&["check-ignore", entry]).unwrap(), entry);
    }
    assert!(repo.git(&["check-ignore", "notes.txt"]).is_err());
}

#[test]
fn lists_repositories_inside_the_checkout() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a\n")], "commit");
    for path in ["clone", "deps/inner/lib"] {
        let nested = TempRepo::at(format!("{}/{path}", repo.root));
        std::fs::create_dir_all(&nested.root).unwrap();
        nested.git(&["init", "-q", "-b", "main"]).unwrap();
        nested.commit(&[("x.txt", "x\n")], "commit");
    }
    repo.write("plain/untracked.txt", "x\n");
    assert_eq!(
        nested_repositories(&repo.root, false).map(sorted),
        Some(vec!["clone/".into(), "deps/inner/lib/".into()])
    );
}

#[test]
fn lists_checked_out_submodules_and_committed_repositories() {
    setup();
    let lib = TempRepo::create();
    let repo = TempRepo::create();
    let task = format!("{}-task", repo.root);
    let _cleanup = RemoveOnDrop(task.clone());
    lib.commit(&[("lib.txt", "lib\n")], "commit");
    repo.commit(&[("a.txt", "a\n")], "commit");
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &lib.root,
        "sub",
    ])
    .unwrap();
    repo.git(&["commit", "-q", "-m", "add sub"]).unwrap();
    // A task: in a linked worktree, a submodule's repository lives in the
    // worktree's own git folder, which removing the worktree deletes.
    repo.git(&["worktree", "add", "-q", "-b", "task", &task])
        .unwrap();
    assert_eq!(
        nested_repositories(&task, false),
        Some(vec![]),
        "not checked out: an empty folder"
    );
    let worktree = TempRepo::at(task.as_str());
    worktree
        .git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "-q",
            "--init",
        ])
        .unwrap();
    TempRepo::at(format!("{task}/sub")).commit(&[("unpushed.txt", "work\n")], "unpushed");
    assert_eq!(nested_repositories(&task, false), Some(vec!["sub/".into()]));

    // A repository committed as a gitlink, with no .gitmodules.
    let embedded = TempRepo::at(format!("{}/embedded", repo.root));
    std::fs::create_dir_all(&embedded.root).unwrap();
    embedded.git(&["init", "-q", "-b", "main"]).unwrap();
    embedded.commit(&[("x.txt", "x\n")], "commit");
    repo.git(&["add", "embedded"]).unwrap();
    repo.git(&["commit", "-q", "-m", "embed"]).unwrap();
    assert_eq!(
        nested_repositories(&repo.root, false).map(sorted),
        Some(vec!["embedded/".into(), "sub/".into()])
    );
}

#[test]
fn a_configuration_that_cant_be_read_isnt_read_around() {
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "a\n")], "commit");
    assert!(restricted_environment(&repo.root, &git_overrides()).is_some());
    std::fs::write(repo.path(".git/config"), "[broken\n").unwrap();
    assert!(restricted_environment(&repo.root, &git_overrides()).is_none());
    assert_eq!(
        nested_repositories(&repo.root, false),
        None,
        "not knowing isn't \"none\""
    );
    assert_eq!(ignored_entry_list(&repo.root, false), None);
}

/// A repository whose own configuration names programs (an fsmonitor hook,
/// a clean filter), as a downloaded one can.
fn hostile_repository() -> (TempRepo, String, RemoveOnDrop, RemoveOnDrop) {
    setup();
    let repo = TempRepo::create();
    let ran = format!("{}-ran", repo.root);
    let hook = format!("{}-hook.sh", repo.root);
    std::fs::write(
        &hook,
        format!("#!/bin/sh\necho fsmonitor >> '{ran}'\nexit 1\n"),
    )
    .unwrap();
    set_executable(&hook);
    repo.write(".gitattributes", "*.txt filter=evil\n");
    repo.commit(&[("a.txt", "a\n")], "commit");
    repo.git(&[
        "config",
        "filter.evil.clean",
        &format!("echo filter >> '{ran}'; cat"),
    ])
    .unwrap();
    repo.git(&["config", "core.fsmonitor", &hook]).unwrap();
    (repo, ran.clone(), RemoveOnDrop(ran), RemoveOnDrop(hook))
}

/// What ran during `body`; the file's timestamp moved first, so git status
/// has to look at its content (through the clean filter).
fn what_ran(repo: &TempRepo, ran: &str, age: u64, body: impl FnOnce()) -> Vec<String> {
    let _ = std::fs::remove_file(ran);
    std::fs::File::options()
        .write(true)
        .open(repo.path("a.txt"))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(age))
        .unwrap();
    body();
    let text = std::fs::read_to_string(ran).unwrap_or_default();
    let mut lines: Vec<String> = text
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    lines.sort();
    lines.dedup();
    lines
}

#[test]
fn reads_in_a_folder_that_isnt_trusted_run_nothing_the_repository_names() {
    let (repo, ran, _ran, _hook) = hostile_repository();
    assert!(what_ran(&repo, &ran, 3600, || {
        ignored_entries(&repo.root, false);
    })
    .is_empty());
    assert!(what_ran(&repo, &ran, 7200, || {
        nested_repositories(&repo.root, false);
    })
    .is_empty());
    assert!(what_ran(&repo, &ran, 10800, || {
        file_index::files(&repo.root, DEFAULT_LIMIT, false);
    })
    .is_empty());
    // The oracle: in a trusted folder git does run them.
    assert_eq!(
        what_ran(&repo, &ran, 14400, || {
            ignored_entries(&repo.root, true);
        }),
        ["filter", "fsmonitor"]
    );
}

#[test]
fn a_merge_check_in_a_folder_that_isnt_trusted_runs_no_merge_driver() {
    setup();
    let repo = TempRepo::create();
    let ran = format!("{}-merge-ran", repo.root);
    let _cleanup = RemoveOnDrop(ran.clone());
    repo.commit(
        &[
            (".gitattributes", "*.txt merge=evil\n"),
            ("a.txt", "1\n2\n3\n"),
        ],
        "base",
    );
    repo.git(&[
        "config",
        "merge.evil.driver",
        &format!("echo driver >> '{ran}'; false"),
    ])
    .unwrap();
    repo.git(&["switch", "-q", "-c", "side"]).unwrap();
    repo.commit(&[("a.txt", "1\n2\nside\n")], "side");
    repo.git(&["switch", "-q", "main"]).unwrap();
    repo.commit(&[("a.txt", "main\n2\n3\n")], "main");

    assert!(!operations::is_merged("side", "main", &repo.root, false));
    assert!(!std::path::Path::new(&ran).exists());
    // The oracle: trusted, git does run it.
    operations::is_merged("side", "main", &repo.root, true);
    assert!(std::path::Path::new(&ran).exists());
}

fn set_executable(path: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn blame_and_diffs_in_a_folder_that_isnt_trusted_run_no_diff_driver() {
    setup();
    let repo = TempRepo::create();
    let ran = format!("{}-diff-ran", repo.root);
    let _cleanup = RemoveOnDrop(ran.clone());
    repo.commit(
        &[(".gitattributes", "*.txt diff=evil\n"), ("a.txt", "a\n")],
        "base",
    );
    repo.commit(&[("a.txt", "a\nb\n")], "more");
    let script = format!("echo ran >> '{ran}'; cat \"$1\"");
    repo.git(&[
        "config",
        "diff.evil.textconv",
        &format!("sh -c '{script}' -"),
    ])
    .unwrap();
    // The oracle: git's own blame and diff run it.
    repo.git(&["blame", "--porcelain", "--", "a.txt"]).unwrap();
    assert!(std::path::Path::new(&ran).exists());
    std::fs::remove_file(&ran).unwrap();

    // Impulse's blame never asks for the converted text.
    assert_eq!(impulse_git::git_blame::blame("a.txt", &repo.root).len(), 2);
    assert!(!std::path::Path::new(&ran).exists());

    // A diff with the restricted environment refuses rather than runs it,
    // and so does an external diff command.
    let restricted = restricted_environment(&repo.root, &git_overrides()).unwrap();
    let diff = |env: &std::collections::HashMap<String, String>| {
        impulse_git::cli::run(
            &["diff", "HEAD~1"],
            &repo.root,
            impulse_git::cli::RunOptions {
                environment: Some(env),
                ..Default::default()
            },
        )
    };
    assert!(diff(&restricted).is_err());
    repo.git(&["config", "--unset", "diff.evil.textconv"])
        .unwrap();
    repo.git(&["config", "diff.external", &format!("sh -c '{script}' -")])
        .unwrap();
    let restricted = restricted_environment(&repo.root, &git_overrides()).unwrap();
    assert!(diff(&restricted).is_err());
    assert!(!std::path::Path::new(&ran).exists());
}

#[test]
fn a_conflict_prediction_in_a_folder_that_isnt_trusted_runs_no_merge_driver() {
    setup();
    let repo = TempRepo::create();
    let ran = format!("{}-predict-ran", repo.root);
    let _cleanup = RemoveOnDrop(ran.clone());
    repo.commit(
        &[
            (".gitattributes", "*.txt merge=evil\n"),
            ("a.txt", "1\n2\n3\n"),
        ],
        "base",
    );
    repo.git(&[
        "config",
        "merge.evil.driver",
        &format!("echo driver >> '{ran}'; false"),
    ])
    .unwrap();
    repo.git(&["switch", "-q", "-c", "side"]).unwrap();
    repo.commit(&[("a.txt", "1\n2\nside\n")], "side");
    repo.git(&["switch", "-q", "main"]).unwrap();
    repo.commit(&[("a.txt", "main\n2\n3\n")], "main");

    assert_eq!(
        operations::predict_conflicts("main", "side", &repo.root, false),
        Some(vec!["a.txt".to_string()])
    );
    assert!(!std::path::Path::new(&ran).exists());
    // The oracle: trusted, git does run it.
    operations::predict_conflicts("main", "side", &repo.root, true);
    assert!(std::path::Path::new(&ran).exists());
}

#[test]
fn snapshots_and_pruning_in_a_folder_that_isnt_trusted_run_no_hook() {
    use impulse_git::safety;
    setup();
    let repo = TempRepo::create();
    repo.commit(&[("a.txt", "1\n")], "base");
    let ran = format!("{}-hook-ran", repo.root);
    let _cleanup = RemoveOnDrop(ran.clone());
    let hook = repo.path(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\necho ran >> '{ran}'\n")).unwrap();
    set_executable(&hook.to_string_lossy());
    repo.write("a.txt", "2\n");

    assert!(safety::create_with("turn", &repo.root, safety::CHECKPOINT_PREFIX, false).is_ok());
    assert!(safety::working_tree_commit(&repo.root, false).is_some());
    assert_eq!(
        safety::prune(
            &repo.root,
            safety::CHECKPOINT_PREFIX,
            0,
            safety::DEFAULT_MAX_AGE,
            false
        )
        .len(),
        1
    );
    assert!(
        !std::path::Path::new(&ran).exists(),
        "an untrusted snapshot ran the repository's hook"
    );
    // The oracle: trusted, git runs it.
    assert!(safety::create_with("turn", &repo.root, safety::CHECKPOINT_PREFIX, true).is_ok());
    assert!(std::path::Path::new(&ran).exists());
}

#[test]
fn reads_in_a_folder_that_isnt_trusted_fetch_no_missing_object() {
    setup();
    let server = TempRepo::create();
    server
        .git(&["config", "uploadpack.allowFilter", "true"])
        .unwrap();
    server.commit(&[("a.txt", "1\n")], "one");
    server.commit(&[("a.txt", "1\n2\n")], "two");
    let parent = common::temp_dir("impulse-git-promisor");
    let _parent = RemoveOnDrop(parent.clone());
    let client_root = format!("{parent}/client");
    common::run_git(
        &parent,
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            &format!("file://{}", server.root),
            &client_root,
        ],
        None,
        &common::environment(),
    )
    .unwrap();
    let client = TempRepo::at(client_root.clone());
    // The promisor remote's upload-pack is a program the repository names.
    let ran = format!("{parent}/upload-pack-ran");
    let program = format!("{parent}/upload-pack");
    std::fs::write(
        &program,
        format!("#!/bin/sh\ntouch '{ran}'\nexec git-upload-pack \"$@\"\n"),
    )
    .unwrap();
    set_executable(&program);
    client
        .git(&["config", "remote.origin.uploadpack", &program])
        .unwrap();

    // Blame needs the first commit's blob, which the clone left out.
    let restricted = restricted_environment(&client.root, &git_overrides()).unwrap();
    let blamed = impulse_git::cli::run(
        &["blame", "--porcelain", "--", "a.txt"],
        &client.root,
        impulse_git::cli::RunOptions {
            environment: Some(&restricted),
            ..Default::default()
        },
    );
    assert!(blamed.is_err());
    assert!(!std::path::Path::new(&ran).exists());
    // Each half on its own holds too: older git ignores GIT_NO_LAZY_FETCH,
    // and then no transport is allowed.
    let mut transport_only = restricted.clone();
    transport_only.remove("GIT_NO_LAZY_FETCH");
    let blamed = impulse_git::cli::run(
        &["blame", "--porcelain", "--", "a.txt"],
        &client.root,
        impulse_git::cli::RunOptions {
            environment: Some(&transport_only),
            ..Default::default()
        },
    );
    assert!(blamed.is_err());
    assert!(!std::path::Path::new(&ran).exists());

    // The oracle: git itself fetches it, running the program.
    client
        .git(&["blame", "--porcelain", "--", "a.txt"])
        .unwrap();
    assert!(std::path::Path::new(&ran).exists());
}

#[test]
fn a_transport_the_repository_allows_stays_refused_where_reads_arent_trusted() {
    setup();
    let repo = TempRepo::create();
    let marker_dir = common::temp_dir("impulse-git-ext");
    let _marker_dir = RemoveOnDrop(marker_dir.clone());
    let ran = format!("{marker_dir}/ran");
    // `ext::` runs its command; `%` stands for a space in it.
    let remote = format!("ext::sh -c touch% {ran}");
    // The repository turns the transport back on for itself, which would
    // outrank protocol.allow=never.
    repo.git(&["config", "protocol.ext.allow", "always"])
        .unwrap();
    repo.git(&["config", "protocol.file.allow", "always"])
        .unwrap();
    repo.git(&["remote", "add", "evil", &remote]).unwrap();

    let restricted = restricted_environment(&repo.root, &git_overrides()).unwrap();
    // Older git ignores GIT_NO_LAZY_FETCH: the transports alone must hold.
    let mut transport_only = restricted.clone();
    transport_only.remove("GIT_NO_LAZY_FETCH");
    for (environment, target) in [
        (&restricted, remote.as_str()),
        (&transport_only, remote.as_str()),
        (&transport_only, "evil"),
    ] {
        let listed = impulse_git::cli::run(
            &["ls-remote", target],
            &repo.root,
            impulse_git::cli::RunOptions {
                environment: Some(environment),
                timeout: Some(Duration::from_secs(15)),
                ..Default::default()
            },
        );
        assert!(listed.is_err(), "{target}");
        assert!(
            !std::path::Path::new(&ran).exists(),
            "an untrusted read ran the ext:: remote's command"
        );
    }

    // The oracle: with the repository's own configuration, git runs it.
    let _ = repo.git(&["ls-remote", "evil"]);
    assert!(std::path::Path::new(&ran).exists());
}

#[test]
fn history_in_a_folder_that_isnt_trusted_fetches_no_missing_object() {
    setup();
    let server = TempRepo::create();
    server
        .git(&["config", "uploadpack.allowFilter", "true"])
        .unwrap();
    server.commit(&[("a.txt", "1\n")], "one");
    server.commit(&[("a.txt", "1\n2\n"), ("b.txt", "b\n")], "two");
    let parent = common::temp_dir("impulse-git-promisor-log");
    let _parent = RemoveOnDrop(parent.clone());
    let client_root = format!("{parent}/client");
    common::run_git(
        &parent,
        &[
            "clone",
            "-q",
            "--filter=tree:0",
            &format!("file://{}", server.root),
            &client_root,
        ],
        None,
        &common::environment(),
    )
    .unwrap();
    let client = TempRepo::at(client_root.clone());
    let ran = format!("{parent}/upload-pack-ran");
    let program = format!("{parent}/upload-pack");
    std::fs::write(
        &program,
        format!("#!/bin/sh\ntouch '{ran}'\nexec git-upload-pack \"$@\"\n"),
    )
    .unwrap();
    set_executable(&program);
    client
        .git(&["config", "remote.origin.uploadpack", &program])
        .unwrap();

    // A file's history needs the first commit's trees, which the clone
    // left out.
    use impulse_git::history_query::HistoryQuery;
    use impulse_git::log::{self, LogScope};
    let query = HistoryQuery::default();
    let _ = log::entries(
        &client.root,
        &LogScope::Head,
        Some("a.txt"),
        &query,
        0,
        50,
        false,
    );
    let _ = log::fork_point(&client.root, 100, false);
    let _ = log::details(&client.root, "HEAD~1", false);
    assert!(!std::path::Path::new(&ran).exists());

    // The oracle: trusted, git fetches them, running the program.
    let history = log::entries(
        &client.root,
        &LogScope::Head,
        Some("a.txt"),
        &query,
        0,
        50,
        true,
    )
    .unwrap();
    assert_eq!(history.len(), 2);
    assert!(std::path::Path::new(&ran).exists());
}
