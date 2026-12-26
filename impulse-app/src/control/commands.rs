//! What `impulse` subcommands do in a window (the Swift `ControlCommands`).
//! The calling pane, found by its token, is the anchor: files open in its
//! window, splits split it. The token only names a pane, so commands that
//! start processes, write files or run git (split, tab, checkpoint,
//! creating a file to edit) also need the caller to be the pane's shell or a
//! program started from it.

use std::path::PathBuf;

use gpui_kit::{App, AppContext as _, Context, Entity, Window};
use impulse_protocol::control::ControlResponse;

use crate::control::server::{descends, Incoming};
use crate::terminal::view::TerminalView;
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

/// Hand a request to the window holding its pane, else the front window,
/// else the first.
pub fn dispatch(incoming: Incoming, cx: &mut App) {
    let mut windows = crate::workbench::session::workbenches(cx);
    let token = incoming.request.token.clone().unwrap_or_default();
    // The Quick Terminal with no window open (macOS keeps running): a
    // window to answer it from.
    if windows.is_empty()
        && !token.is_empty()
        && crate::terminal::quick_terminal::terminal_with_token(&token, cx).is_some()
    {
        if let Some(trust_store) = crate::workbench::trust::shared_trust() {
            crate::open_main_window(
                crate::Args {
                    theme: None,
                    cwd: crate::workbench::workspace::home()
                        .to_string_lossy()
                        .into_owned(),
                    commands: Vec::new(),
                    open: Vec::new(),
                    trust: false,
                    trust_store,
                    session: None,
                },
                cx,
            );
            windows = crate::workbench::session::workbenches(cx);
        }
    }
    let front = cx.active_window();
    let target = windows
        .iter()
        .find(|(w, _)| !token.is_empty() && w.read(cx).terminal_with_token(&token, cx).is_some())
        .or_else(|| windows.iter().find(|(_, h)| Some(*h) == front))
        .or(windows.first())
        .cloned();
    let Some((workbench, handle)) = target else {
        let _ = incoming
            .reply
            .try_send(ControlResponse::failure("Impulse isn't ready yet."));
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        workbench.update(cx, |workbench, cx| {
            workbench.handle_control(incoming, window, cx)
        })
    });
}

fn inside_terminal() -> ControlResponse {
    ControlResponse::failure("Run this inside an Impulse terminal.")
}

impl Workbench {
    /// The terminal with a pane token, if it's in this window.
    pub(crate) fn terminal_with_token(
        &self,
        token: &str,
        cx: &App,
    ) -> Option<Entity<TerminalView>> {
        self.workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .filter_map(Surface::terminal)
            .find(|t| t.read(cx).token == token)
            .cloned()
            .or_else(|| crate::terminal::quick_terminal::terminal_with_token(token, cx))
    }

