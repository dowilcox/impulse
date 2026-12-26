//! Text for agents (the Swift `TerminalTab.sendToAgent` and `paste`, and
//! the window's `sendToAgent`, `sendToBestAgent` and
//! `sendEditorSelectionToAgent`): a prompt typed into an agent's prompt as
//! a paste, so its newlines don't submit, and left there for the user to
//! read and send. While the agent is mid-turn it waits, and goes in when
//! the turn ends. Problems, review comments, conflicts, command blocks and
//! the editor's selection get here, each to an agent the user picks (or
//! the one most likely meant).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity, EntityId, Window};
use impulse_kit::agents::state_machine::{AgentEvent, AgentState};
use impulse_kit::shell::quoting::{is_control, without_control_characters};
use impulse_terminal::TerminalMode;

use crate::agents::tracker::AgentSignal;
use crate::agents::views::AgentSummary;
use crate::tasks::{toast, ToastKind};
use crate::terminal::view::TerminalView;
use crate::ui::context_menu::MenuSpec;
use crate::workbench::workspace::Kind;
use crate::workbench::Workbench;

/// What goes to a program as a paste: in bracketed-paste marks when it
/// asks for them, without control characters but tab and line ends (so
/// the end mark can't appear inside); unbracketed, a control character is
/// a key press (a `\r` in captured progress output would submit early), so
/// only tab and newline stay.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let body: String = text
            .chars()
            .filter(|c| matches!(c, '\t' | '\n' | '\r') || !is_control(*c))
            .collect();
        format!("\x1b[200~{body}\x1b[201~").into_bytes()
    } else {
        without_control_characters(text).into_bytes()
    }
}

/// A command block as an agent reads it: what ran where, how it ended,
/// and its output (the last 200 lines).
pub fn block_description(
    command: Option<&str>,
    output: &str,
    cwd: Option<&str>,
    exit_code: Option<i32>,
) -> String {
    let command = command.map(str::trim).unwrap_or("");
    let mut lines: Vec<&str> = output.trim_matches('\n').split('\n').collect();
    let mut note = String::new();
    if lines.len() > 200 {
        note = format!("(last 200 of {} lines)\n", lines.len());
        lines = lines.split_off(lines.len() - 200);
    }
    let mut text = format!(
        "I ran `{}`",
        if command.is_empty() {
            "a command"
        } else {
            command
        }
    );
    if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
        text += &format!(" in {cwd}");
    }
    match exit_code {
        Some(0) => text += " (it succeeded)",
        Some(code) => text += &format!(" (exit status {code})"),
        None => {}
    }
    text + &format!(". Output:\n{note}```\n{}\n```\n", lines.join("\n"))
}

/// The editor's selection as a prompt: where it is, then the code.
pub fn selection_prompt(path: &str, start: u32, end: u32, language: &str, text: &str) -> String {
    let lines = if start == end {
        format!("line {start}")
    } else {
        format!("lines {start}–{end}")
    };
    format!("In @{path}, {lines}:\n```{language}\n{text}\n```\n")
}

/// The toast after sending: queued while the agent is busy, else typed in.
pub fn sent_message(agent: &str, busy: bool) -> String {
    if busy {
        format!("Queued for {agent}; it's sent when the current turn ends.")
    } else {
        format!("Sent to {agent}. Review it in its prompt, then press Return.")
    }
}

/// Whether the delayed `\r` after `paste_to_program` is still safe to send:
/// never send `\r` if the terminal returned to its shell prompt, if the agent
/// exited during the 50 ms window, or if a foreground TUI dropped out of
/// direct/grid mode.
fn can_submit_paste(
    was_direct: bool,
    had_agent: bool,
    is_direct_now: bool,
    at_prompt: bool,
    has_live_agent: bool,
) -> bool {
    if at_prompt {
        return false;
    }
    if had_agent && !has_live_agent {
        return false;
    }
    if was_direct && !is_direct_now {
        return false;
    }
    if !had_agent && !is_direct_now {
        return false;
    }
    true
}

impl TerminalView {
    /// Type `text` into the agent's prompt as a paste, without pressing
    /// Return. While the agent is mid-turn it waits until the turn ends.
    /// False when there's no agent.
    pub(crate) fn send_to_agent(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.agent.state() else {
            return false;
        };
        if matches!(state, AgentState::Working | AgentState::NeedsInput) {
            self.agent.pending_text.push(text.to_string());
        } else {
            self.paste_to_program(text);
        }
        cx.notify();
        true
    }

