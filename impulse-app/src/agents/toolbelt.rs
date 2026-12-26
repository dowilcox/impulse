//! Under an agent's terminal while it runs (the Swift `AgentToolbelt` and
//! `TerminalInputHost`): what the agent is doing, and the things done
//! around it: write to it (the composer), review its last turn, step back
//! through its turns, or put the files back to before one. The composer
//! takes the toolbelt's place while it's open.

use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{div, prelude::*, px, AnyElement, Context, FontWeight, MouseButton, Role, Window};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::subagents::Subagent;
use impulse_kit::chrome::Rgba as KitRgba;

use crate::agents::tracker::AgentSignal;
use crate::terminal::view::TerminalView;
use crate::ui::context_menu::{DropdownMenuButton as _, MenuSpec};
use crate::workbench::chrome::{hsla, icon, tooltip};

/// The toolbelt's height, its stand-in's too.
const TOOLBELT_HEIGHT: f32 = 32.;

/// "Working · 12s", "Finished 3m ago": the toolbelt's status.
pub fn status_text(state: AgentState, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let elapsed = if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    };
    match state {
        AgentState::Working => format!("Working · {elapsed}"),
        AgentState::NeedsInput => "Needs your input".into(),
        AgentState::Done => format!("Finished {elapsed} ago"),
        AgentState::Idle => "Idle".into(),
        AgentState::Exited => "Exited".into(),
    }
}

/// "Waiting on 2 subagents · 40s": the toolbelt's status while the agent's
/// turn ended with subagents still running in the background.
pub fn waiting_text(running: usize, elapsed: Duration) -> String {
    let working = status_text(AgentState::Working, elapsed);
    let elapsed = working.trim_start_matches("Working · ");
    match running {
        1 => format!("Waiting on 1 subagent · {elapsed}"),
        n => format!("Waiting on {n} subagents · {elapsed}"),
    }
}

/// The toolbelt's Subagents button: "Subagents · 2 running", or how many
/// finished once none run.
pub fn subagents_label(running: usize, total: usize) -> String {
    if running > 0 {
        format!("Subagents · {running} running")
    } else {
        format!("Subagents · {total} done")
    }
}

/// A subagent in the Subagents menu: "Fix the parser — running, Edit".
pub fn subagent_line(subagent: &Subagent) -> String {
    let state = if subagent.is_running() {
        match &subagent.last_tool {
            Some(tool) => format!("running, {tool}"),
            None => "running".into(),
        }
    } else {
        "finished".into()
    };
    format!("{} — {state}", subagent.label())
}

/// When a turn started: the time today, else the day too (turns restored
/// from an earlier session can be from another day).
pub fn started_label(started: DateTime<Local>, now: DateTime<Local>) -> String {
    let time = started.format("%-I:%M %p").to_string();
    let day = started.date_naive();
    if day == now.date_naive() {
        time
    } else if now.date_naive().pred_opt() == Some(day) {
        format!("Yesterday at {time}")
    } else {
        format!("{} at {time}", started.format("%b %-d, %Y"))
    }
}

/// "Turn 3 · 2:14 PM (running)".
pub fn turn_label(index: usize, started: SystemTime, running: bool) -> String {
    let started = started_label(DateTime::<Local>::from(started), Local::now());
    format!(
        "Turn {} · {started}{}",
        index + 1,
        if running { " (running)" } else { "" }
    )
}

