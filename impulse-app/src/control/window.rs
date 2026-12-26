//! What agents do with the window itself: list, open and close workspaces
//! (`impulse workspaces`, list_workspaces, open_workspace,
//! close_workspace), open terminals the user can watch and close them
//! again (`impulse split|tab`, open_terminal, close_terminal), and see the
//! file the user has open (`impulse editor`, get_editor_context).
//!
//! `agent_workspaces` decides about workspaces (allow: open without
//! asking, close asking unless the agent opened it and it's idle; ask;
//! off) and `agent_terminal_commands` about terminals (type the command
//! for the user to run, run it, or off). Nothing here takes the window
//! from what the user is looking at unless the agent asks to focus.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{Context, Entity, Window};
use impulse_kit::layout_tree::SplitAxis;
use impulse_protocol::agent_tools::{
    CurrentEditor, EditorContext, OpenEditor, OpenedTerminal, Selection, WindowWorkspace,
    WorkspaceAgent, WorkspaceList,
};
use impulse_protocol::control::{ControlRequest, ControlResponse};

use crate::editor::tab::EditorTab;
use crate::settings::store::SettingsStore;
use crate::terminal::view::TerminalView;
use crate::util::send_control_reply as send;
use crate::workbench::workspace::{Kind, Surface, Workspace};
use crate::workbench::Workbench;

type Reply = async_channel::Sender<ControlResponse>;

/// Answers once: with what it's given, or, if it's dropped unanswered (a
/// dialog cancelled, the window closed), with `declined`.
struct Pending {
    reply: Reply,
    declined: String,
    answered: bool,
}

impl Pending {
    fn answer(mut self, response: ControlResponse) {
        self.answered = true;
        send(&self.reply, response);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            send(
                &self.reply,
                ControlResponse::failure(std::mem::take(&mut self.declined)),
            );
        }
    }
}

/// "Claude Code in impulse": who's asking, for the questions.
fn requester(
    terminal: &Entity<TerminalView>,
    workspace: Option<&Workspace>,
    cx: &gpui_kit::App,
) -> String {
    let agent = terminal
        .read(cx)
        .agent
        .agent
        .as_ref()
        .map(|a| a.display_name.clone())
        .unwrap_or_else(|| "An agent".into());
    match workspace {
        Some(workspace) => format!("{agent} in {}", workspace.name()),
        None => agent,
    }
}

impl Workbench {
    /// The workspace holding `terminal`.
    fn workspace_index_of(&self, terminal: &Entity<TerminalView>) -> Option<usize> {
        self.workspaces.iter().position(|w| {
            w.all_surfaces()
                .filter_map(Surface::terminal)
                .any(|t| t == terminal)
        })
    }

    /// Remember the editor shown in the workspace on screen, for
    /// `get_editor_context` once the user has moved to the agent's
    /// terminal. Run as the window draws.
    pub(crate) fn note_viewed_editor(&mut self) {
        let Some(editor) = self.active_editor().map(Entity::downgrade) else {
            return;
        };
        let active = self.active;
        if let Some(workspace) = self.workspaces.get_mut(active) {
            if workspace.viewed_editor.as_ref() != Some(&editor) {
                workspace.viewed_editor = Some(editor);
            }
        }
    }

    // MARK: Workspaces

