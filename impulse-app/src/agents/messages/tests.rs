use super::*;

#[test]
fn messages_lose_control_characters_but_keep_their_lines() {
    assert_eq!(cleaned("a\r\nb\tc\x1b[31m\x07"), "a\nb\tc[31m");
}

#[test]
fn turn_ends_become_replies() {
    let stopped = turn_reply(&AgentHook::Stopped, "Stop", Some("Done."));
    assert_eq!(
        stopped,
        Some(Reply {
            text: Some("Done.".into()),
            ended: TurnEnd::Finished
        })
    );
    assert_eq!(
        turn_reply(
            &AgentHook::Stopped,
            "session.execution.interrupted",
            Some("x")
        )
        .map(|r| r.ended),
        Some(TurnEnd::Interrupted)
    );
    assert_eq!(
        turn_reply(&AgentHook::Failed("429".into()), "StopFailure", None).map(|r| r.ended),
        Some(TurnEnd::Failed("429".into()))
    );
    assert_eq!(
        turn_reply(
            &AgentHook::Failed("429\x1b]52;c;eA==\x07\r\nlimit".into()),
            "StopFailure",
            None
        )
        .map(|r| r.ended),
        Some(TurnEnd::Failed("429]52;c;eA==\nlimit".into()))
    );
    assert_eq!(
        turn_reply(&AgentHook::PromptSubmitted, "UserPromptSubmit", None),
        None
    );
    assert_eq!(
        turn_reply(&AgentHook::AwaitingSubagents, "Stop", None),
        None
    );
    // Printed in the sender's terminal: no escape sequence survives.
    let reply = turn_reply(&AgentHook::Stopped, "Stop", Some("ok\x1b]52;c;eA==\x07"));
    assert_eq!(reply.and_then(|r| r.text).as_deref(), Some("ok]52;c;eA=="));
}

#[test]
fn what_the_user_allowed_ends_with_the_agent() {
    with(|s| s.allowances.allow("allowed-pane", "/r"));
    sender_changed("allowed-pane");
    assert!(!with(|s| s.allowances.is_allowed("allowed-pane", "/r")));
    with(|s| s.allowances.allow("allowed-pane", "/r"));
    agent_gone("allowed-pane", "quit");
    assert!(!with(|s| s.allowances.is_allowed("allowed-pane", "/r")));
}

fn queue(pane: &str, sender: &str) -> String {
    with(|s| {
        s.mailbox.add(
            NewMessage {
                sender: sender.into(),
                sender_label: "Pi in workspace a (a task of r)".into(),
                sender_root: "/r/a".into(),
                target: pane.into(),
                target_folder: format!("/r/{pane}"),
                target_name: pane.into(),
                target_is_main: false,
                agent: "Claude Code".into(),
                body: "Check this".into(),
                mode: Mode::FollowUp,
            },
            true,
            SystemTime::now(),
        )
    })
}

#[test]
fn a_stop_hook_delivers_what_waits_and_the_next_stop_answers_it() {
    let id = queue("stop-pane", "sender");
    let reason = hook_event(
        "stop-pane",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("earlier work"),
    );
    assert!(reason.unwrap().contains("Check this"));
    // The text of the Stop that delivered it isn't its reply.
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Delivered
    );
    assert_eq!(
        hook_event(
            "stop-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            Some("Checked.")
        ),
        None
    );
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Answered(Reply {
            text: Some("Checked.".into()),
            ended: TurnEnd::Finished
        })
    );
}

#[test]
fn a_stop_hook_delivers_a_note_that_nothing_answers() {
    with(|s| {
        s.mailbox.add_note(
            "note-pane",
            "Claude Code",
            "/r/fix",
            "fix",
            "It was archived.",
            SystemTime::now(),
        )
    });
    let stop = || {
        hook_event(
            "note-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            None,
        )
    };
    assert!(stop().unwrap().starts_with("Note from Impulse"));
    assert_eq!(stop(), None);
    // Stopped with Esc after a note, a message that comes next isn't
    // taken for one whose turn was stopped.
    assert!(!with(|s| s.prompted.contains("note-pane")));
}