impl TerminalView {
    /// What sits between the grid and the input bar for the terminal in
    /// front: the composer while it's open over a program, else the
    /// toolbelt while an agent runs.
    pub(crate) fn agent_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(composer) = self.composer_element(window, cx) {
            return Some(composer);
        }
        if std::mem::take(&mut self.agent.composer_focus_pending) {
            // The composer closed: the keyboard goes back to the program.
            cx.defer_in(window, |view, window, cx| view.focus(window, cx));
        }
        let Some(state) = self.agent.state().filter(|s| *s != AgentState::Exited) else {
            self.agent.toolbelt_tick = None;
            return None;
        };
        if !self.has_live_bar() {
            // The other panes of a split keep the toolbelt's height, so no
            // grid resizes as the focus moves between them.
            self.agent.toolbelt_tick = None;
            return Some(self.toolbelt_placeholder());
        }
        Some(self.toolbelt(state, cx))
    }

    /// Where the toolbelt sits in an agent's terminal that doesn't have
    /// it (as `bar_placeholder` stands in for the input bar).
    fn toolbelt_placeholder(&self) -> AnyElement {
        let c = KitRgba::from_hex;
        div()
            .flex_none()
            .h(px(TOOLBELT_HEIGHT))
            .bg(hsla(c(&self.theme.bg_dark)))
            .border_t_1()
            .border_color(hsla(c(&self.theme.border)))
            .into_any_element()
    }

    fn toolbelt(&mut self, state: AgentState, cx: &mut Context<Self>) -> AnyElement {
        // The elapsed time moves on by itself.
        if self.agent.toolbelt_tick.is_none() {
            self.agent.toolbelt_tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |view, cx| {
                    view.agent.toolbelt_tick = None;
                    view.notify_controls(cx);
                });
            }));
        }
        let p = self.palette.clone();
        let c = KitRgba::from_hex;
        let name = self
            .agent
            .agent
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        let elapsed = Instant::now().saturating_duration_since(self.agent.machine.since());
        let running = self.agent.subagents.running_count();
        let status = if self.agent.machine.awaiting_subagents() && running > 0 {
            waiting_text(running, elapsed)
        } else {
            status_text(state, elapsed)
        };
        let id = self.agent.id.clone();
        let has_turns = crate::agents::checkpoints::has_turns(&id);
        let busy = matches!(state, AgentState::Working | AgentState::NeedsInput);
        let compose_hint = impulse_kit::keybindings::display_for(
            "agent_composer",
            &crate::settings::store::SettingsStore::get(cx).keybinding_overrides,
            impulse_kit::keybindings::Platform::current(),
        );
        let pill = |id: &'static str,
                    title: &'static str,
                    glyph: &'static str,
                    hint: Option<String>,
                    enabled: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .h(px(22.))
                .rounded(px(5.))
                .bg(hsla(p.raised))
                .when(!enabled, |d| d.opacity(0.5))
                .when(enabled, |d| {
                    d.cursor_pointer().hover(|d| d.bg(hsla(p.hover)))
                })
                .child(icon(glyph, 11., p.text_secondary))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_secondary))
                        .child(title),
                )
                .children(hint.map(|hint| {
                    div()
                        .text_size(px(10.))
                        .text_color(hsla(p.text_tertiary))
                        .child(hint)
                }))
        };
        let compose_tip = match &compose_hint {
            Some(hint) => format!("Open composer ({hint})"),
            None => "Open composer".to_string(),
        };
        let compose = pill(
            "toolbelt-compose",
            "Compose",
            "message-square-plus",
            compose_hint,
            true,
        )
        .role(Role::Button)
        .aria_label("Compose")
        .tooltip(tooltip(compose_tip))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(AgentSignal::Compose);
        }));
        let review = pill(
            "toolbelt-review",
            "Review Turn",
            "file-diff",
            None,
            has_turns,
        )
        .role(Role::Button)
        .aria_label("Review Turn")
        .tooltip(tooltip(if has_turns {
            "Review files changed in the last turn"
        } else {
            "No turns recorded yet"
        }))
        .when(has_turns, |d| {
            d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(AgentSignal::ReviewTurn(None));
                }))
        });
        let turns_menu = if has_turns {
            let view = cx.entity().downgrade();
            let pane = id.clone();
            Button::new("toolbelt-turns")
                .ghost()
                .compact()
                .small()
                .icon(gpui_kit::component::Icon::empty().path("icons/history.svg"))
                .label("Turns")
                .tooltip("Turns this agent took: review one, or restore the files to before it")
                .dropdown(move |_, _| {
                    let turns = crate::agents::checkpoints::turns(&pane);
                    if turns.is_empty() {
                        return MenuSpec::new().item_enabled("No turns yet", false, |_, _| {});
                    }
                    let mut menu = MenuSpec::new();
                    for (index, turn) in turns.iter().enumerate().rev().take(12) {
                        // Only the newest turn of an agent that's mid-turn is
                        // running; one restored from an earlier session isn't.
                        let running = busy && index + 1 == turns.len() && turn.end.is_none();
                        let label = turn_label(index, turn.start.date, running);
                        let (review, restore) = (view.clone(), view.clone());
                        menu = menu
                            .separator()
                            .item(format!("Review {label}"), move |_, cx| {
                                let _ = review.update(cx, |_, cx| {
                                    cx.emit(AgentSignal::ReviewTurn(Some(index)))
                                });
                            })
                            .item(
                                format!("Restore Files to Before {label}…"),
                                move |_, cx| {
                                    let _ = restore.update(cx, |_, cx| {
                                        cx.emit(AgentSignal::RestoreTurn(index))
                                    });
                                },
                            );
                    }
                    menu
                })
        } else {
            Button::new("toolbelt-turns")
                .ghost()
                .compact()
                .small()
                .disabled(true)
                .opacity(0.5)
                .icon(gpui_kit::component::Icon::empty().path("icons/history.svg"))
                .label("Turns")
                .tooltip("No turns recorded yet")
                .into_any_element()
        };
        let subagents = self.subagents_menu(cx);
        // Another agent's message, waiting for the user's draft.
        let held = crate::agents::messages::held_for_draft(&id).map(|sender| {
            div()
                .id("toolbelt-message")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .h(px(22.))
                .rounded(px(5.))
                .bg(hsla(p.raised))
                .cursor_pointer()
                .hover(|d| d.bg(hsla(p.hover)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(format!(
                        "A message from {sender} waits until you send or clear what you've typed. Insert types it after your text; press Return to send both."
                    ))
                    .build(window, cx)
                })
                .child(icon("inbox", 11., p.text_secondary))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_secondary))
                        .child("Message waiting · Insert"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        let pane = view.agent.id.clone();
                        crate::agents::messages::insert_held(&pane, view, cx);
                    }),
                )
        });
        div()
            .id("agent-toolbelt")
            .flex()
            .flex_none()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .h(px(TOOLBELT_HEIGHT))
            .bg(hsla(c(&self.theme.bg_dark)))
            .border_t_1()
            .border_color(hsla(c(&self.theme.border)))
            .font_family(crate::workbench::UI_FONT)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .child(crate::agents::views::agent_glyph(state, 12., &p)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(p.text))
                            .child(name),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_secondary))
                            .child(status),
                    )
                    .children(self.agent.status_message.clone().map(|message| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(message)
                    })),
            )
            .children(held)
            .children(subagents)
            .child(compose)
            .child(review)
            .child(turns_menu)
            .into_any_element()
    }

    /// The Subagents button, while the agent has run any in this batch:
    /// each one with what it was asked to do and whether it's done, its
    /// worktree to open, and its report to copy.
    fn subagents_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = &self.agent.subagents;
        if list.is_empty() {
            return None;
        }
        let label = subagents_label(list.running_count(), list.all().len());
        let view = cx.entity().downgrade();
        let button = Button::new("toolbelt-subagents")
            .ghost()
            .compact()
            .small()
            .icon(gpui_kit::component::Icon::empty().path("icons/bot.svg"))
            .label(label)
            .tooltip("The subagents this agent started")
            .dropdown(move |_, cx| {
                let mut menu = MenuSpec::new();
                let Some(terminal) = view.upgrade() else {
                    return menu;
                };
                for subagent in terminal.read(cx).agent.subagents.all() {
                    let line = subagent_line(subagent);
                    let worktree = subagent
                        .worktree
                        .as_ref()
                        .filter(|folder| std::path::Path::new(folder).is_dir());
                    let result = &subagent.result;
                    if worktree.is_none() && result.is_none() {
                        menu = menu.item_enabled(line, false, |_, _| {});
                        continue;
                    }
                    let mut actions = MenuSpec::new();
                    if let Some(folder) = worktree.cloned() {
                        let view = view.clone();
                        actions = actions.item("Open Worktree", move |_, cx| {
                            let _ = view.update(cx, |_, cx| {
                                cx.emit(AgentSignal::OpenFolder(folder.clone()))
                            });
                        });
                    }
                    if let Some(result) = result.clone() {
                        actions = actions.item("Copy Report", move |_, cx| {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                result.clone(),
                            ));
                        });
                    }
                    menu = menu.submenu(line, actions);
                }
                menu
            });
        Some(button.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    #[test]
    fn statuses_read_like_the_swift_app() {
        let s = Duration::from_secs;
        assert_eq!(status_text(AgentState::Working, s(12)), "Working · 12s");
        assert_eq!(status_text(AgentState::Working, s(185)), "Working · 3m");
        assert_eq!(status_text(AgentState::Done, s(3720)), "Finished 1h 2m ago");
        assert_eq!(
            status_text(AgentState::NeedsInput, s(5)),
            "Needs your input"
        );
        assert_eq!(status_text(AgentState::Idle, s(5)), "Idle");
        assert_eq!(waiting_text(1, s(40)), "Waiting on 1 subagent · 40s");
        assert_eq!(waiting_text(3, s(185)), "Waiting on 3 subagents · 3m");
    }

    #[test]
    fn subagents_read_as_what_they_were_asked() {
        assert_eq!(subagents_label(2, 5), "Subagents · 2 running");
        assert_eq!(subagents_label(0, 5), "Subagents · 5 done");
        let mut list = impulse_kit::agents::subagents::Subagents::default();
        let now = Instant::now();
        list.launching(Some("Fix the parser"), None, false);
        list.started("a", "general-purpose", None, now);
        list.used_tool("a", "Edit");
        list.launching(None, Some("Explore"), false);
        list.started("b", "Explore", None, now);
        list.stopped("b", Some("Found it"), now);
        let lines: Vec<String> = list.all().iter().map(subagent_line).collect();
        assert_eq!(
            lines,
            ["Fix the parser — running, Edit", "Explore — finished"]
        );
    }

    #[test]
    fn turns_say_the_day_when_it_isnt_today() {
        let now = Local.with_ymd_and_hms(2026, 10, 24, 15, 0, 0).unwrap();
        let today = Local.with_ymd_and_hms(2026, 10, 24, 9, 5, 0).unwrap();
        let yesterday = Local.with_ymd_and_hms(2026, 10, 23, 21, 30, 0).unwrap();
        let earlier = Local.with_ymd_and_hms(2026, 10, 3, 14, 14, 0).unwrap();
        assert_eq!(started_label(today, now), "9:05 AM");
        assert_eq!(started_label(yesterday, now), "Yesterday at 9:30 PM");
        assert_eq!(started_label(earlier, now), "Oct 3, 2026 at 2:14 PM");
    }
}