    /// Paste text into the program now, optionally pressing Return after
    /// it (a moment later, so the program has taken the paste). Never pastes
    /// or presses Return while the agent waits for an answer: either could
    /// accept the choice its prompt has highlighted. Returns false when
    /// refused so callers (e.g. the composer) keep the draft text intact.
    pub(crate) fn paste_into_program(
        &mut self,
        text: &str,
        submit: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.asks_something() {
            return false;
        }
        self.paste_to_program(text);
        if !submit {
            return true;
        }
        let was_direct = self.direct || self.takes_grid();
        let had_agent = self.agent.agent.is_some();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |view, cx| {
                // If the agent or TUI exited during the 50 ms window, never
                // press Return and run pasted text in the shell.
                let is_direct_now = view.takes_grid();
                let has_live_agent =
                    view.agent.agent.is_some() && view.agent.state() != Some(AgentState::Exited);
                if !can_submit_paste(
                    was_direct,
                    had_agent,
                    is_direct_now,
                    view.at_prompt(),
                    has_live_agent,
                ) {
                    return;
                }
                // It may have asked something in between.
                if view.asks_something() {
                    let agent = view.agent.agent.as_ref().map(|a| a.display_name.clone());
                    cx.emit(crate::agents::tracker::AgentSignal::ReturnHeld(
                        agent.unwrap_or_default(),
                    ));
                    return;
                }
                view.backend.write(b"\r");
                view.agent_event(AgentEvent::Submit, cx);
            });
        })
        .detach();
        true
    }

    /// The agent is blocked on a question in its terminal.
    pub(crate) fn asks_something(&self) -> bool {
        self.agent.state() == Some(AgentState::NeedsInput)
    }

    fn paste_to_program(&mut self, text: &str) {
        let bracketed = self.backend.mode().contains(TerminalMode::BRACKETED_PASTE);
        self.backend.write(&paste_bytes(text, bracketed));
    }

    /// Deliver text queued while the agent was busy.
    pub(crate) fn flush_pending_agent_text(&mut self) {
        if self.agent.pending_text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.agent.pending_text).join("\n\n");
        self.paste_to_program(&text);
    }

    /// A command block as a prompt.
    pub(crate) fn block_for_agent(&self, id: u64) -> Option<String> {
        let block = self.backend.command_block(id)?;
        let cwd = block
            .cwd
            .clone()
            .or_else(|| (!self.cwd.is_empty()).then(|| self.cwd.clone()));
        Some(block_description(
            block.command.as_deref(),
            &block.output,
            cwd.as_deref(),
            block.exit_code,
        ))
    }

    /// Send to Agent on command blocks: the window picks the agent (not
    /// this terminal's own).
    pub(crate) fn send_blocks_to_agent(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        let texts: Vec<String> = ids
            .iter()
            .filter_map(|id| self.block_for_agent(*id))
            .collect();
        if !texts.is_empty() {
            cx.emit(AgentSignal::SendToAgent(texts.join("\n")));
        }
    }
}

impl Workbench {
    /// Agents that could take a prompt.
    pub(crate) fn agent_targets(&self, cx: &App) -> Vec<AgentSummary> {
        self.agent_summaries(cx)
            .into_iter()
            .filter(|a| a.state != AgentState::Exited)
            .collect()
    }