#[test]
fn an_archive_request_that_ends_unanswered_leaves_the_note_to_come() {
    let asked = |folder: &str| with(|s| s.answering_archive.get(folder).cloned());
    drop(Answering::start("/r/declined".into(), Some("p".into())));
    assert_eq!(asked("/r/declined"), None);
    let answering = Answering::start("/r/archived".into(), Some("p".into()));
    answering.answered();
    drop(answering);
    assert_eq!(asked("/r/archived").as_deref(), Some("p"));
}

#[test]
fn stop_hooks_give_up_after_a_run_of_blocks() {
    for _ in 0..STOP_BLOCKS {
        queue("busy-pane", "sender");
        assert!(hook_event(
            "busy-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            None
        )
        .is_some());
    }
    queue("busy-pane", "sender");
    assert_eq!(
        hook_event(
            "busy-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            None
        ),
        None,
        "left for typing once the agent stops"
    );
    // A tool call starts the count over.
    hook_event("busy-pane", Some("claude"), "PostToolUse", None, None);
    assert!(hook_event(
        "busy-pane",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        None
    )
    .is_some());
}

#[test]
fn a_second_prompt_means_the_turn_was_stopped() {
    let id = queue("esc-pane", "sender");
    with(|s| s.mailbox.delivered(&id));
    let prompt = Some(&AgentHook::PromptSubmitted);
    hook_event("esc-pane", Some("claude"), "UserPromptSubmit", prompt, None);
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Delivered
    );
    hook_event("esc-pane", Some("claude"), "UserPromptSubmit", prompt, None);
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Answered(Reply {
            text: None,
            ended: TurnEnd::Interrupted
        })
    );
}

#[test]
fn antigravitys_stop_continues_with_what_waits_and_the_next_stop_answers() {
    let id = queue("agy-pane", "sender");
    let stop = |message| {
        hook_event(
            "agy-pane",
            Some("agy"),
            "Stop",
            Some(&AgentHook::Stopped),
            message,
        )
    };
    assert!(stop(Some("earlier work")).unwrap().contains("Check this"));
    // The call to the model that carries on is no new turn: the
    // message isn't taken for one that was stopped.
    hook_event(
        "agy-pane",
        Some("agy"),
        "PreInvocation",
        Some(&AgentHook::PromptSubmitted),
        None,
    );
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Delivered
    );
    assert_eq!(stop(Some("Checked.")), None);
    assert_eq!(
        with(|s| s.mailbox.get(&id).unwrap().state.clone()),
        State::Answered(Reply {
            text: Some("Checked.".into()),
            ended: TurnEnd::Finished
        })
    );
    // Stopped with Esc: Antigravity's own Stop says so.
    let second = queue("agy-pane", "sender");
    with(|s| s.mailbox.delivered(&second));
    hook_event(
        "agy-pane",
        Some("agy"),
        "Stop",
        Some(&AgentHook::Interrupted),
        None,
    );
    assert_eq!(
        with(|s| s.mailbox.get(&second).unwrap().state.clone()),
        State::Answered(Reply {
            text: None,
            ended: TurnEnd::Interrupted
        })
    );
}

#[test]
fn antigravitys_blocks_count_until_the_user_starts_a_turn() {
    let stop = || {
        hook_event(
            "agy-blocks",
            Some("agy"),
            "Stop",
            Some(&AgentHook::Stopped),
            None,
        )
    };
    let carry_on = || {
        hook_event(
            "agy-blocks",
            Some("agy"),
            "PreInvocation",
            Some(&AgentHook::PromptSubmitted),
            None,
        )
    };
    for _ in 0..STOP_BLOCKS {
        queue("agy-blocks", "sender");
        assert!(stop().is_some());
        carry_on();
    }
    queue("agy-blocks", "sender");
    assert_eq!(stop(), None, "left for typing once the agent stops");
    // The user's next prompt starts the count over; a later call to
    // the model in the turn doesn't.
    hook_event(
        "agy-blocks",
        Some("agy"),
        "PreInvocation",
        Some(&AgentHook::UsedTool(None)),
        None,
    );
    assert_eq!(stop(), None);
    carry_on();
    assert!(stop().is_some());
}