    pub(crate) fn handle_control(
        &mut self,
        incoming: Incoming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Incoming {
            request,
            caller,
            reply,
        } = incoming;
        let answer = {
            let reply = reply.clone();
            move |response: ControlResponse| {
                let _ = reply.try_send(response);
            }
        };
        let terminal = request
            .token
            .as_deref()
            .and_then(|token| self.terminal_with_token(token, cx));
        let from_shell = terminal
            .as_ref()
            .and_then(|t| t.read(cx).shell_pid())
            .is_some_and(|shell| descends(caller, shell));
        // Where things run: the caller's folder only when it's the pane's
        // own shell (or started from it), else the pane's.
        let pane_cwd = terminal.as_ref().map(|t| t.read(cx).cwd.clone());
        let cwd = if from_shell {
            request.cwd.clone().or(pane_cwd)
        } else {
            pane_cwd
        };
        let args = &request.arguments;
        // Starting, finishing or archiving a task starts processes and
        // runs git, as `split` does.
        // So does sending another agent a message, which it acts on.
        let changes_tasks = request.command == "tasks"
            && ["new", "finish", "archive", "send", "subscribe"]
                .iter()
                .any(|k| args.contains_key(*k));
        // Another repository's tasks, named by `--repo` or a task's path,
        // are for the pane's own processes, as a `cd` there would be.
        let elsewhere = request.command == "tasks"
            && (args.contains_key("repository")
                || ["show", "reply", "wait", "subscribe", "eventTasks"]
                    .iter()
                    .any(|k| {
                        args.get(*k).is_some_and(|names| {
                            names
                                .lines()
                                .any(|name| std::path::Path::new(name.trim()).is_absolute())
                        })
                    }));
        // Opening or closing a workspace or terminal changes what the user
        // has in front of them, and the editor's selection is their text.
        let changes_workspaces = request.command == "workspaces"
            && ["open", "close"].iter().any(|k| args.contains_key(*k));
        let needs_shell = matches!(
            request.command.as_str(),
            "split" | "tab" | "checkpoint" | "close-terminal" | "editor"
        ) || changes_tasks
            || elsewhere
            || changes_workspaces;
        if needs_shell && !from_shell {
            if terminal.is_none() {
                return answer(inside_terminal());
            }
            return answer(ControlResponse::failure(format!(
                "impulse {} only works from the terminal's own shell, not inside tmux or screen.",
                request.command
            )));
        }
        // An extension waiting for another agent's message
        // (`agent_messages`).
        if request.command == "hook" && args.get("event").map(String::as_str) == Some("inbox") {
            return crate::agents::messages::inbox(
                terminal.as_ref(),
                from_shell,
                args.get("ack").cloned(),
                reply,
                cx,
            );
        }
        // Hooks, statuses, notifications, turns, blocks and Review
        // (`agent_hooks`).
        let agent_answer = std::rc::Rc::new(answer.clone());
        if self.handle_agent_control(
            &request,
            terminal.as_ref(),
            from_shell,
            agent_answer,
            window,
            cx,
        ) {
            return;
        }
        match request.command.as_str() {
            "open" => {
                let Some(path) = args.get("path").cloned() else {
                    return answer(ControlResponse::failure("No file given."));
                };
                // Here, /dev/fd/5 (or /proc/self/fd/5, or a link to either)
                // would be one of Impulse's own files.
                let resolved =
                    std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
                if path.starts_with("/dev/")
                    || resolved.starts_with("/dev")
                    || resolved.starts_with("/proc")
                {
                    return answer(ControlResponse::failure(format!(
                        "{path} isn't a regular file."
                    )));
                }
                let path = PathBuf::from(&path);
                if !path.exists() {
                    if !request.wait {
                        return answer(ControlResponse::failure(format!(
                            "No such file: {}",
                            path.display()
                        )));
                    }
                    if !from_shell {
                        return answer(ControlResponse::failure(format!(
                            "No such file: {} (only the terminal's own shell can create one)",
                            path.display()
                        )));
                    }
                    if std::fs::write(&path, "").is_err() {
                        return answer(ControlResponse::failure(format!(
                            "Couldn't create {}.",
                            path.display()
                        )));
                    }
                }
                // An agent opens folders with open_workspace, which asks
                // what agent_workspaces says to and keeps the user's view.
                if path.is_dir() && request.via_mcp() {
                    return answer(ControlResponse::failure(format!(
                        "{} is a folder: open it with open_workspace.",
                        path.display()
                    )));
                }
                if path.is_dir() {
                    self.open_workspace(&path, window, cx);
                    return answer(ControlResponse::ok());
                }
                if !path.is_file() {
                    return answer(ControlResponse::failure(format!(
                        "{} isn't a regular file.",
                        path.display()
                    )));
                }
                if args.get("background").is_none() {
                    window.activate_window();
                } else if !crate::agents::notify::app_in_front(cx) {
                    // An agent's open_file: the tab opens where it is, and
                    // the pane asks for attention instead of taking focus
                    // from another app.
                    if let Some(terminal) = terminal.as_ref() {
                        terminal.update(cx, |t, cx| t.request_attention(cx));
                    }
                }
                // Images never get an editor tab to close: don't wait.
                if request.wait && crate::editor::image_view::is_image_file(&path) {
                    self.open_file(&path, window, cx);
                    return answer(ControlResponse::ok());
                }
                self.open_file(&path, window, cx);
                if let (Some(line), Some(editor)) = (
                    args.get("line").and_then(|l| l.parse::<u32>().ok()),
                    self.active_editor().cloned(),
                ) {
                    let column = args
                        .get("column")
                        .and_then(|c| c.parse::<u32>().ok())
                        .unwrap_or(1);
                    let position =
                        lsp_types::Position::new(line.saturating_sub(1), column.saturating_sub(1));
                    editor.update(cx, |editor, cx| editor.go_to(position, window, cx));
                }
                if request.wait {
                    // `impulse edit`: answer when the file's tab closes.
                    match self.find_editor(&path, cx) {
                        Some((w, t, pane)) => {
                            let editor = self.workspaces[w].tabs[t].panes[&pane].clone();
                            self.pending_edits
                                .push((crate::workbench::surface_id(&editor), reply));
                        }
                        None => answer(ControlResponse::failure(format!(
                            "Impulse couldn't open {} in the editor.",
                            path.display()
                        ))),
                    }
                } else {
                    answer(ControlResponse::ok());
                }
            }
            "split" | "tab" => {
                self.open_terminal_control(&request, terminal, cwd, reply, window, cx)
            }
            "close-terminal" => self.close_terminal_control(&request, terminal, reply, window, cx),
            "workspaces" => self.handle_workspaces_control(&request, terminal, reply, window, cx),
            "editor" => answer(self.editor_context(&request, terminal.as_ref(), cx)),
            "checkpoint" => {
                let Some(cwd) = cwd else {
                    return answer(inside_terminal());
                };
                let reason = args
                    .get("message")
                    .filter(|m| !m.is_empty())
                    .cloned()
                    .unwrap_or_else(|| "manual checkpoint".into());
                cx.background_spawn(async move {
                    let Some(root) = impulse_git::branches::repo_root(&cwd) else {
                        return answer(ControlResponse::failure("Not in a git repository."));
                    };
                    let prefix = format!("{}manual/", impulse_git::safety::CHECKPOINT_PREFIX);
                    let trusted = crate::workbench::trust::is_trusted(&root);
                    match impulse_git::safety::create_with(&reason, &root, &prefix, trusted) {
                        Ok(snapshot) => {
                            answer(ControlResponse::ok_message(snapshot.ref_name));
                            crate::agents::checkpoints::prune(&root);
                        }
                        Err(error) => answer(ControlResponse::failure(error.message())),
                    }
                })
                .detach();
            }
            "unsaved" => {
                let Some(terminal) = terminal.as_ref() else {
                    return answer(inside_terminal());
                };
                let root = self.workspace_root_of(terminal, cwd, cx);
                // Outside a workspace (the Quick Terminal): the window's
                // editors under the caller's folder.
                let workspace = self.workspaces.iter().find(|w| {
                    w.all_surfaces()
                        .filter_map(Surface::terminal)
                        .any(|t| t == terminal)
                });
                let prefix = format!("{root}/");
                let editors: Vec<Entity<crate::editor::tab::EditorTab>> = match workspace {
                    Some(w) => w
                        .all_surfaces()
                        .filter_map(Surface::editor)
                        .cloned()
                        .collect(),
                    None => self
                        .workspaces
                        .iter()
                        .flat_map(|w| w.all_surfaces().filter_map(Surface::editor).cloned())
                        .filter(|e| e.read(cx).path.to_string_lossy().starts_with(&prefix))
                        .collect(),
                };
                let files = editors
                    .iter()
                    .map(|e| e.read(cx))
                    .filter(|e| e.dirty)
                    .map(|e| impulse_protocol::agent_tools::UnsavedFile {
                        path: crate::control::review::relative(&e.path.to_string_lossy(), &root),
                        changed_on_disk: e.changed_on_disk(),
                    })
                    .collect();
                let list = impulse_protocol::agent_tools::UnsavedList::new(files);
                let json = args.contains_key("json");
                answer(ControlResponse::answer(&list, list.text(), json));
            }
            "review" | "comments" | "problems" => {
                self.handle_review_control(&request, terminal, cwd, from_shell, reply, window, cx)
            }
            "tasks" | "project" => {
                self.handle_tasks_control(&request, terminal, cwd, reply, window, cx)
            }
            other => answer(ControlResponse::failure(format!(
                "impulse: unknown command '{other}'"
            ))),
        }
    }

