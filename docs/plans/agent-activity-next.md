# Agent Activity: what comes after the redesign

Later ideas from the review of Agent Activity on 2026-12-25. None of this is started.

The redesign itself is done: the Agents menu and a button for the view in the titlebar, a window-wide view, one tree of agents with their subagents and waits, and a list beside a detail pane. Everything here builds on it.

The view shows no terminal output and answers no prompt: a copy of a terminal's last lines in the detail was tried and dropped, and without the terminal on show no key should reach an agent. **Answer** goes to the agent's terminal.

Four pieces, in the order they're worth doing:

1. [Conversations](#1-conversations): messages grouped by who is talking to whom.
2. [Triage](#2-triage): one key steps through everything that needs you.
3. [While you were away](#3-while-you-were-away): what happened since you last looked.
4. [Timeline](#4-timeline): a lane per agent over time.

Conversations and Triage need nothing new underneath. The other two share the event log work in [What the log is missing](#what-the-log-is-missing).

## What's there today

- **Messages:** `Mailbox` (`impulse_kit::agents::task_messages`) keeps pending messages and the last `KEEP_FINISHED` (500) finished ones, in memory. Replies are also saved in the repository's `.git/impulse/replies.json`: the latest per sender and target workspace, `SAVED_REPLIES` (100) at most. Clear hides finished messages, for saved replies through `impulse_kit::agents::cleared_replies` beside them, and those of archived tasks are hidden.
- **Events:** `AgentEventLog` (`impulse_kit::agents::event_log`) keeps the last 500 lifecycle events, in memory, for `impulse tasks events` and `poll_agent_events`. Each has a cursor, a time, and usually the pane, agent, tool and detail. The view doesn't show them.
- **Turns:** checkpoints under `refs/impulse/checkpoints/` give each turn's changes. `SavedTurn` keeps no times.

## 1. Conversations

The message list is flat and newest first, so an exchange between two agents is scattered among everyone else's.

- Group messages by the unordered pair of workspaces, matched by folder (`sender_root`, `target_folder`), not by pane: pane ids don't outlive a run, and saved replies have none.
- List a conversation by its latest message, with its unread count. Opening it shows the exchange oldest first in the detail pane, each reply under its message.
- Impulse's own notes belong to the task they're about (`note_about`). Show them inside that task's conversation, quieter than messages, and let them be hidden.
- **Unread:** a conversation is read once its detail has been shown in the front window. Keep the last message seen for each pair, for the run only.
- **Clear** hides every finished message today. Let it work per conversation too. It hides and never deletes: agents still read replies through `get_task_reply`.

**Open question:** two agents in one workspace share a conversation when grouped by folder. Label each message with its agent, and split them only if that proves confusing.

## 2. Triage

A mode for clearing a backlog: one item at a time, its detail filling the view, and one key for each answer.

- **Order:** agents blocked on a prompt, then approval requests, Finish-ready tasks, messages held behind a draft (what `AgentCounts::needs_you` counts), and then finished turns not reviewed yet, which it doesn't. Oldest first within each.
- **Keys:** the view's existing ones (`a`, `d`, `r`, `m`), plus skip and back. After an approval, a decline or a landing it moves on by itself. For a blocked agent `a` goes to its terminal, so coming back to the queue has to be one key, at the item after it.
- **Skip** puts an item at the end of the queue. It's still counted as needing you.
- An item answered elsewhere leaves the queue. The one on screen never changes under the user: it says it's been answered and waits for a key, so a key meant for one item can't land on the next.
- `a` stays unavailable where approving needs the full sheet, such as a new task that moves uncommitted files.
- **Next Agent** and **Review Next Agent Request** could become ways into this. Decide after using it, since both jump to the real terminal today and some will want that.

**Needs first:** a "reviewed" mark for finished turns. An agent that is done counts as finished only until its terminal is looked at, which isn't the same as its changes having been reviewed.

## 3. While you were away

After the window has been in the background for a while, a short summary heads the view:

> Since 14:05: 3 agents finished, 1 failed, `fix-elevation` landed, Codex waited 12 min for you.

- **Away** means no window of Impulse was in front for 5 minutes or more. Remember the log's cursor when the last one goes to the back.
- Each part of the summary filters the list to what it counts.
- It goes when dismissed, or once everything it names has been seen. It's never a dialog or a toast.
- Plain counts and names from events. Impulse never calls an AI model itself, so agents' own last messages are the only prose.
- If the log dropped events in between (`dropped_older`), say the summary is partial.

## 4. Timeline

A lane per agent across a time axis, to show where time went: who was working, who was blocked on the user, who was waiting on whom.

- **Lanes** follow the tree's order, with subagents as thinner lanes under their agent.
- **Segments:** working, needs input, waiting on another agent, idle. Colors are the states' own, with a pattern or label as well, so color isn't the only cue.
- **Links** between lanes for messages and waits, drawn only for the selected lane; all at once is unreadable.
- Clicking a segment opens that turn in the detail pane: its last message and its Review.
- **Range:** the last hour, the last 4 hours, or this run. Long idle stretches are collapsed.
- **Drawing:** a cached canvas that repaints when an event arrives and on the ages tick, not every frame. Merge segments under a pixel wide. Measure with `scripts/frames.sh` before and after.
- **Accessibility:** a list of the same segments, as a canvas alone gives a screen reader nothing.

The useful output may be one number: how long agents sat blocked on the user. Try that in the summary (3) before building this. If it answers the question, the timeline may not be worth its cost.

## What the log is missing

Both 3 and 4 need more from `AgentEventLog`:

- **Waits:** no event marks a `WaitGraph` wait starting or ending.
- **Messages:** none for sent, delivered or answered.
- **Landing:** `task_finish_ready` and `task_archived` exist, but nothing says a task landed.
- **Interrupted turns:** check which event an Esc gives, if any. A lane must not stay "working" after one.
- **Length:** 500 events shared by every agent. Subagent starts and stops can push out a morning's turns. Either keep a limit per kind or give the view its own, longer log of state changes.
- **Restarts:** the log is lost at quit. A summary across a restart would need it saved, with its size limited and prompts' text left out. Start without.

New kinds appear in `poll_agent_events`, so they're public: add them to its docs and to `parse_set`, and leave the default follower notes as they are (`FollowerEventMask`).

## Checks

- **impulse-kit tests:** grouping and unread counts, triage order and what happens when an item is answered elsewhere, the summary's counts from a list of events, and segments from events, including a missing end and dropped events.
- **Smoke:** stand-in agents (`scripts/docs/agent.sh`) through triage with keys, and the away summary from a made-up cursor.
- `docs/agents.md` and `docs/keyboard-shortcuts.md` in the same change.