    /// `impulse workspaces [open|close]`: list, open or close.
    pub(crate) fn handle_workspaces_control(
        &mut self,
        request: &ControlRequest,
        terminal: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let args = &request.arguments;
        let json = args.contains_key("json");
        let changes = args.contains_key("open") || args.contains_key("close");
        if changes && SettingsStore::get(cx).agent_workspaces == "off" {
            return send(
                &reply,
                ControlResponse::failure(
                    "Opening and closing workspaces from agents is turned off in Impulse's settings (agent_workspaces).",
                ),
            );
        }
        if let Some(path) = args.get("open") {
            let Some(terminal) = terminal else {
                return send(
                    &reply,
                    ControlResponse::failure("Run this inside an Impulse terminal."),
                );
            };
            let focus = args.contains_key("focus");
            return self.agent_open_workspace(
                PathBuf::from(path),
                focus,
                terminal,
                json,
                reply,
                window,
                cx,
            );
        }
        if let Some(target) = args.get("close") {
            let Some(terminal) = terminal else {
                return send(
                    &reply,
                    ControlResponse::failure("Run this inside an Impulse terminal."),
                );
            };
            return self.agent_close_workspace(target.clone(), terminal, reply, window, cx);
        }
        let list = self.workspace_list(terminal.as_ref(), cx);
        send(&reply, ControlResponse::answer(&list, list.text(), json));
    }

    fn workspace_list(
        &self,
        caller: Option<&Entity<TerminalView>>,
        cx: &gpui_kit::App,
    ) -> WorkspaceList {
        let caller_index = caller.and_then(|c| self.workspace_index_of(c));
        let workspaces = self
            .workspaces
            .iter()
            .enumerate()
            .map(|(index, w)| self.window_workspace(w, index, caller_index, cx))
            .collect();
        WorkspaceList { workspaces }
    }