#[test]
fn codex_notify_doesnt_answer_once_its_stop_hook_does() {
    let id = queue("codex-pane", "sender");
    with(|s| s.mailbox.delivered(&id));
    hook_event(
        "codex-pane",
        Some("codex"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("Yes."),
    );
    let second = queue("codex-pane", "sender");
    with(|s| s.mailbox.delivered(&second));
    hook_event(
        "codex-pane",
        Some("codex"),
        "agent-turn-complete",
        Some(&AgentHook::Stopped),
        Some("Yes."),
    );
    assert_eq!(
        with(|s| s.mailbox.get(&second).unwrap().state.clone()),
        State::Delivered,
        "the notify after the Stop isn't the next turn's end"
    );
}

#[test]
fn activity_snapshot_reports_newest_messages_draft_hold_and_waits() {
    let first = queue("act-target-1", "act-sender-1");
    let second = queue("act-target-2", "act-sender-2");
    with(|s| {
        s.mailbox.delivered(&first);
        s.mailbox.turn_ended(
            "act-target-1",
            &Reply {
                text: Some("All tests pass.\nReady to merge.".into()),
                ended: TurnEnd::Finished,
            },
        );
        s.held.insert("act-target-2".into());
    });
    let wait_id = with(|s| {
        s.graph
            .start("act-sender-2", &["act-target-2".to_string()])
            .unwrap()
    });
    let snap = activity_snapshot_raw();

    let msg2 = snap.messages.iter().find(|m| m.id == second).unwrap();
    let msg1 = snap.messages.iter().find(|m| m.id == first).unwrap();
    let pos2 = snap.messages.iter().position(|m| m.id == second).unwrap();
    let pos1 = snap.messages.iter().position(|m| m.id == first).unwrap();
    assert!(pos2 < pos1, "messages are newest-first");
    assert_eq!(msg2.status, MessageDeliveryStatus::WaitingOnDraft);
    assert_eq!(msg1.status, MessageDeliveryStatus::Replied);
    assert_eq!(
        msg1.reply_preview.as_deref(),
        Some("All tests pass. Ready to merge.")
    );
    assert!(snap.waits.iter().any(|w| {
        w.wait_id == wait_id && w.waiter_pane == "act-sender-2" && w.target_pane == "act-target-2"
    }));

    with(|s| {
        s.graph.end(wait_id);
        s.held.remove("act-target-2");
    });
    let after = activity_snapshot_raw();
    assert!(!after.waits.iter().any(|w| w.wait_id == wait_id));
}

#[test]
fn drop_revoked_under_always_only_revokes_when_turned_off() {
    assert_eq!(revoke_reason(MessageSetting::Always, None, |_| false), None);
    assert_eq!(
        revoke_reason(MessageSetting::Always, Some("/repo"), |_| false),
        None,
        "Always keeps queued messages even when untrusted"
    );
    assert!(
        revoke_reason(MessageSetting::Off, None, |_| true).is_some(),
        "Off revokes queued messages"
    );
    assert!(revoke_reason(MessageSetting::Off, Some("/repo"), |_| true).is_some());
    assert!(
        revoke_reason(MessageSetting::TrustedProjects, Some("/repo"), |_| false).is_some(),
        "TrustedProjects revokes when trust was revoked"
    );
    assert_eq!(
        revoke_reason(MessageSetting::TrustedProjects, Some("/repo"), |_| true),
        None
    );
    assert!(
        revoke_reason(MessageSetting::Ask, Some("/repo"), |_| true).is_some(),
        "Ask revokes messages let through only by trust"
    );
    assert_eq!(
        revoke_reason(MessageSetting::Ask, None, |_| false),
        None,
        "Ask keeps messages explicitly approved by the user"
    );
}

#[test]
fn a_preview_has_no_markdown_marks_and_is_cut_where_it_was() {
    assert_eq!(
        markdown_preview("## How it works\n\nKept for **ten minutes**.", 200),
        "How it works Kept for ten minutes."
    );
    assert_eq!(markdown_preview("**abc** def", 5), "abc d…");
    assert_eq!(markdown_preview("---", 5), "---");
    assert_eq!(markdown_preview("", 5), "");
    // Mostly a link's target: there's more than what was read.
    let far = format!("[a](https://x.example/{}) b", "y".repeat(9000));
    assert!(markdown_preview(&far, 5).ends_with('…'));

    let reply = |ended, text: &str| Reply {
        ended,
        text: Some(text.into()),
    };
    let preview = |r: &Reply| reply_preview(r, &r.describe("Codex")).unwrap();
    assert_eq!(preview(&reply(TurnEnd::Finished, "- `ok`")), "ok");
    // What happened instead of a reply isn't Markdown.
    let failed = TurnEnd::Failed("no **/*.rs in __x__".into());
    assert!(preview(&reply(failed, "")).contains("(no **/*.rs in __x__)"));
}

#[test]
fn compact_preview_collapses_lines_and_truncates_without_full_join() {
    assert_eq!(compact_preview("", 10), "");
    assert_eq!(compact_preview("   \n\t\n  ", 10), "");
    assert_eq!(compact_preview("  hello \n\n  world  ", 20), "hello world");
    assert_eq!(compact_preview("abc\ndef", 3), "abc…");
    assert_eq!(compact_preview("abc\ndef", 4), "abc …");
    assert_eq!(compact_preview("abc\n\n", 3), "abc");
    assert_eq!(compact_preview("hello", 0), "…");
    assert_eq!(compact_preview("   ", 0), "");
}

#[test]
fn activity_subscribers_coalesce_bursts_and_prune_when_dropped() {
    let rx = subscribe_activity();
    // Multiple rapid bumps coalesce into a single buffered notification.
    for _ in 0..20 {
        bump_activity();
    }
    assert_eq!(rx.len(), 1, "burst coalesces to one pending signal");
    assert!(rx.try_recv().is_ok());
    drop(rx);
    // Dropping unsubscribes cleanly on the next bump.
    bump_activity();
}

#[test]
fn subagent_activity_bumps_watchers_without_changing_chrome_revision() {
    let rx = subscribe_activity();
    let chrome_before = activity_revision();
    let view_before = activity_view_revision();
    for _ in 0..100 {
        bump_subagent_activity();
    }
    let chrome_delta = activity_revision().saturating_sub(chrome_before);
    let view_after = activity_view_revision();
    assert!(
        view_after.1.saturating_sub(view_before.1) >= 100,
        "subagent revision increments on every bump"
    );
    assert!(
        chrome_delta < 50,
        "subagent updates must not increment chrome ACTIVITY_REV (delta={chrome_delta})"
    );
    assert_eq!(rx.len(), 1, "subagent bursts coalesce to one signal");
    assert!(
        rx.try_recv().is_ok(),
        "subagent updates wake subscribed AgentActivityView"
    );
}

#[test]
fn turn_end_loop_prevention_invariants_hold() {
    let all = FollowerEventMask::all();
    let empty = HashSet::new();

    // InitialBrief & AgentMessage emit when finished cleanly and not messaged/finished/waited.
    assert!(should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &empty,
        false,
    ));
    assert!(should_emit_turn_end_note(
        &TurnOrigin::AgentMessage("p-parent".into()),
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &empty,
        false,
    ));

    // Invariant 3: SystemNote turns never emit lifecycle notes on Stop.
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::SystemNote,
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &empty,
        false,
    ));

    // Interactive user turns and interrupted turns stay quiet.
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::UserInteractive,
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &empty,
        false,
    ));
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Interrupted,
        false,
        all,
        "/repo",
        &empty,
        false,
    ));

    // Invariant 2: Suppressed if child called finish_task or already messaged follower's workspace.
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        true,
        all,
        "/repo",
        &empty,
        false,
    ));
    let messaged = HashSet::from(["/repo".to_string()]);
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &messaged,
        false,
    ));
    // Another follower workspace that wasn't messaged still hears about it!
    assert!(should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        false,
        all,
        "/repo.worktrees/coord",
        &messaged,
        false,
    ));

    // Active WaitGraph waiter or disabled `turn_end` mask suppresses note.
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        false,
        all,
        "/repo",
        &empty,
        true,
    ));
    let mut no_turn_end = all;
    no_turn_end.turn_end = false;
    assert!(!should_emit_turn_end_note(
        &TurnOrigin::InitialBrief,
        &TurnEnd::Finished,
        false,
        no_turn_end,
        "/repo",
        &empty,
        false,
    ));
}

