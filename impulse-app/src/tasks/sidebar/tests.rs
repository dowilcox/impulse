use super::*;

#[test]
fn formats_compact_elapsed_durations() {
    assert_eq!(format_elapsed_compact(0), "0s");
    assert_eq!(format_elapsed_compact(15), "15s");
    assert_eq!(format_elapsed_compact(59), "59s");
    assert_eq!(format_elapsed_compact(60), "1m");
    assert_eq!(format_elapsed_compact(3599), "59m");
    assert_eq!(format_elapsed_compact(3600), "1h");
    assert_eq!(format_elapsed_compact(86_400), "1d");
}

#[test]
fn pluralizes_apps_running_label() {
    assert_eq!(apps_running_label(0), "0 apps running");
    assert_eq!(apps_running_label(1), "1 app running");
    assert_eq!(apps_running_label(3), "3 apps running");
}

#[test]
fn switcher_trailing_meta_prioritizes_attention_then_branch_then_tab_count() {
    // Attention pill takes precedence over both branch name and tab count.
    assert_eq!(
        switcher_trailing_meta("main", 3, 2),
        SwitcherTrailingMeta::Attention(2)
    );
    assert_eq!(
        switcher_trailing_meta("", 1, 1),
        SwitcherTrailingMeta::Attention(1)
    );

    // Git branch name displays when there are no waiting items.
    assert_eq!(
        switcher_trailing_meta("plan/custom-models", 4, 0),
        SwitcherTrailingMeta::Branch("plan/custom-models".into())
    );

    // Non-git folders and Scratch fall back to tab count.
    assert_eq!(
        switcher_trailing_meta("", 3, 0),
        SwitcherTrailingMeta::TabCount(3)
    );
    assert_eq!(
        switcher_trailing_meta("   ", 1, 0),
        SwitcherTrailingMeta::TabCount(1)
    );
}

#[test]
fn partitions_active_hero_group_and_switcher_groups_with_other_count() {
    // Groups: [0: pulseboard], [1: impulse, 2: task-a], [3: SolidCraft, 4: task-b], [5: Scratch]
    let groups = vec![vec![0], vec![1, 2], vec![3, 4], vec![5]];

    // Active primary workspace promotes its entire group (primary + child task) to hero.
    let partitioned = partition_workspace_groups(groups.clone(), 1);
    assert_eq!(partitioned.hero, Some((1, vec![1, 2])));
    assert_eq!(
        partitioned.others,
        vec![(0, vec![0]), (2, vec![3, 4]), (3, vec![5])]
    );
    assert_eq!(partitioned.other_count, 4);

    // Active child task promotes the same repository group to hero.
    let partitioned = partition_workspace_groups(groups.clone(), 2);
    assert_eq!(partitioned.hero, Some((1, vec![1, 2])));
    assert_eq!(
        partitioned.others,
        vec![(0, vec![0]), (2, vec![3, 4]), (3, vec![5])]
    );
    assert_eq!(partitioned.other_count, 4);

    // Single group yields 0 other workspaces so the SWITCH WORKSPACE section hides.
    let partitioned = partition_workspace_groups(vec![vec![0, 1]], 0);
    assert_eq!(partitioned.hero, Some((0, vec![0, 1])));
    assert!(partitioned.others.is_empty());
    assert_eq!(partitioned.other_count, 0);

    // Empty workspace list stays empty.
    let partitioned = partition_workspace_groups(Vec::new(), 0);
    assert_eq!(partitioned.hero, None);
    assert!(partitioned.others.is_empty());
    assert_eq!(partitioned.other_count, 0);
}

#[test]
fn picks_most_specific_single_line_agent_summary() {
    assert_eq!(
        agent_summary_text(
            Some("\n  Run cargo test  \nsecond line"),
            Some("Bash"),
            Some("Working"),
            Some("Fix cache"),
            "zsh",
            "Claude Code",
        ),
        "Run cargo test"
    );
    assert_eq!(
        agent_summary_text(None, None, None, Some("Fix cache"), "zsh", "Claude Code"),
        "Fix cache"
    );
    assert_eq!(
        agent_summary_text(None, None, None, None, "  ", "Codex"),
        "Codex"
    );
}

fn item(group: &str, is_task: bool) -> (String, bool) {
    (group.to_string(), is_task)
}

#[test]
fn normalized_groups_keeps_primary_workspace_first() {
    let items = vec![
        item("repo-a", true),
        item("repo-b", false),
        item("repo-a", false),
        item("repo-a", true),
    ];
    assert_eq!(normalized_groups(&items), vec![vec![2, 0, 3], vec![1]]);
}