    fn window_workspace(
        &self,
        w: &Workspace,
        index: usize,
        caller_index: Option<usize>,
        cx: &gpui_kit::App,
    ) -> WindowWorkspace {
        let root = w.root.to_string_lossy().into_owned();
        let agents = w
            .all_surfaces()
            .filter_map(Surface::terminal)
            .filter_map(|t| {
                let t = t.read(cx);
                let agent = t.agent.agent.as_ref()?;
                Some(WorkspaceAgent {
                    name: agent.display_name.clone(),
                    state: crate::agents::hooks::describe(t.agent.state()?).to_string(),
                    terminal: t.agent.short_id(),
                })
            })
            .collect();
        let mut ports: Vec<u16> = w.ports.iter().map(|p| p.port).collect();
        ports.sort_unstable();
        ports.dedup();
        WindowWorkspace {
            name: w.name(),
            path: (w.kind == Kind::Folder).then(|| root.clone()),
            kind: match w.kind {
                Kind::Scratch => "scratch",
                Kind::Folder if w.task.is_task => "task",
                Kind::Folder => "folder",
            }
            .into(),
            branch: Some(w.branch.clone()).filter(|b| !b.is_empty()),
            is_caller: caller_index == Some(index),
            is_shown: index == self.active,
            trusted: w.kind == Kind::Folder && self.trust.is_trusted(&root),
            tabs: w.tabs.len(),
            unsaved: w.all_surfaces().filter(|s| s.is_dirty(cx)).count(),
            agents,
            ports,
            opened_by_agent: w.opened_by_agent.is_some(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn agent_open_workspace(
        &mut self,
        path: PathBuf,
        focus: bool,
        terminal: Entity<TerminalView>,
        json: bool,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = path.display().to_string();
        // Never looked up: a path under /net or /Network can hang while the
        // automounter reaches for a server.
        if !path.is_absolute()
            || impulse_kit::automount::named(&path)
            || path.starts_with("/dev")
            || path.starts_with("/proc")
        {
            return send(
                &reply,
                ControlResponse::failure(format!("{shown} can't be opened as a workspace.")),
            );
        }
        if !path.is_dir() {
            return send(
                &reply,
                ControlResponse::failure(format!("{shown} isn't a folder.")),
            );
        }
        let folder = crate::workbench::workspace::normalize(&path);
        let already = self
            .workspaces
            .iter()
            .position(|w| w.kind == Kind::Folder && w.root == folder);
        if let Some(index) = already {
            if focus {
                self.activate_workspace(index, window, cx);
            }
            let entry = self.window_workspace(&self.workspaces[index], index, None, cx);
            let text = format!("{} is already open in this window.", entry.name);
            return send(&reply, ControlResponse::answer(&entry, text, json));
        }
        let caller_index = self.workspace_index_of(&terminal);
        let who = requester(&terminal, caller_index.map(|i| &self.workspaces[i]), cx);
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| shown.clone());
        let folder_display = folder.display().to_string();
        let cancel_reply = reply.clone();
        let pending = Pending {
            reply: reply.clone(),
            declined: format!("The user declined: {name} wasn't opened."),
            answered: false,
        };
        let question = format!(
            "{who} wants to open {folder_display} as a workspace. It opens in the sidebar; nothing runs in it until you trust it."
        );
        let caller_id = terminal.read(cx).agent.id.clone();
        let open = move |workbench: &mut Workbench,
                         window: &mut Window,
                         cx: &mut Context<Workbench>| {
            let (index, _) = workbench.add_workspace(&folder, cx);
            workbench.workspaces[index].opened_by_agent = Some(caller_id.clone());
            if focus {
                workbench.activate_workspace(index, window, cx);
            } else {
                cx.notify();
            }
            let caller_index = workbench.workspace_index_of(&terminal);
            let entry =
                workbench.window_workspace(&workbench.workspaces[index], index, caller_index, cx);
            let text = if focus {
                format!("Opened {} and showed it.", entry.name)
            } else {
                format!(
                    "Opened {} in the sidebar; the window still shows what the user was looking at.",
                    entry.name
                )
            };
            send(&reply, ControlResponse::answer(&entry, text, json));
        };
        if SettingsStore::get(cx).agent_workspaces != "ask" {
            let mut pending = pending;
            pending.answered = true;
            return open(self, window, cx);
        }
        if !crate::agents::notify::app_in_front(cx) {
            window.request_attention();
        }
        if crate::agents::requests::uses_inbox_prompts(cx) {
            let open_cell: Rc<std::cell::RefCell<Option<crate::agents::requests::RequestAction>>> =
                Rc::new(std::cell::RefCell::new(Some(Box::new(open))));
            let pending_cell = Rc::new(std::cell::RefCell::new(Some(pending)));
            let review_action: crate::agents::requests::RequestAction = {
                let (name, question, open_cell, pending_cell) = (
                    name.clone(),
                    question.clone(),
                    open_cell.clone(),
                    pending_cell.clone(),
                );
                Box::new(move |_, window, cx| {
                    let workbench = cx.entity().downgrade();
                    crate::tasks::confirm(
                        window,
                        cx,
                        format!("Open {name}?"),
                        question,
                        "Open",
                        "Don't Open",
                        false,
                        move |yes, window, cx| {
                            let Some(mut pending) = pending_cell.borrow_mut().take() else {
                                return;
                            };
                            if !yes {
                                return drop(pending);
                            }
                            pending.answered = true;
                            if let Some(open) = open_cell.borrow_mut().take() {
                                let _ = workbench
                                    .update(cx, |workbench, cx| open(workbench, window, cx));
                            }
                        },
                    );
                })
            };
            let approve_action: crate::agents::requests::RequestAction = {
                let (open_cell, pending_cell) = (open_cell.clone(), pending_cell.clone());
                Box::new(move |workbench, window, cx| {
                    if let Some(mut pending) = pending_cell.borrow_mut().take() {
                        pending.answered = true;
                        if let Some(open) = open_cell.borrow_mut().take() {
                            open(workbench, window, cx);
                        }
                    }
                })
            };
            let decline_action: crate::agents::requests::RequestAction = {
                let pending_cell = pending_cell.clone();
                Box::new(move |_, _, _| {
                    drop(pending_cell.borrow_mut().take());
                })
            };
            let close_pending = pending_cell.clone();
            let req = crate::agents::requests::PendingRequest::new(
                crate::agents::requests::RequestKind::OpenWorkspace,
                format!("Open workspace · {name}"),
                who,
                Some(folder_display.clone()),
                Some(folder_display),
                "Review…",
                Some("Open"),
                "Decline",
                move || cancel_reply.is_closed(),
                review_action,
                Some(approve_action),
                decline_action,
                move || {
                    if let Some(mut pending) = close_pending.borrow_mut().take() {
                        pending.declined = "The window closed.".into();
                        drop(pending);
                    }
                },
            );
            self.enqueue_agent_request(req, window, cx);
            return;
        }
        let workbench = cx.entity().downgrade();
        crate::tasks::confirm(
            window,
            cx,
            format!("Open {name}?"),
            question,
            "Open",
            "Don't Open",
            false,
            move |yes, window, cx| {
                if !yes {
                    return drop(pending);
                }
                // Answered by `open`, not by the guard.
                let mut pending = pending;
                pending.answered = true;
                let _ = workbench.update(cx, |workbench, cx| open(workbench, window, cx));
            },
        );
    }

    fn agent_close_workspace(
        &mut self,
        target: String,
        terminal: Entity<TerminalView>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = if target.starts_with('/') {
            let folder = crate::workbench::workspace::normalize(Path::new(&target));
            self.workspaces
                .iter()
                .position(|w| w.kind == Kind::Folder && w.root == folder)
        } else {
            let named: Vec<usize> = (0..self.workspaces.len())
                .filter(|&i| self.workspaces[i].name() == target)
                .collect();
            if named.len() > 1 {
                return send(
                    &reply,
                    ControlResponse::failure(format!(
                        "{} workspaces are named {target}: give its folder instead.",
                        named.len()
                    )),
                );
            }
            named.first().copied()
        };
        let Some(index) = index else {
            return send(
                &reply,
                ControlResponse::failure(format!(
                    "No workspace {target} is open in this window (list them with list_workspaces)."
                )),
            );
        };
        let caller_index = self.workspace_index_of(&terminal);
        if caller_index == Some(index) {
            return send(
                &reply,
                ControlResponse::failure(
                    "That's the workspace you're running in: the user closes it.",
                ),
            );
        }
        if !self.can_close_workspace(index) {
            return send(
                &reply,
                ControlResponse::failure(
                    "Scratch is the only workspace left, and a window always keeps one.",
                ),
            );
        }
        let workspace = &self.workspaces[index];
        let (id, name) = (workspace.id, workspace.name());
        let caller_id = terminal.read(cx).agent.id.clone();
        let idle = !workspace.all_surfaces().any(|s| s.is_dirty(cx))
            && workspace
                .all_surfaces()
                .filter_map(Surface::terminal)
                .all(|t| t.read(cx).running_processes() == 0);
        let quiet = SettingsStore::get(cx).agent_workspaces == "allow"
            && workspace.opened_by_agent.as_ref() == Some(&caller_id)
            && idle;
        if quiet {
            self.remove_workspace(index, true, window, cx);
            self.offer_undo_close(window, cx);
            return send(
                &reply,
                ControlResponse::ok_message(format!("Closed {name}. The user can Undo.")),
            );
        }
        let who = requester(&terminal, caller_index.map(|i| &self.workspaces[i]), cx);
        let tabs = workspace.tabs.len();
        let what = match &workspace.kind {
            Kind::Scratch => "Scratch".to_string(),
            Kind::Folder => format!("{name} ({})", workspace.root.display()),
        };
        let workspace_repo =
            (workspace.kind == Kind::Folder).then(|| workspace.root.to_string_lossy().into_owned());
        let cancel_reply = reply.clone();
        let pending = Pending {
            reply,
            declined: format!("The user kept {name} open."),
            answered: false,
        };
        if !crate::agents::notify::app_in_front(cx) {
            window.request_attention();
        }
        let close_confirmed = move |workbench: &mut Workbench,
                                    pending: Rc<std::cell::RefCell<Option<Pending>>>,
                                    window: &mut Window,
                                    cx: &mut Context<Workbench>| {
            // Then unsaved files and running commands, as closing
            // it yourself asks.
            workbench.confirm_close(
                crate::workbench::close_flow::Target::Workspace(id),
                impulse_kit::close_risk::CloseRiskAction::CloseTab,
                Default::default(),
                window,
                cx,
                Rc::new(move |w, window, cx| {
                    let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) else {
                        return;
                    };
                    let name = w.workspaces[index].name();
                    w.remove_workspace(index, true, window, cx);
                    w.offer_undo_close(window, cx);
                    if let Some(pending) = pending.borrow_mut().take() {
                        pending.answer(ControlResponse::ok_message(format!(
                            "Closed {name}. The user can Undo."
                        )));
                    }
                }),
            );
        };
        let question = format!(
            "{who} wants to close the workspace {what} and its {tabs} tab{}. You can Undo it.",
            if tabs == 1 { "" } else { "s" }
        );
        if crate::agents::requests::uses_inbox_prompts(cx) {
            let pending_cell = Rc::new(std::cell::RefCell::new(Some(pending)));
            let review_action: crate::agents::requests::RequestAction = {
                let (name, question, pending_cell) =
                    (name.clone(), question.clone(), pending_cell.clone());
                Box::new(move |_, window, cx| {
                    let workbench = cx.entity().downgrade();
                    crate::tasks::confirm(
                        window,
                        cx,
                        format!("Close {name}?"),
                        question,
                        "Close Workspace",
                        "Keep Open",
                        true,
                        move |yes, window, cx| {
                            if !yes {
                                return drop(pending_cell.borrow_mut().take());
                            }
                            let pending = pending_cell.clone();
                            let _ = workbench.update(cx, |workbench, cx| {
                                close_confirmed(workbench, pending, window, cx)
                            });
                        },
                    );
                })
            };
            let approve_action: crate::agents::requests::RequestAction = {
                let pending_cell = pending_cell.clone();
                Box::new(move |workbench, window, cx| {
                    close_confirmed(workbench, pending_cell, window, cx);
                })
            };
            let decline_action: crate::agents::requests::RequestAction = {
                let pending_cell = pending_cell.clone();
                Box::new(move |_, _, _| {
                    drop(pending_cell.borrow_mut().take());
                })
            };
            let close_pending = pending_cell.clone();
            let req = crate::agents::requests::PendingRequest::new(
                crate::agents::requests::RequestKind::CloseWorkspace,
                format!("Close workspace · {name}"),
                who,
                workspace_repo,
                Some(format!(
                    "{what} ({tabs} tab{})",
                    if tabs == 1 { "" } else { "s" }
                )),
                "Review…",
                Some("Close"),
                "Keep Open",
                move || cancel_reply.is_closed(),
                review_action,
                Some(approve_action),
                decline_action,
                move || {
                    if let Some(mut pending) = close_pending.borrow_mut().take() {
                        pending.declined = "The window closed.".into();
                        drop(pending);
                    }
                },
            );
            self.enqueue_agent_request(req, window, cx);
            return;
        }
        let workbench = cx.entity().downgrade();
        crate::tasks::confirm(
            window,
            cx,
            format!("Close {name}?"),
            question,
            "Close Workspace",
            "Keep Open",
            true,
            move |yes, window, cx| {
                if !yes {
                    return drop(pending);
                }
                let pending = Rc::new(std::cell::RefCell::new(Some(pending)));
                let _ = workbench.update(cx, |workbench, cx| {
                    close_confirmed(workbench, pending, window, cx)
                });
            },
        );
    }

    // MARK: Terminals

    /// `impulse split` / `impulse tab`, and an agent's open_terminal: a
    /// terminal in the caller's workspace (the window's shown one from
    /// outside any), beside the caller's pane or in a new tab. In the
    /// background (open_terminal unless it asks to focus) the user's view
    /// stays as it was.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_terminal_control(
        &mut self,
        request: &ControlRequest,
        caller: Option<Entity<TerminalView>>,
        cwd: Option<String>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let args = &request.arguments;
        let via_mcp = request.via_mcp();
        let background = args.contains_key("background");
        let command = args
            .get("command")
            .cloned()
            .filter(|c| !c.trim().is_empty());
        let setting = SettingsStore::get(cx).agent_terminal_commands.clone();
        if via_mcp && setting == "off" {
            return send(
                &reply,
                ControlResponse::failure(
                    "Opening terminals from agents is turned off in Impulse's settings (agent_terminal_commands).",
                ),
            );
        }
        // An agent's command waits for the user's Return unless they chose
        // otherwise; one typed in a shell runs, as it always has.
        let typed = via_mcp && command.is_some() && setting != "run";
        let caller_index = caller.as_ref().and_then(|c| self.workspace_index_of(c));
        let index = caller_index.unwrap_or(self.active);
        let dir = cwd
            .map(PathBuf::from)
            .filter(|d| d.is_dir())
            .or_else(|| self.workspaces.get(index).map(Workspace::default_directory))
            .unwrap_or_else(crate::workbench::workspace::home);
        let commands = if typed {
            Vec::new()
        } else {
            command.iter().cloned().collect()
        };
        let surface = self.new_terminal(dir.clone(), commands, window, cx);
        let Some(new) = surface.terminal().cloned() else {
            return;
        };
        new.update(cx, |t, cx| {
            if typed {
                if let Some(command) = &command {
                    t.set_draft(command, cx);
                }
            }
            if via_mcp {
                t.opened_by = caller.as_ref().map(|c| c.read(cx).agent.id.clone());
            }
        });
        if request.command == "tab" {
            if background {
                self.insert_tab(index, surface);
                cx.notify();
            } else {
                self.add_tab(index, surface, window, cx);
            }
        } else {
            let axis = if args.get("direction").map(String::as_str) == Some("down") {
                SplitAxis::Vertical
            } else {
                SplitAxis::Horizontal
            };
            self.split_beside(caller.as_ref(), surface, axis, background, window, cx);
        }
        if !via_mcp {
            return send(&reply, ControlResponse::ok());
        }
        let opened = OpenedTerminal {
            terminal: new.read(cx).agent.short_id(),
            folder: dir.to_string_lossy().into_owned(),
            command,
            typed,
        };
        let json = args.contains_key("json");
        send(
            &reply,
            ControlResponse::answer(&opened, opened.text(), json),
        );
    }