#[test]
fn stop_hook_note_delivery_sets_system_note_origin_unless_mixed_with_agent_message() {
    let now = SystemTime::now();
    with(|s| {
        s.mailbox.add_note(
            "origin-pane",
            "Claude Code",
            "/repo.worktrees/child",
            "child",
            "Task finished.",
            now,
        );
    });
    let outcome = hook_event_full(
        "origin-pane",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("ok"),
    );
    assert!(outcome.delivered.is_some());
    assert_eq!(outcome.next_origin, Some(TurnOrigin::SystemNote));

    // Delivered note remains visible in ActivitySnapshot with status Delivered!
    let snap = activity_snapshot_raw();
    let note_entry = snap
        .messages
        .iter()
        .find(|m| m.target_pane == "origin-pane" && m.is_note)
        .expect("delivered note preserved in activity snapshot");
    assert_eq!(note_entry.status, MessageDeliveryStatus::Delivered);

    // If both a system note and an inter-agent message are coalesced on Stop,
    // AgentMessage wins so the agent's reply turn isn't misclassified as SystemNote.
    with(|s| {
        s.mailbox.add_note(
            "origin-pane-2",
            "Claude Code",
            "/repo.worktrees/child",
            "child",
            "Heads up.",
            now,
        );
    });
    queue("origin-pane-2", "coord-pane");
    let outcome2 = hook_event_full(
        "origin-pane-2",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("ok"),
    );
    assert!(outcome2.delivered.is_some());
    assert_eq!(
        outcome2.next_origin,
        Some(TurnOrigin::AgentMessage("coord-pane".into()))
    );
}

