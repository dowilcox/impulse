//! Agents in the window's chrome (the Swift `AgentViews` and the agent
//! parts of `TabManager` and `MainWindowController`): the status glyph on
//! titlebar tabs and sidebar rows, the attention dot, desktop notifications
//! for the window's terminals, Review Last Agent Turn and Next Agent
//! Needing You. The Agents menu and Agent Activity are in `agent_activity`.

use std::time::Instant;

use gpui_kit::{div, prelude::*, px, AnyElement, App, Context, Entity, EntityId, Window};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{ChromePalette, Rgba as KitRgba};

use crate::agents::tracker::{urgency, AgentSignal};
use crate::terminal::view::TerminalView;
use crate::workbench::chrome::{hsla, icon};
use crate::workbench::workspace::{Surface, Tab};
use crate::workbench::Workbench;

/// The commands `Workbench::run_command` hands to `run_agent_command`.
pub const AGENT_COMMANDS: [&str; 8] = [
    "agent_hooks",
    "agent_mcp_server",
    "review_agent_turn",
    "next_agent",
    "review_next_agent_request",
    "agent_composer",
    "send_selection_to_agent",
    "agent_activity",
];

/// One agent of the window, for Next Agent and sending text to one.
#[derive(Clone)]
pub struct AgentSummary {
    pub terminal: Entity<TerminalView>,
    pub agent_name: String,
    pub tab_title: String,
    pub workspace_name: String,
    pub state: AgentState,
    pub since: Instant,
}

pub fn state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "Idle",
        AgentState::Working => "Working",
        AgentState::NeedsInput => "Needs your input",
        AgentState::Done => "Finished",
        AgentState::Exited => "Exited",
    }
}

/// How often what says how long ago something was is drawn again, while it's
/// on screen.
pub(crate) const AGES_STEP: std::time::Duration = std::time::Duration::from_secs(30);

/// How far round the working ring is: one turn every 900 ms, in twelve
/// steps (`Workbench::start_spinner` draws what shows one again for each, rather
/// than every frame).
pub(crate) const SPINNER_STEP: std::time::Duration = std::time::Duration::from_millis(75);

fn spinner_start() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
}

/// Delay until the next discrete 75 ms (`SPINNER_STEP`) boundary of
/// `spinner_turn()`, plus a 1 ms guard so timer wakeups always land inside the
/// next step without polling.
pub(crate) fn next_spinner_step_delay() -> std::time::Duration {
    let step_ns = SPINNER_STEP.as_nanos();
    let rem_ns = spinner_start().elapsed().as_nanos() % step_ns;
    std::time::Duration::from_nanos((step_ns - rem_ns) as u64 + 1_000_000)
}

fn spinner_turn() -> f32 {
    #[cfg(debug_assertions)]
    if crate::debug_snapshot::checks_kept() {
        return 0.;
    }
    let elapsed = spinner_start().elapsed().as_millis();
    ((elapsed % 900) * 12 / 900) as f32 / 12.
}

/// Swift's `ProgressRing(progress: nil, color: chrome.working)`.
pub(crate) fn working_ring(size: f32, line_width: f32, p: &ChromePalette) -> AnyElement {
    crate::workbench::chrome::parts::ring_place(size, line_width, p.working)
        .unwrap_or_else(|| swift_ring(None, p.working, size, line_width, ring_turn()))
}

/// How far round a working ring is drawn now.
pub(crate) fn ring_turn() -> f32 {
    if crate::settings::display_options::reduce_motion() {
        0.
    } else {
        spinner_turn()
    }
}

/// Swift's `ProgressRing` at `size` with `line_width`.
pub(crate) fn swift_ring(
    progress: Option<f32>,
    color: KitRgba,
    size: f32,
    line_width: f32,
    turn: f32,
) -> AnyElement {
    crate::workbench::chrome::progress_ring(progress, color, size, line_width, turn)
        .into_any_element()
}