    /// Split the pane holding `caller` (the focused one when there's none),
    /// putting `surface` beside it. In the background, the tab's focus and
    /// zoom stay as they were and the window shows what it showed.
    fn split_beside(
        &mut self,
        caller: Option<&Entity<TerminalView>>,
        surface: Surface,
        axis: SplitAxis,
        background: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !background {
            if let Some(caller) = caller {
                self.reveal_surface(&Surface::Terminal(caller.clone()), cx);
            }
            return self.split_focused(surface, axis, window, cx);
        }
        let pane = self.next_id();
        let caller_id = caller.map(|c| crate::workbench::surface_id(&Surface::Terminal(c.clone())));
        let found = caller_id.and_then(|id| {
            self.workspaces.iter_mut().find_map(|w| {
                w.tabs.iter_mut().find_map(|tab| {
                    let at = tab.pane_of(|s| crate::workbench::surface_id(s) == id)?;
                    Some((tab, at))
                })
            })
        });
        let Some((tab, at)) = found else {
            let active = self.active;
            self.insert_tab(active, surface);
            return cx.notify();
        };
        let (focused, zoomed) = (tab.focused, tab.zoomed);
        tab.focused = at;
        tab.split(pane, surface, axis, false);
        tab.focused = focused;
        tab.zoomed = zoomed;
        cx.notify();
    }