    /// Show the tab holding `surface` and focus its pane.
    pub(crate) fn reveal_surface(&mut self, surface: &Surface, cx: &mut Context<Self>) {
        self.leave_agent_activity(cx);
        let id = crate::workbench::surface_id(surface);
        for (w, workspace) in self.workspaces.iter_mut().enumerate() {
            for (t, tab) in workspace.tabs.iter_mut().enumerate() {
                if let Some(pane) = tab.pane_of(|s| crate::workbench::surface_id(s) == id) {
                    tab.focused = pane;
                    workspace.active = t;
                    self.active = w;
                    cx.notify();
                    return;
                }
            }
        }
    }

    /// A surface closed: answer the `impulse edit` waiting on an editor;
    /// a terminal's notifications are withdrawn and the badge counted
    /// again without it (once it's out of its tab).
    pub(crate) fn surface_closed(&mut self, surface: &Surface, cx: &mut gpui_kit::App) {
        if let Some(terminal) = surface.terminal() {
            let (pane, cwd) = {
                let view = terminal.read(cx);
                (view.agent.id.clone(), view.cwd.clone())
            };
            crate::agents::messages::agent_gone(&pane, "The terminal closed.");
            crate::agents::messages::clear_task_starting(&cwd);
            crate::agents::notify::clear(terminal.entity_id().as_u64(), cx);
            cx.defer(crate::settings::badge::update);
        }
        let id = crate::workbench::surface_id(surface);
        self.pending_edits.retain(|(editor, reply)| {
            if *editor == id {
                let _ = reply.try_send(ControlResponse::ok());
                false
            } else {
                true
            }
        });
    }
}