/// A coding agent's state at a glance: a spinner while it works, a bot
/// with a badge when it wants the user, a quiet bot otherwise. The badges
/// differ in shape as well as color: a solid dot asks for input, a check
/// mark says it finished.
pub fn agent_glyph(state: AgentState, size: f32, p: &ChromePalette) -> AnyElement {
    match state {
        // Swift's ProgressRing with no progress, turning every 0.9 s (still
        // with Reduce Motion on).
        AgentState::Working => div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(size))
            .flex_none()
            .child(working_ring(size - 1., 1.6, p))
            .into_any_element(),
        AgentState::NeedsInput | AgentState::Done => {
            let badge = if state == AgentState::NeedsInput {
                div()
                    .size(px(size * 0.45))
                    .rounded_full()
                    .bg(hsla(p.attention))
                    .into_any_element()
            } else {
                icon("check", size * 0.6, p.success).into_any_element()
            };
            div()
                .relative()
                .size(px(size))
                .flex_none()
                .child(icon("bot", size, p.text_secondary))
                .child(
                    div()
                        .absolute()
                        .top(px(-size * 0.12))
                        .right(px(-size * 0.18))
                        .child(badge),
                )
                .into_any_element()
        }
        AgentState::Idle | AgentState::Exited => {
            icon("bot", size, p.text_tertiary).into_any_element()
        }
    }
}

/// The attention dot (or the dirty dot) at the right of a tab.
pub fn status_dot(size: f32, color: KitRgba) -> AnyElement {
    div()
        .size(px(size))
        .rounded_full()
        .bg(hsla(color))
        .into_any_element()
}

impl Workbench {
    /// Desktop notifications and redraws for a new terminal's agent.
    pub(crate) fn watch_agent(
        &mut self,
        terminal: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(
            terminal,
            window,
            |workbench, terminal, signal, window, cx| {
                workbench.agent_signal(terminal, signal, window, cx)
            },
        )
        .detach();
    }