    /// close_terminal: a terminal the caller's agent opened.
    pub(crate) fn close_terminal_control(
        &mut self,
        request: &ControlRequest,
        caller: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(caller) = caller else {
            return send(
                &reply,
                ControlResponse::failure("Run this inside an Impulse terminal."),
            );
        };
        let id = request
            .argument("terminal")
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let caller_id = caller.read(cx).agent.id.clone();
        let target = self
            .workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .filter_map(Surface::terminal)
            .find(|t| t.read(cx).agent.short_id() == id)
            .cloned();
        let Some(target) = target else {
            return send(
                &reply,
                ControlResponse::failure(format!("No terminal {id} is open in this window.")),
            );
        };
        if target.read(cx).opened_by.as_ref() != Some(&caller_id) {
            return send(
                &reply,
                ControlResponse::failure(format!(
                    "Terminal {id} isn't one you opened with open_terminal, so the user closes it."
                )),
            );
        }
        self.close_surface(&Surface::Terminal(target), window, cx);
        send(
            &reply,
            ControlResponse::ok_message(format!("Closed terminal {id}.")),
        );
    }

    // MARK: The editor

    /// `impulse editor` / get_editor_context: the file the user is looking
    /// at in the caller's workspace (or looked at last), its cursor and
    /// selection, and the other open files.
    pub(crate) fn editor_context(
        &self,
        request: &ControlRequest,
        caller: Option<&Entity<TerminalView>>,
        cx: &gpui_kit::App,
    ) -> ControlResponse {
        let Some(caller) = caller else {
            return ControlResponse::failure("Run this inside an Impulse terminal.");
        };
        let Some(index) = self.workspace_index_of(caller) else {
            return ControlResponse::failure(
                "This terminal isn't in a workspace, so it has no editor beside it.",
            );
        };
        let workspace = &self.workspaces[index];
        let root = workspace.default_directory().to_string_lossy().into_owned();
        let shown = index == self.active;
        let editors: Vec<&Entity<EditorTab>> = workspace
            .all_surfaces()
            .filter_map(Surface::editor)
            .collect();
        let in_active_tab = |editor: &Entity<EditorTab>| {
            workspace
                .active_tab()
                .is_some_and(|tab| tab.panes.values().any(|s| s.editor() == Some(editor)))
        };
        let viewed = workspace
            .viewed_editor
            .as_ref()
            .and_then(|e| e.upgrade())
            .filter(|e| editors.contains(&e));
        // The editor in front, else the one last looked at, else one beside
        // the agent in its tab.
        let current = workspace
            .active_tab()
            .and_then(|tab| tab.focused_surface().editor().cloned())
            .or_else(|| viewed.clone())
            .or_else(|| {
                editors
                    .iter()
                    .find(|e| in_active_tab(e))
                    .map(|e| (*e).clone())
            });
        let path_of = |editor: &EditorTab| {
            let path = editor.path.to_string_lossy();
            if editor.untitled.is_some() {
                editor.title.clone()
            } else {
                crate::control::review::relative(&path, &root)
            }
        };
        let current = current.map(|entity| {
            let editor = entity.read(cx);
            let (line, column) = editor.cursor(cx);
            CurrentEditor {
                path: path_of(editor),
                line,
                column,
                unsaved: editor.dirty,
                visible: shown && in_active_tab(&entity),
                selection: editor
                    .selected_text(cx)
                    .map(|(text, start, end)| Selection::new(&text, start, end)),
            }
        });
        let mut open: Vec<OpenEditor> = editors
            .iter()
            .map(|e| {
                let editor = e.read(cx);
                OpenEditor {
                    path: path_of(editor),
                    unsaved: editor.dirty,
                }
            })
            .collect();
        open.sort_by(|a, b| a.path.cmp(&b.path));
        open.dedup();
        let context = EditorContext {
            workspace: root,
            current,
            open,
        };
        ControlResponse::answer(
            &context,
            context.text(),
            request.arguments.contains_key("json"),
        )
    }
}
