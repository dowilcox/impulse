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
fn matches_multi_token_workspace_filter_case_insensitively() {
    let fields = ["impulse", "feature/forecast-cache", "Claude Code"];
    assert!(matches_filter_query("", &fields));
    assert!(matches_filter_query("   ", &fields));
    assert!(matches_filter_query("IMPULSE", &fields));
    assert!(matches_filter_query("forecast claude", &fields));
    assert!(!matches_filter_query("forecast codex", &fields));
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