    fn agent_signal(
        &mut self,
        terminal: &Entity<TerminalView>,
        signal: &AgentSignal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match signal {
            AgentSignal::Changed => {
                // Wake open `AgentActivityView` tabs without busting cached chrome parts.
                crate::agents::messages::bump_subagent_activity();
                // After this update: it reads every window's workbench.
                gpui_kit::App::defer(cx, crate::settings::badge::update);
                cx.notify()
            }
            AgentSignal::SendToAgent(text) => {
                self.send_to_best_agent(text, Some(terminal.entity_id()), window, cx)
            }
            AgentSignal::ReviewTurn(index) => {
                self.review_agent_turn_at(terminal.clone(), *index, window, cx)
            }
            AgentSignal::RestoreTurn(index) => {
                self.restore_agent_turn(terminal.clone(), *index, window, cx)
            }
            AgentSignal::Compose => {
                self.reveal_surface(&Surface::Terminal(terminal.clone()), cx);
                self.toggle_agent_composer(window, cx)
            }
            AgentSignal::ReturnHeld(agent) => {
                let agent = if agent.is_empty() { "The agent" } else { agent };
                crate::ui::toasts::show(
                    window,
                    cx,
                    crate::ui::toasts::Toast::info(format!(
                        "{agent} is waiting for an answer, so Return wasn't pressed: it could \
                         have accepted the highlighted choice. Press it in the terminal to send."
                    )),
                );
            }
            AgentSignal::OpenFolder(folder) => {
                self.open_workspace(std::path::Path::new(folder), window, cx)
            }
            AgentSignal::Notify { title, body, sound } => {
                // In front, the tab's dot is enough.
                if crate::agents::notify::app_in_front(cx) {
                    return;
                }
                window.request_attention();
                let id = terminal.entity_id();
                let workspace = self
                    .workspaces
                    .iter()
                    .find(|w| {
                        w.all_surfaces()
                            .filter_map(Surface::terminal)
                            .any(|t| t.entity_id() == id)
                    })
                    .map(|w| w.name());
                let subtitle = workspace
                    .into_iter()
                    .chain([terminal.read(cx).display_title()])
                    .collect::<Vec<_>>()
                    .join(" · ");
                let sound = sound
                    .then(|| crate::settings::notification_sound::chosen(cx))
                    .flatten();
                // Clicking it (where the desktop says) shows the terminal.
                let Some(clicked) = crate::agents::notify::post(
                    title,
                    &subtitle,
                    body,
                    Some(id.as_u64()),
                    sound,
                    cx,
                ) else {
                    return;
                };
                let terminal = terminal.clone();
                cx.spawn_in(window, async move |workbench, cx| {
                    if clicked.recv().await.is_ok() {
                        let _ = workbench.update_in(cx, |workbench, window, cx| {
                            window.activate_window();
                            workbench.reveal_terminal(&terminal, window, cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// The tab's most pressing agent.
    pub(crate) fn tab_agent(tab: &Tab, cx: &App) -> Option<(String, AgentState)> {
        tab.panes
            .values()
            .filter_map(Surface::terminal)
            .filter_map(|t| {
                let tracker = &t.read(cx).agent;
                Some((
                    tracker.agent.as_ref()?.display_name.clone(),
                    tracker.state()?,
                ))
            })
            .max_by_key(|(_, state)| urgency(*state))
    }

    /// A terminal in the tab wants the user.
    pub(crate) fn tab_needs_attention(tab: &Tab, cx: &App) -> bool {
        tab.panes
            .values()
            .filter_map(Surface::terminal)
            .any(|t| t.read(cx).agent.needs_attention)
    }

    /// A tab's icon: its agent's glyph, a terminal's in `color`, a file's
    /// own, else `name` in the text color (the Swift tab's symbol image).
    pub(crate) fn tab_icon(
        &self,
        tab: &Tab,
        name: &str,
        size: f32,
        color: KitRgba,
        cx: &App,
    ) -> AnyElement {
        if let Some((_, state)) = Self::tab_agent(tab, cx) {
            return agent_glyph(state, size, &self.palette);
        }
        let surface = tab.focused_surface();
        if let Some(terminal) = surface.terminal() {
            let t = terminal.read(cx);
            // A program's progress (red for an error, the warning color
            // when paused), else its status dot.
            if let Some((state, percent)) = t.progress {
                use impulse_terminal::osc_scanner::ProgressState;
                let color = match state {
                    ProgressState::Error => self.palette.danger,
                    ProgressState::Paused => self.palette.warning,
                    _ => self.palette.working,
                };
                let fraction = (state != ProgressState::Indeterminate)
                    .then(|| percent.map(|p| p as f32 / 100.))
                    .flatten();
                return div()
                    .size(px(size))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(swift_ring(fraction, color, size - 1., 1.6, 0.))
                    .into_any_element();
            }
            if let Some(dot) = t.session_status.dot_color() {
                return div()
                    .size(px(size))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px((size * 0.6).round()))
                            .rounded_full()
                            .bg(crate::workbench::chrome::hsla(KitRgba::from_hex(dot))),
                    )
                    .into_any_element();
            }
        }
        // A terminal a program drives directly gets the filled glyph.
        if let Some(terminal) = surface.terminal() {
            let name = if terminal.read(cx).takes_grid() {
                "square-terminal"
            } else {
                "terminal"
            };
            return icon(name, size, color).into_any_element();
        }
        match surface.file_icon(cx) {
            Some(path) => gpui_kit::img(path)
                .size(px(size + 1.))
                .flex_none()
                .into_any_element(),
            None => icon(name, size + 1., self.palette.text).into_any_element(),
        }
    }

    /// Every agent in the window, most urgent first.
    pub(crate) fn agent_summaries(&self, cx: &App) -> Vec<AgentSummary> {
        let mut agents: Vec<AgentSummary> = self
            .workspaces
            .iter()
            .flat_map(|workspace| {
                workspace
                    .all_surfaces()
                    .filter_map(Surface::terminal)
                    .filter_map(move |terminal| {
                        let view = terminal.read(cx);
                        let tracker = &view.agent;
                        Some(AgentSummary {
                            terminal: terminal.clone(),
                            agent_name: tracker.agent.as_ref()?.display_name.clone(),
                            tab_title: view.display_title(),
                            workspace_name: workspace.name(),
                            state: tracker.state()?,
                            since: tracker.machine.since(),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        agents.sort_by(|a, b| {
            urgency(b.state)
                .cmp(&urgency(a.state))
                .then(b.since.cmp(&a.since))
        });
        agents
    }

    /// On a workspace's row: a working ring, how many of its agents need the
    /// user, and apart from those how many finished unseen.
    pub(crate) fn workspace_agent_counts(&self, index: usize, cx: &App) -> Option<AnyElement> {
        let workspace = self.workspaces.get(index)?;
        let counts = self.workspace_counts(index, cx);
        let working = counts.working > 0 || workspace.subagent(cx).is_some_and(|s| s.is_running());
        let needs = counts.needs_you();
        if !working && needs == 0 && counts.finished == 0 {
            return None;
        }
        let p = &self.palette;
        let count = |glyph: &str, count: usize, color: KitRgba| {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(icon(glyph, 10., color))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.))
                        .text_color(hsla(color))
                        .child(count.to_string()),
                )
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .when(working, |d| d.child(working_ring(10., 1.4, p)))
                .when(needs > 0, |d| d.child(count("bot", needs, p.attention)))
                .when(counts.finished > 0, |d| {
                    d.child(count("check", counts.finished, p.text_secondary))
                })
                .into_any_element(),
        )
    }

    // MARK: Commands

    pub(crate) fn run_agent_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(part) = crate::agents::integration::part_for(id) {
            return self.present_agent_integration(part, window, cx);
        }
        match id {
            "review_agent_turn" => {
                let terminal = self.active_terminal().cloned();
                self.review_last_agent_turn(terminal, window, cx)
            }
            "next_agent" => self.reveal_next_waiting_agent(window, cx),
            "review_next_agent_request" => self.review_next_agent_request(window, cx),
            "agent_composer" => self.toggle_agent_composer(window, cx),
            "send_selection_to_agent" => self.send_editor_selection_to_agent(window, cx),
            "agent_activity" => self.toggle_agent_activity(window, cx),
            _ => {}
        }
    }

    /// The most recent turn of `terminal`'s agent, else the latest in the
    /// focused surface's repository.
    pub(crate) fn last_agent_turn(
        &self,
        terminal: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> Option<crate::agents::checkpoints::Turn> {
        terminal
            .and_then(|t| crate::agents::checkpoints::last_turn(&t.read(cx).agent.id))
            .or_else(|| {
                let dir = self
                    .focused_surface()
                    .and_then(|s| s.directory(cx))
                    .unwrap_or_else(|| self.workspace().default_directory());
                let root = impulse_git::branches::repo_root(&dir.to_string_lossy())?;
                crate::agents::checkpoints::last_turn_in_repo(&root)
            })
    }

    /// Open Review on the agent's most recent turn.
    pub(crate) fn review_last_agent_turn(
        &mut self,
        terminal: Option<Entity<TerminalView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(turn) = self.last_agent_turn(terminal.as_ref(), cx) else {
            return self.set_notice("No agent turns recorded yet in this repository.".into(), cx);
        };
        // Review opens for the focused surface's repository: the agent's.
        if let Some(terminal) = terminal {
            self.reveal_surface(&Surface::Terminal(terminal), cx);
        }
        self.open_review(Some(turn.scope()), window, cx);
    }

    /// Review one of the terminal's turns, by its index (`None`: the last).
    pub(crate) fn review_agent_turn_at(
        &mut self,
        terminal: Entity<TerminalView>,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = index else {
            return self.review_last_agent_turn(Some(terminal), window, cx);
        };
        let turns = crate::agents::checkpoints::turns(&terminal.read(cx).agent.id);
        let Some(turn) = turns.get(index) else {
            return;
        };
        self.reveal_surface(&Surface::Terminal(terminal), cx);
        self.open_review(Some(turn.scope()), window, cx);
    }

    /// Put the repository's files back to how they were when one of the
    /// terminal's turns started, after asking (a snapshot first, so Undo
    /// brings the newer state back).
    pub(crate) fn restore_agent_turn(
        &mut self,
        terminal: Entity<TerminalView>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let turns = crate::agents::checkpoints::turns(&terminal.read(cx).agent.id);
        let Some(turn) = turns.get(index).cloned() else {
            return;
        };
        let workbench = cx.entity().downgrade();
        crate::tasks::confirm(
            window,
            cx,
            format!("Restore files to before turn {}?", index + 1),
            format!(
                "Every file in the repository goes back to how it was when {} started that turn. \
                 Commits are kept, and you can undo this right after.",
                turn.agent_name
            ),
            "Restore",
            "Cancel",
            true,
            move |yes, window, cx| {
                if yes {
                    let _ =
                        workbench.update(cx, |w, cx| w.restore_turn_files(turn, index, window, cx));
                }
            },
        );
    }

    fn restore_turn_files(
        &mut self,
        turn: crate::agents::checkpoints::Turn,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = crate::git::repository_state::RepositoryStore::state(&turn.repo_root, cx);
        let start = turn.start.clone();
        let restoring = state.update(cx, |state, cx| {
            state.run(
                Some("Restoring…".into()),
                Some("restore agent checkpoint".into()),
                true,
                move |root, _| impulse_git::safety::restore(&start, &[] as &[&str], root),
                cx,
            )
        });
        cx.spawn_in(window, async move |workbench, cx| {
            let (result, snapshot) = restoring.await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if let Err(error) = result {
                    return workbench.present_git_error(&error, "Couldn't restore", window, cx);
                }
                let message = format!("Restored files to before turn {}", index + 1);
                let Some(snapshot) = snapshot else {
                    return crate::tasks::toast(
                        window,
                        cx,
                        crate::tasks::ToastKind::Success,
                        message,
                        None,
                        None,
                    );
                };
                let (undo_state, undo_workbench) = (state.clone(), cx.entity().downgrade());
                let undo: crate::tasks::Run = std::rc::Rc::new(move |window, cx| {
                    let snapshot = snapshot.clone();
                    let undoing = undo_state.update(cx, |state, cx| {
                        state.run(
                            None,
                            None,
                            false,
                            move |root, _| {
                                impulse_git::safety::restore(&snapshot, &[] as &[&str], root)
                            },
                            cx,
                        )
                    });
                    let workbench = undo_workbench.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let (result, _) = undoing.await;
                            if let Err(error) = result {
                                let _ = cx.update(|window, cx| {
                                    let _ = workbench.update(cx, |w, cx| {
                                        w.present_git_error(
                                            &error,
                                            "Couldn't undo the restore",
                                            window,
                                            cx,
                                        )
                                    });
                                });
                            }
                        })
                        .detach();
                });
                crate::tasks::toast(
                    window,
                    cx,
                    crate::tasks::ToastKind::Success,
                    message,
                    None,
                    Some(("Undo", undo)),
                );
            });
        })
        .detach();
    }

    /// The composer over the program in the focused terminal (an agent's
    /// TUI); closes again when it's open. At a prompt the input bar is the
    /// place to type, so it gets the keyboard instead.
    pub(crate) fn toggle_agent_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.active_terminal().cloned() else {
            return crate::tasks::toast(
                window,
                cx,
                crate::tasks::ToastKind::Info,
                "The composer writes to the program in a terminal.".into(),
                None,
                None,
            );
        };
        let (direct, open, cwd) = {
            let t = terminal.read(cx);
            (t.direct, t.agent.composer.is_some(), t.cwd.clone())
        };
        if !direct {
            return terminal.update(cx, |t, cx| t.focus(window, cx));
        }
        if open {
            return terminal.update(cx, |t, cx| t.close_composer(cx));
        }
        let workspace = self.workspace();
        let root = if workspace.kind == crate::workbench::workspace::Kind::Folder {
            workspace.root.to_string_lossy().into_owned()
        } else {
            cwd
        };
        let trusted = self.trust.is_trusted(&root);
        terminal.update(cx, |t, cx| t.open_composer_at(root, trusted, cx));
    }

    /// Show the terminal and give it the keyboard.
    pub(crate) fn reveal_terminal(
        &mut self,
        terminal: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_surface(&Surface::Terminal(terminal.clone()), cx);
        self.focus_active(window, cx);
    }

    /// Go to the next agent that needs the user.
    fn reveal_next_waiting_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting: Vec<AgentSummary> = self
            .agent_summaries(cx)
            .into_iter()
            .filter(|a| a.state.wants_user())
            .collect();
        if waiting.is_empty() {
            return self.set_notice("No agents are waiting for you.".into(), cx);
        }
        let current: Option<EntityId> = self.active_terminal().map(|t| t.entity_id());
        let start = waiting
            .iter()
            .position(|a| Some(a.terminal.entity_id()) == current)
            .map_or(0, |i| i + 1);
        let next = waiting[start % waiting.len()].terminal.clone();
        self.reveal_terminal(&next, window, cx);
    }

    /// Turn the working rings while a working ring is visible in this window
    /// and the window is in front. Looked at as each frame is drawn: an agent
    /// starting to work, the window coming to the front and Reduce Motion
    /// going off each draw one.
    pub(crate) fn start_spinner(
        &mut self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        if self.spinner.is_some() || !self.rings_turn(window, cx) {
            return;
        }
        self.spinner = Some(cx.spawn_in(window, async move |workbench, cx| loop {
            cx.background_executor()
                .timer(next_spinner_step_delay())
                .await;
            let turning = workbench.update_in(cx, |workbench, window, cx| {
                let turning = workbench.rings_turn(window, cx);
                if turning {
                    workbench.turn_rings(cx);
                } else {
                    workbench.spinner = None;
                }
                turning
            });
            if !matches!(turning, Ok(true)) {
                break;
            }
        }));
    }

    fn rings_turn(&self, window: &gpui_kit::Window, cx: &App) -> bool {
        window.is_window_active()
            && !crate::settings::display_options::reduce_motion()
            && (self.has_chrome_rings() || self.has_visible_pane_header_ring(cx))
    }

    fn has_visible_pane_header_ring(&self, cx: &App) -> bool {
        if self.activity_surface().is_some() {
            return false;
        }
        let Some(tab) = self.workspace().active_tab() else {
            return false;
        };
        let pane_headers = match crate::settings::store::SettingsStore::get(cx)
            .pane_headers
            .as_str()
        {
            "always" => true,
            "never" => false,
            _ => tab.panes.len() > 1,
        };
        if !pane_headers {
            return false;
        }
        if let Some(zoomed) = tab.zoomed.filter(|z| tab.panes.contains_key(z)) {
            return tab
                .panes
                .get(&zoomed)
                .and_then(Surface::terminal)
                .is_some_and(|t| t.read(cx).agent.state() == Some(AgentState::Working));
        }
        tab.panes
            .values()
            .filter_map(Surface::terminal)
            .any(|t| t.read(cx).agent.state() == Some(AgentState::Working))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_match_the_swift_app() {
        assert_eq!(state_label(AgentState::NeedsInput), "Needs your input");
        assert_eq!(state_label(AgentState::Done), "Finished");
    }
}