    /// Hand `text` to the agent in `terminal`, saying so with a toast that
    /// can show it.
    pub(crate) fn send_to_agent(
        &mut self,
        text: &str,
        terminal: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, state) = {
            let tracker = &terminal.read(cx).agent;
            (
                tracker.agent.as_ref().map(|a| a.display_name.clone()),
                tracker.state(),
            )
        };
        let Some(name) = name else {
            return toast(
                window,
                cx,
                ToastKind::Warning,
                "That agent isn't running anymore.".into(),
                None,
                None,
            );
        };
        let busy = matches!(state, Some(AgentState::Working | AgentState::NeedsInput));
        terminal.update(cx, |t, cx| t.send_to_agent(text, cx));
        let show: crate::tasks::Run = {
            let (workbench, terminal) = (cx.entity().downgrade(), terminal.clone());
            Rc::new(move |window, cx| {
                window.activate_window();
                let _ = workbench.update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
            })
        };
        toast(
            window,
            cx,
            ToastKind::Success,
            sent_message(&name, busy),
            None,
            Some(("Show", show)),
        );
    }

    /// Send text to the agent most likely meant: one waiting on the user in
    /// the active workspace first, then any other there, then any agent.
    pub(crate) fn send_to_best_agent(
        &mut self,
        text: &str,
        excluding: Option<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace().name();
        let candidates: Vec<AgentSummary> = self
            .agent_targets(cx)
            .into_iter()
            .filter(|a| Some(a.terminal.entity_id()) != excluding)
            .collect();
        let target = candidates
            .iter()
            .find(|a| a.workspace_name == workspace && a.state.wants_user())
            .or_else(|| candidates.iter().find(|a| a.workspace_name == workspace))
            .or(candidates.first())
            .map(|a| a.terminal.clone());
        match target {
            Some(terminal) => self.send_to_agent(text, &terminal, window, cx),
            None => toast(
                window,
                cx,
                ToastKind::Info,
                "No agent is running in this window.".into(),
                None,
                None,
            ),
        }
    }

    /// Send Selection to Agent: the editor's selection, with where it came
    /// from.
    pub(crate) fn send_editor_selection_to_agent(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.active_editor().and_then(|editor| {
            let editor = editor.read(cx);
            let (text, start, end) = editor.selected_text(cx)?;
            Some((
                text,
                start,
                end,
                editor.language.clone(),
                editor.path.to_string_lossy().into_owned(),
            ))
        });
        let Some((text, start, end, language, path)) = selection else {
            return toast(
                window,
                cx,
                ToastKind::Info,
                "Select some code in an editor first.".into(),
                None,
                None,
            );
        };
        let path = self.relative_to_workspace(&path);
        let prompt = selection_prompt(&path, start, end, &language, &text);
        self.send_to_best_agent(&prompt, None, window, cx);
    }

    /// `path` relative to the active workspace (or its repository).
    pub(crate) fn relative_to_workspace(&self, path: &str) -> String {
        let workspace = self.workspace();
        let roots = [
            (workspace.kind == Kind::Folder).then(|| workspace.root.to_string_lossy().into_owned()),
            impulse_git::branches::repo_root(path).map(|r| r.trim_end_matches('/').to_string()),
        ];
        for root in roots.into_iter().flatten() {
            if let Some(rest) = path.strip_prefix(&format!("{root}/")) {
                return rest.to_string();
            }
        }
        path.to_string()
    }
}

/// The window's workbench, from a menu (which has only the window).
pub(crate) fn window_workbench(window: &Window, cx: &App) -> Option<Entity<Workbench>> {
    let id = window.window_handle().window_id();
    crate::workbench::session::workbenches(cx)
        .into_iter()
        .find(|(_, handle)| handle.window_id() == id)
        .map(|(workbench, _)| workbench)
}

/// The best live agent in `window` (preferring one in the active workspace
/// that wants input, then any in the active workspace, else any in the window).
pub(crate) fn best_agent_in_window(
    window: &Window,
    cx: &App,
) -> Option<(String, Entity<TerminalView>)> {
    let workbench = window_workbench(window, cx)?;
    let w = workbench.read(cx);
    let workspace = w.workspace().name();
    let candidates = w.agent_targets(cx);
    let target = candidates
        .iter()
        .find(|a| a.workspace_name == workspace && a.state.wants_user())
        .or_else(|| candidates.iter().find(|a| a.workspace_name == workspace))
        .or(candidates.first())?;
    Some((target.agent_name.clone(), target.terminal.clone()))
}

/// What a menu item sends: worked out when it's chosen.
pub(crate) type Prompt = Rc<dyn Fn(&mut Window, &mut App) -> Option<String>>;

/// What runs after a menu item sent its prompt.
pub(crate) type Sent = Rc<dyn Fn(&mut App)>;

/// "{label} {agent} · {tab}" for each agent in the window, then a
/// separator (nothing without agents), added to `menu`. `sent` runs after
/// a send.
pub(crate) fn agent_menu_spec(
    mut menu: MenuSpec,
    label: &str,
    enabled: bool,
    prompt: Prompt,
    sent: Option<Sent>,
    window: &Window,
    cx: &App,
) -> MenuSpec {
    let Some(workbench) = window_workbench(window, cx) else {
        return menu;
    };
    let agents = workbench.read(cx).agent_targets(cx);
    if agents.is_empty() {
        return menu;
    }
    for agent in agents {
        let (prompt, sent, workbench) = (prompt.clone(), sent.clone(), workbench.downgrade());
        let terminal = agent.terminal.clone();
        let name = format!("{} · {}", agent.agent_name, agent.tab_title);
        let title = if label.is_empty() {
            name
        } else {
            format!("{label} {name}")
        };
        menu = menu.item_enabled(title, enabled, move |window, cx| {
            let Some(text) = prompt(window, cx).filter(|t| !t.is_empty()) else {
                return;
            };
            let _ = workbench.update(cx, |w, cx| w.send_to_agent(&text, &terminal, window, cx));
            if let Some(sent) = &sent {
                sent(cx);
            }
        });
    }
    menu.separator()
}