#[test]
fn async_reply_wakeup_fires_only_when_sender_not_waiting_in_wait_graph() {
    // Non-waited message (`send_to_task` with `wait: false`): produces AsyncReplyNotice
    // and records `answered_senders` so Trigger 1 does not double-notify!
    let async_id = queue("async-child", "async-parent");
    with(|s| s.mailbox.delivered(&async_id));
    let async_out = hook_event_full(
        "async-child",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("Implemented feature X."),
    );
    assert_eq!(async_out.async_replies.len(), 1);
    assert_eq!(async_out.async_replies[0].sender_pane, "async-parent");
    assert!(async_out.answered_senders.contains("async-parent"));
    assert_eq!(
        async_out.async_replies[0].reply.text.as_deref(),
        Some("Implemented feature X.")
    );

    // Waited message (`send_to_task` with `wait: true` in WaitGraph): NO AsyncReplyNotice,
    // while `answered_senders` still suppresses duplicate Trigger 1 note.
    let sync_id = queue("sync-child", "sync-parent");
    let edge = with(|s| {
        s.mailbox.delivered(&sync_id);
        s.graph
            .start("sync-parent", &["sync-child".to_string()])
            .unwrap()
    });
    let sync_out = hook_event_full(
        "sync-child",
        Some("claude"),
        "Stop",
        Some(&AgentHook::Stopped),
        Some("Sync answer."),
    );
    with(|s| s.graph.end(edge));
    assert!(sync_out.async_replies.is_empty());
    assert!(sync_out.answered_senders.contains("sync-parent"));

    // Merge TurnOrigin helper preserves InitialBrief and AgentMessage over SystemNote.
    assert_eq!(
        merge_turn_origin(Some(TurnOrigin::InitialBrief), TurnOrigin::SystemNote),
        TurnOrigin::InitialBrief
    );
    assert_eq!(
        merge_turn_origin(
            Some(TurnOrigin::AgentMessage("p1".into())),
            TurnOrigin::SystemNote
        ),
        TurnOrigin::AgentMessage("p1".into())
    );
    assert_eq!(
        merge_turn_origin(
            Some(TurnOrigin::SystemNote),
            TurnOrigin::AgentMessage("p2".into())
        ),
        TurnOrigin::AgentMessage("p2".into())
    );
}