#[test]
fn move_workspace_order_moves_primary_as_whole_group_and_children_within_group() {
    // [repo-a (primary), task-1, task-2, repo-b (primary)]
    let items = vec![
        item("repo-a", false),
        item("repo-a", true),
        item("repo-a", true),
        item("repo-b", false),
    ];
    // Primary moves the whole group past repo-b in one step.
    assert_eq!(move_workspace_order(&items, 0, -1), None);
    assert_eq!(move_workspace_order(&items, 0, 1), Some(vec![3, 0, 1, 2]));
    // Second group moves above repo-a group.
    assert_eq!(move_workspace_order(&items, 3, -1), Some(vec![3, 0, 1, 2]));
    assert_eq!(move_workspace_order(&items, 3, 1), None);
    // Child tasks reorder only among child slots (1..len).
    assert_eq!(move_workspace_order(&items, 1, -1), None);
    assert_eq!(move_workspace_order(&items, 1, 1), Some(vec![0, 2, 1, 3]));
    assert_eq!(move_workspace_order(&items, 2, -1), Some(vec![0, 2, 1, 3]));
    assert_eq!(move_workspace_order(&items, 2, 1), None);
}

#[test]
fn drop_workspace_order_handles_groups_children_and_ends() {
    // [repo-a (primary), task-1, task-2, repo-b (primary), scratch]
    let items = vec![
        item("repo-a", false),
        item("repo-a", true),
        item("repo-a", true),
        item("repo-b", false),
        item("scratch", false),
    ];
    // Dragging repo-a down onto repo-b lands after repo-b.
    assert_eq!(
        drop_workspace_order(&items, 0, 3),
        Some(vec![3, 0, 1, 2, 4])
    );
    // Dragging scratch up onto repo-a lands before repo-a.
    assert_eq!(
        drop_workspace_order(&items, 4, 0),
        Some(vec![4, 0, 1, 2, 3])
    );
    // Dragging scratch up onto a child task of repo-a moves scratch to repo-a's group slot.
    assert_eq!(
        drop_workspace_order(&items, 4, 1),
        Some(vec![4, 0, 1, 2, 3])
    );
    // Dragging task-2 onto task-1 swaps them inside repo-a.
    assert_eq!(
        drop_workspace_order(&items, 2, 1),
        Some(vec![0, 2, 1, 3, 4])
    );
    // Dragging task-2 onto its own parent header moves it to first child slot.
    assert_eq!(
        drop_workspace_order(&items, 2, 0),
        Some(vec![0, 2, 1, 3, 4])
    );
    // Dragging task-1 (already first child) onto parent header is a no-op.
    assert_eq!(drop_workspace_order(&items, 1, 0), None);
    // Dragging primary onto its own child is a no-op.
    assert_eq!(drop_workspace_order(&items, 0, 1), None);
    // Dropping into empty space at bottom moves group to end.
    assert_eq!(
        drop_workspace_at_end_order(&items, 0),
        Some(vec![3, 4, 0, 1, 2])
    );
    assert_eq!(drop_workspace_at_end_order(&items, 4), None);
}

fn mock_request(
    kind: RequestKind,
    requester: &str,
    repository: Option<&str>,
) -> PendingRequestSummary {
    PendingRequestSummary {
        id: 1,
        created_at: std::time::Instant::now(),
        kind,
        title: "Request".into(),
        requester: requester.into(),
        repository: repository.map(str::to_string),
        summary: None,
        review_label: "Review…",
        approve_label: Some("Approve"),
        decline_label: "Decline",
    }
}