/// What's in progress, as a conflict prompt names it.
fn operation_name(operation: Option<&impulse_git::RepoOperation>) -> Option<&'static str> {
    use impulse_git::RepoOperation::*;
    match operation? {
        Merge => Some("merge"),
        Rebase { .. } => Some("rebase"),
        CherryPick => Some("cherry-pick"),
        Revert => Some("revert"),
        _ => None,
    }
}

/// The most of a conflicted file read for the prompt (which holds only
/// its conflict blocks, cut to `conflict_prompt::DEFAULT_LIMIT`).
const CONFLICTED_FILE_LIMIT: u64 = 1024 * 1024;

/// A conflicted file's text, when it's a regular file in the repository of
/// at most [`CONFLICTED_FILE_LIMIT`] reached through no link: a merge can
/// leave anything at that path, and this is read as the menu opens. Never
/// follows a link elsewhere (a network mount), never waits on a FIFO.
fn conflicted_text(root: &str, path: &str) -> Option<String> {
    let bytes = impulse_kit::safe_fs::read_inside(
        std::path::Path::new(root),
        std::path::Path::new(path),
        CONFLICTED_FILE_LIMIT,
    )
    .ok()?;
    String::from_utf8(bytes).ok()
}

/// The prompt asking an agent to resolve the conflict blocks in `paths`
/// (every conflicted file when empty) of the repository at `root`; `None`
/// when no conflict markers are left.
fn conflict_prompt(
    repository: &crate::git::repository_state::RepositoryState,
    paths: &[String],
) -> Option<String> {
    let snapshot = repository.snapshot.as_ref();
    let paths: Vec<String> = if paths.is_empty() {
        snapshot
            .map(|s| s.conflicted.iter().map(|c| c.path.clone()).collect())
            .unwrap_or_default()
    } else {
        paths.to_vec()
    };
    let files: Vec<(String, String)> = paths
        .into_iter()
        .filter_map(|path| Some((path.clone(), conflicted_text(&repository.root, &path)?)))
        .collect();
    if !files
        .iter()
        .any(|(_, text)| !impulse_kit::git::conflict_prompt::blocks(text).is_empty())
    {
        return None;
    }
    let operation = operation_name(snapshot.and_then(|s| s.operation.as_ref()));
    Some(impulse_kit::git::conflict_prompt::make(
        &files,
        operation,
        impulse_kit::git::conflict_prompt::DEFAULT_LIMIT,
    ))
}

/// Ask Agent to Resolve: an item per agent, then Copy as Prompt, for the
/// conflicts in `paths` (every conflicted file when empty).
pub(crate) fn conflict_menu_spec(
    label: &str,
    repository: Entity<crate::git::repository_state::RepositoryState>,
    paths: Vec<String>,
    window: &Window,
    cx: &App,
) -> MenuSpec {
    let prompt: Prompt = {
        let (repository, paths) = (repository.clone(), paths.clone());
        Rc::new(move |window, cx| {
            let prompt = conflict_prompt(repository.read(cx), &paths);
            if prompt.is_none() {
                toast(
                    window,
                    cx,
                    ToastKind::Info,
                    "No conflict markers left. Mark the files resolved.".into(),
                    None,
                    None,
                );
            }
            prompt
        })
    };
    let copy = prompt.clone();
    agent_menu_spec(MenuSpec::new(), label, true, prompt, None, window, cx).item(
        "Copy as Prompt",
        move |window, cx| {
            if let Some(prompt) = copy(window, cx) {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(prompt));
                toast(
                    window,
                    cx,
                    ToastKind::Success,
                    "Copied a prompt to resolve the conflicts".into(),
                    None,
                    None,
                );
            }
        },
    )
}