#[test]
fn startup_grace_window_and_lifecycle_event_channel_wake_waiters() {
    let rx = subscribe_lifecycle();
    assert!(!is_task_starting("/tmp/impulse-nonexistent-starting-task"));
    mark_task_starting("/tmp/impulse-nonexistent-starting-task");
    assert!(is_task_starting("/tmp/impulse-nonexistent-starting-task"));
    assert!(
        rx.try_recv().is_ok(),
        "mark_task_starting wakes lifecycle watchers"
    );

    clear_task_starting("/tmp/impulse-nonexistent-starting-task");
    assert!(!is_task_starting("/tmp/impulse-nonexistent-starting-task"));
    assert!(
        rx.try_recv().is_ok(),
        "clear_task_starting wakes lifecycle watchers"
    );

    let activity_rx = subscribe_activity();
    let (chrome_before, sub_before) = activity_view_revision();
    let cursor = record_lifecycle_event(NewLifecycleEvent::new(
        AgentEventKind::TurnFinished,
        Some("/repo".into()),
        "fix-auth",
        "/repo.worktrees/fix-auth",
    ));
    assert!(cursor >= 1);
    assert!(
        rx.try_recv().is_ok(),
        "record_lifecycle_event wakes lifecycle watchers"
    );
    assert!(
        activity_rx.try_recv().is_ok(),
        "record_lifecycle_event wakes open AgentActivityView subscribers"
    );
    let (chrome_after, sub_after) = activity_view_revision();
    assert!(sub_after > sub_before);
    // Tests running beside this one raise the same counter now and then;
    // the event itself would raise it every time.
    let untouched = chrome_after == chrome_before
        || (0..50).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let (before, _) = activity_view_revision();
            record_lifecycle_event(NewLifecycleEvent::new(
                AgentEventKind::TurnFinished,
                Some("/repo".into()),
                "fix-auth",
                "/repo.worktrees/fix-auth",
            ));
            activity_view_revision().0 == before
        });
    assert!(
        untouched,
        "record_lifecycle_event must not bust Workbench::sync_chrome"
    );
}