#[test]
fn classifies_workspace_activity_across_requests_finishes_agents_and_ports() {
    let req_new = mock_request(
        RequestKind::NewTask,
        "Antigravity in impulse",
        Some("/repo"),
    );
    let req_msg = mock_request(
        RequestKind::SendMessage,
        "Antigravity in impulse",
        Some("/repo"),
    );

    // Queued requests classify as NeedsAction with combined contextual subtitle.
    let multi = classify_workspace_activity(&[&req_new, &req_msg], &[], &[], &[], 0, 0, 0);
    assert_eq!(multi.bucket, ActivityScopeBucket::NeedsAction);
    assert_eq!(multi.waiting, 2);
    assert_eq!(
        multi.waiting_subtitle.as_deref(),
        Some("Antigravity · new task & message")
    );

    // Pending TaskFinish tab classifies as NeedsAction even with zero terminal agents.
    let finish_only = classify_workspace_activity(&[], &[Some("Claude Code")], &[], &[], 0, 0, 0);
    assert_eq!(finish_only.bucket, ActivityScopeBucket::NeedsAction);
    assert_eq!(finish_only.waiting, 1);
    assert_eq!(
        finish_only.waiting_subtitle.as_deref(),
        Some("Claude Code · finish task")
    );

    // Blocked agent with permission detail -> "Codex · permission".
    let perm = classify_workspace_activity(&[], &[], &[("Codex", true)], &[], 0, 0, 0);
    assert_eq!(perm.bucket, ActivityScopeBucket::NeedsAction);
    assert_eq!(perm.waiting, 1);
    assert_eq!(perm.waiting_subtitle.as_deref(), Some("Codex · permission"));

    // Blocked agent without permission detail -> "Codex · needs input".
    let input = classify_workspace_activity(&[], &[], &[("Codex", false)], &[], 0, 0, 0);
    assert_eq!(
        input.waiting_subtitle.as_deref(),
        Some("Codex · needs input")
    );

    // Held message behind draft -> "Codex · held message".
    let held = classify_workspace_activity(&[], &[], &[], &["Codex"], 0, 0, 0);
    assert_eq!(held.bucket, ActivityScopeBucket::NeedsAction);
    assert_eq!(held.waiting, 1);
    assert_eq!(
        held.waiting_subtitle.as_deref(),
        Some("Codex · held message")
    );

    // Working, finished, or dev-server ports without waiting classify as Active.
    let working_only = classify_workspace_activity(&[], &[], &[], &[], 1, 0, 0);
    assert_eq!(working_only.bucket, ActivityScopeBucket::Active);
    assert_eq!(working_only.waiting_subtitle, None);

    let finished_only = classify_workspace_activity(&[], &[], &[], &[], 0, 2, 0);
    assert_eq!(finished_only.bucket, ActivityScopeBucket::Active);

    let port_only = classify_workspace_activity(&[], &[], &[], &[], 0, 0, 1);
    assert_eq!(port_only.bucket, ActivityScopeBucket::Active);

    // Zero waiting, working, finished, and ports classify as Idle.
    let idle = classify_workspace_activity(&[], &[], &[], &[], 0, 0, 0);
    assert_eq!(idle.bucket, ActivityScopeBucket::Idle);
    assert_eq!(idle.waiting, 0);
    assert_eq!(idle.waiting_subtitle, None);
}

#[test]
fn request_matches_workspace_by_canonical_root_primary_fallback_and_requester() {
    let req_repo = mock_request(
        RequestKind::NewTask,
        "Claude Code in impulse",
        Some("/repo"),
    );
    let open_both = vec!["/repo".to_string(), "/repo.worktrees/task-1".to_string()];

    // Matches the primary checkout root, and does not double-count onto a child worktree.
    assert!(request_matches_workspace(
        &req_repo,
        "/repo",
        "impulse",
        &open_both,
        true,
        Some("/repo")
    ));
    assert!(!request_matches_workspace(
        &req_repo,
        "/repo.worktrees/task-1",
        "task-1",
        &open_both,
        false,
        Some("/repo")
    ));

    // When only a worktree is open (main checkout not open), the group primary claims it.
    let only_worktree = vec!["/repo.worktrees/task-1".to_string()];
    assert!(request_matches_workspace(
        &req_repo,
        "/repo.worktrees/task-1",
        "task-1",
        &only_worktree,
        true,
        Some("/repo")
    ));

    // When request.repository is None, matches by requester name.
    let req_no_repo = mock_request(RequestKind::SendMessage, "Codex in trailhead", None);
    assert!(request_matches_workspace(
        &req_no_repo,
        "/trailhead",
        "trailhead",
        &["/trailhead".to_string()],
        true,
        Some("/trailhead")
    ));
    assert!(!request_matches_workspace(
        &req_no_repo,
        "/other",
        "other",
        &["/other".to_string()],
        true,
        Some("/other")
    ));
}

#[test]
fn activity_idle_collapse_starts_expanded_and_toggles() {
    let mut collapsed = false;
    assert!(!collapsed, "idle chip cloud starts expanded");
    assert!(toggle_activity_idle_collapsed(&mut collapsed));
    assert!(collapsed);
    assert!(!toggle_activity_idle_collapsed(&mut collapsed));
    assert!(!collapsed);
}