/// When each repository was last marked reviewed from here.
static REVIEWED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// Review comments went to an agent: mark the repository reviewed up to
/// now (Review's "Since my last review"), at most every 10 seconds.
pub(crate) fn mark_reviewed(root: &str) {
    {
        let mut reviewed = REVIEWED.lock().unwrap_or_else(|e| e.into_inner());
        if reviewed
            .get(root)
            .is_some_and(|last| last.elapsed() < Duration::from_secs(10))
        {
            return;
        }
        reviewed.insert(root.to_string(), Instant::now());
    }
    let root = root.to_string();
    std::thread::spawn(move || {
        use impulse_git::safety;
        let trusted = crate::workbench::trust::is_trusted(&root);
        if safety::create_with("reviewed", &root, safety::REVIEW_PREFIX, trusted).is_ok() {
            safety::prune(
                &root,
                safety::REVIEW_PREFIX,
                20,
                safety::DEFAULT_MAX_AGE,
                trusted,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_conflicted_files_themselves_are_read() {
        let root = std::env::temp_dir().join(format!("impulse-conflict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let text = "<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n";
        std::fs::write(root.join("a.txt"), text).unwrap();
        std::os::unix::fs::symlink("/dev/zero", root.join("link")).unwrap();
        let big = std::fs::File::create(root.join("big.txt")).unwrap();
        big.set_len(CONFLICTED_FILE_LIMIT + 1).unwrap();
        let root_text = root.to_string_lossy();
        assert_eq!(conflicted_text(&root_text, "a.txt").as_deref(), Some(text));
        assert_eq!(conflicted_text(&root_text, "link"), None);
        assert_eq!(conflicted_text(&root_text, "big.txt"), None);
        assert_eq!(conflicted_text(&root_text, "../outside"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pastes_keep_line_ends_only_when_bracketed() {
        assert_eq!(
            paste_bytes("fix\x1b[201~ this\r\nnow\x07", true),
            b"\x1b[200~fix[201~ this\r\nnow\x1b[201~".to_vec()
        );
        assert_eq!(paste_bytes("a\tb\r\nc\x03", false), b"a\tb\nc".to_vec());
    }

    #[test]
    fn blocks_read_like_the_swift_app() {
        assert_eq!(
            block_description(Some(" cargo test "), "\nok\n", Some("/repo"), Some(0)),
            "I ran `cargo test` in /repo (it succeeded). Output:\n```\nok\n```\n"
        );
        assert_eq!(
            block_description(None, "boom", None, Some(2)),
            "I ran `a command` (exit status 2). Output:\n```\nboom\n```\n"
        );
        let long: Vec<String> = (1..=250).map(|n| n.to_string()).collect();
        let text = block_description(Some("seq"), &long.join("\n"), None, None);
        assert!(text.starts_with("I ran `seq`. Output:\n(last 200 of 250 lines)\n```\n51\n"));
        assert!(text.ends_with("250\n```\n"));
    }

    #[test]
    fn selections_say_where_they_are() {
        assert_eq!(
            selection_prompt("src/main.rs", 3, 3, "rust", "fn main() {}"),
            "In @src/main.rs, line 3:\n```rust\nfn main() {}\n```\n"
        );
        assert!(selection_prompt("a.py", 1, 4, "python", "x").starts_with("In @a.py, lines 1–4:"));
    }

    #[test]
    fn the_toast_says_whether_it_waits() {
        assert_eq!(
            sent_message("Claude Code", true),
            "Queued for Claude Code; it's sent when the current turn ends."
        );
        assert_eq!(
            sent_message("Codex", false),
            "Sent to Codex. Review it in its prompt, then press Return."
        );
    }

    #[test]
    fn can_submit_paste_blocks_return_after_agent_or_tui_exit() {
        // Foreground agent still live -> allowed.
        assert!(can_submit_paste(true, true, true, false, true));
        // Background agent (not yet rendered) still live -> allowed.
        assert!(can_submit_paste(false, true, false, false, true));
        // Agent exited during the 50 ms window -> refused.
        assert!(!can_submit_paste(true, true, true, false, false));
        assert!(!can_submit_paste(false, true, false, false, false));
        // Terminal returned to shell prompt -> refused.
        assert!(!can_submit_paste(true, true, false, true, true));
        assert!(!can_submit_paste(false, true, false, true, true));
        // Foreground TUI dropped out of grid mode -> refused.
        assert!(!can_submit_paste(true, true, false, false, true));
        assert!(!can_submit_paste(true, false, false, false, false));
        // Non-agent TUI still in grid mode -> allowed.
        assert!(can_submit_paste(true, false, true, false, false));
    }
}