#[test]
fn events_filter_rejects_non_git_place_and_preserves_repo_scoping() {
    let base =
        std::env::temp_dir().join(format!("impulse-events-filter-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let non_git_dir = base.join("scratch");
    let repo_dir = base.join("repo");
    std::fs::create_dir_all(&non_git_dir).unwrap();
    std::fs::create_dir_all(&repo_dir).unwrap();
    let non_git_path = non_git_dir.to_string_lossy().to_string();
    let repo_path = repo_dir.to_string_lossy().to_string();

    // Scratch / non-git folder with no tasks must error instead of
    // producing an unscoped EventFilter { repository: None, tasks: empty }.
    let err = build_events_filter(&non_git_path, false, &[], Default::default())
        .expect_err("non-git place without tasks must fail");
    assert!(err.contains("isn't in a git repository"));

    // Inside a real git repository, requesting a relative task keeps
    // `repository: Some(repo_root)` instead of clearing it.
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo_path)
        .status()
        .unwrap()
        .success());
    let canonical_repo = task_registry::canonical(&repo_path);

    let all_filter = build_events_filter(&repo_path, false, &[], Default::default()).unwrap();
    assert_eq!(
        all_filter.repository.as_deref(),
        Some(canonical_repo.as_str())
    );
    assert!(all_filter.tasks.is_empty());

    let main_filter = build_events_filter(
        &repo_path,
        false,
        &[Target::MainCheckout],
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        main_filter.repository.as_deref(),
        Some(canonical_repo.as_str())
    );
    assert!(main_filter.tasks.contains(&canonical_repo));

    // An explicit cross-repo absolute path from another directory clears
    // `repository` (unless `--repo` was explicit) and scopes to that canonical path.
    let cross = build_events_filter(
        &non_git_path,
        false,
        &[Target::Named(repo_path.clone())],
        Default::default(),
    )
    .unwrap();
    assert_eq!(cross.repository, None);
    assert!(cross.tasks.contains(&canonical_repo));
    assert_eq!(cross.tasks.len(), 1);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn subscribe_policy_enforces_trust_and_cross_repo_rules() {
    // Notifications off always refuses.
    assert!(check_subscribe_policy(false, MessageSetting::Always, true, true, false).is_err());

    // Untrusted target repo always refuses.
    assert!(check_subscribe_policy(true, MessageSetting::Always, true, false, false).is_err());

    // Same trusted repo is allowed under ask / trusted_projects / always.
    assert!(check_subscribe_policy(true, MessageSetting::Ask, true, true, false).is_ok());
    assert!(
        check_subscribe_policy(true, MessageSetting::TrustedProjects, true, true, false).is_ok()
    );
    assert!(check_subscribe_policy(true, MessageSetting::Always, true, true, false).is_ok());

    // Cross-repo from an untrusted workspace is refused even under Always.
    assert!(check_subscribe_policy(true, MessageSetting::Always, false, true, true).is_err());

    // Cross-repo from a trusted workspace is refused under Ask / TrustedProjects / Off.
    assert!(check_subscribe_policy(true, MessageSetting::Ask, true, true, true).is_err());
    assert!(
        check_subscribe_policy(true, MessageSetting::TrustedProjects, true, true, true).is_err()
    );
    assert!(check_subscribe_policy(true, MessageSetting::Off, true, true, true).is_err());

    // Cross-repo succeeds only when both repos are trusted and policy is Always.
    assert!(check_subscribe_policy(true, MessageSetting::Always, true, true, true).is_ok());
}

#[test]
fn agent_gone_prunes_followers_and_typed() {
    let folder = "/tmp/impulse-prune-test-target";
    with(|s| {
        s.typed.insert("gone-pane".into(), Instant::now());
        s.followers.insert(
            folder.into(),
            vec![
                FollowerEntry {
                    pane: "gone-pane".into(),
                    folder: "/tmp/impulse-prune-caller".into(),
                    mask: FollowerEventMask::all(),
                },
                FollowerEntry {
                    pane: "other-pane".into(),
                    folder: "/tmp/impulse-prune-other".into(),
                    mask: FollowerEventMask::all(),
                },
            ],
        );
    });
    agent_gone("gone-pane", "The terminal closed.");
    with(|s| {
        assert!(!s.typed.contains_key("gone-pane"));
        let remaining = s.followers.get(folder).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].pane, "other-pane");
    });

    // Removing the last follower drops the empty folder entry.
    agent_gone("other-pane", "The terminal closed.");
    with(|s| {
        assert!(!s.followers.contains_key(folder));
    });
}

#[test]
fn markdown_preview_reveals_hidden_characters_in_marks_only_message() {
    // A thematic break plus a link reference definition has no prose
    // blocks; `markdown_preview` (via `parse_message` and its empty-preview
    // fallback) must reveal bidi/invisible characters rather than leaking
    // them raw.
    let hidden = "---\n[x]: https://example.com \"\u{202E}\"";
    let preview = markdown_preview(hidden, 120);
    assert!(
        !preview.contains('\u{202E}'),
        "raw bidi override must not leak into preview: {preview:?}"
    );
    assert!(
        preview.contains("\\u{202E}"),
        "hidden character should be revealed in preview: {preview:?}"
    );
}

#[test]
fn told_archived_is_bounded() {
    let mut store = Store::default();
    for i in 0..(MAX_TOLD_ARCHIVED + 10) {
        record_told_archived(&mut store, format!("/repo.worktrees/t{i}"), Vec::new());
    }
    assert_eq!(store.told_archived.len(), MAX_TOLD_ARCHIVED);
    assert!(!store.told_archived.contains_key("/repo.worktrees/t0"));
    assert!(store
        .told_archived
        .contains_key(&format!("/repo.worktrees/t{}", MAX_TOLD_ARCHIVED + 9)));
}
