use super::*;

impl Workbench {
    /// A task is archived: tell the agents that started it, subscribed to it,
    /// or asked to finish it. After a restart, which forgets their terminals,
    /// that's the agent in the workspace the task was asked for from, if only
    /// one runs there.
    pub(crate) fn tell_task_ended(
        &mut self,
        task: &crate::tasks::cleanup::ArchivedTask,
        cx: &mut Context<Self>,
    ) {
        let Some(ended) = &task.ended else { return };
        let folder = ended.path.clone();
        clear_task_starting(&folder);
        let main_canonical = task_registry::canonical(&task.main_root);
        let mut archived_ev = NewLifecycleEvent::new(
            AgentEventKind::TaskArchived,
            Some(main_canonical),
            ended.name(),
            folder.clone(),
        );
        archived_ev.detail = Some(ended.describe());
        record_lifecycle_event(archived_ev);
        let (followers, answered) = with(|s| {
            s.briefed_folders.remove(&folder);
            (
                // Not for another task made at the same path later.
                s.followers.remove(&folder).unwrap_or_default(),
                s.answering_archive.remove(&folder),
            )
        });
        let mut told: Vec<(FollowerEntry, String)> = followers
            .into_iter()
            .filter_map(|entry| running_agent(&entry.pane, cx).map(|agent| (entry, agent)))
            .collect();
        if told.is_empty() {
            let from = task.record.as_ref().and_then(|r| r.requested_from.as_ref());
            if let Some(from) = from {
                let parent_folder = task_registry::canonical(from);
                let explicitly_unsubbed = with(|s| {
                    s.unsubscribed
                        .contains(&(parent_folder.clone(), folder.clone()))
                });
                if !explicitly_unsubbed && parent_folder != folder {
                    let agents = agents_at(&parent_folder, Some((cx.entity_id(), self)), cx);
                    if let [only] = agents.as_slice() {
                        remember(&only.pane, &only.terminal);
                        told.push((
                            FollowerEntry {
                                pane: only.pane.clone(),
                                folder: parent_folder,
                                mask: FollowerEventMask::all(),
                            },
                            only.agent.clone(),
                        ));
                    }
                }
            }
        }
        with(|s| {
            // Clear explicit unsubscriptions for this archived task so they
            // don't accumulate or affect a future task at the same path.
            s.unsubscribed.retain(|(_, child)| child != &folder);
            let entries = told.iter().map(|(entry, _)| entry.clone()).collect();
            record_told_archived(s, folder.clone(), entries);
        });
        if !notifications_enabled(cx) {
            return;
        }
        let text = format!(
            "The task {} of {}, which you started or subscribed to, is done with. {} No answer is needed: go on with anything that waited for it.",
            ended.name(),
            name_of(&task.main_root),
            ended.describe()
        );
        for (entry, agent) in told {
            if entry.mask.archived && answered.as_ref() != Some(&entry.pane) {
                with(|s| {
                    s.mailbox.withdraw_notes(&entry.pane, &folder);
                });
                send_note(&entry.pane, &agent, &folder, &text, cx);
            }
        }
    }
}

// MARK: Waiting on a workspace

pub(crate) fn mark_task_starting(folder: &str) {
    let folder = normalize_workspace_folder(folder);
    with(|s| {
        s.starting_until
            .insert(folder, Instant::now() + TASK_STARTING_GRACE);
    });
    notify_lifecycle_watchers();
}

pub(crate) fn clear_task_starting(folder: &str) {
    let raw = task_registry::canonical(folder);
    let norm = normalize_workspace_folder(folder);
    let removed = with(|s| {
        let a = s.starting_until.remove(&raw).is_some();
        let b = s.starting_until.remove(&norm).is_some();
        a || b
    });
    if removed {
        notify_lifecycle_watchers();
    }
}

pub(crate) fn is_task_starting(folder: &str) -> bool {
    let raw = task_registry::canonical(folder);
    let norm = normalize_workspace_folder(folder);
    let now = Instant::now();
    with(|s| {
        s.starting_until.retain(|_, until| *until > now);
        s.starting_until.contains_key(&raw) || s.starting_until.contains_key(&norm)
    })
}

pub(crate) fn mark_task_briefed(folder: &str) {
    let folder = normalize_workspace_folder(folder);
    with(|s| {
        s.briefed_folders.insert(folder);
    });
}

pub(crate) fn folder_has_agent_brief(folder: &str) -> bool {
    let folder = normalize_workspace_folder(folder);
    if with(|s| s.briefed_folders.contains(&folder)) {
        return true;
    }
    // Across restarts, check `.git/impulse/tasks/<task>/brief.md` if it's a worktree task.
    let Some(common) = impulse_git::branches::common_git_directory(&folder) else {
        return false;
    };
    let task_name = name_of(&folder);
    impulse_kit::agents::task_requests::read_brief(&task_name, &common)
        .is_some_and(|b| !b.trim().is_empty())
}

/// `tasks wait`'s check: whether `folder` has an agent at work (or booting
/// within `create_task`'s 20 s startup grace window), or a message on its way
/// or unanswered.
pub(crate) fn folder_busy(folder: &str, cx: &App) -> bool {
    let folder = task_registry::canonical(folder);
    if !std::path::Path::new(&folder).exists() {
        return false;
    }
    with(|s| s.mailbox.pending_for_folder(&folder))
        || is_task_starting(&folder)
        || agents_at(&folder, None, cx)
            .iter()
            .any(|a| matches!(a.state, AgentState::Working | AgentState::NeedsInput))
}

/// `tasks wait` from `caller` on the agents in `folder`: an edge of the
/// wait graph while it waits, or the circle it would close.
pub(crate) fn start_waiting(caller: &str, folder: &str, cx: &App) -> Result<Option<u64>, String> {
    let canonical = normalize_workspace_folder(folder);
    let mut targets: Vec<String> = agents_at(&canonical, None, cx)
        .into_iter()
        .map(|a| a.pane)
        .filter(|p| p != caller)
        .collect();
    // During the 20 s startup grace window before the child agent attaches,
    // register the workspace's terminal pane IDs in `WaitGraph` immediately so
    // `follower_is_waiting_on` and cycle checks work without a startup gap.
    if targets.is_empty() && is_task_starting(&canonical) {
        for (workbench, _) in crate::workbench::session::workbenches(cx) {
            let workbench = workbench.read(cx);
            for ws in &workbench.workspaces {
                if ws.kind == Kind::Folder
                    && task_registry::canonical(&ws.root.to_string_lossy()) == canonical
                {
                    for term in ws.all_surfaces().filter_map(Surface::terminal) {
                        let pid = term.read(cx).agent.id.clone();
                        if pid != caller && !targets.contains(&pid) {
                            targets.push(pid);
                        }
                    }
                }
            }
        }
    }
    if targets.is_empty() {
        return Ok(None);
    }
    start_wait_edge(caller, &targets, None, cx)
        .map(|edge| {
            bump_activity();
            Some(edge)
        })
        .map_err(|_| {
            "its agent is waiting for your reply (or following this workspace), so waiting for it would form a cycle and hang you both. Finish your turn so your reply reaches it; wait again afterwards.".to_string()
        })
}

pub(crate) fn stop_waiting(edge: Option<u64>) {
    drop(Edge(edge));
}

// MARK: Sending

/// What a message's sender is, as the request found it.
#[derive(Clone)]
pub(super) struct Sender {
    pub(super) pane: String,
    pub(super) terminal: Entity<TerminalView>,
    pub(super) agent: String,
    pub(super) workspace: Option<String>,
    /// Its workspace's folder.
    pub(super) root: Option<String>,
    /// That folder's repository, by its main checkout (canonical, looked
    /// up off the main thread), and whether it's the main checkout.
    pub(super) repository: Option<String>,
    pub(super) in_main: bool,
}

impl Workbench {
    /// The workspace `terminal` is in.
    pub(super) fn workspace_of_terminal(
        &self,
        terminal: &Entity<TerminalView>,
    ) -> Option<&crate::workbench::workspace::Workspace> {
        let id = terminal.entity_id();
        self.workspaces.iter().find(|w| {
            w.all_surfaces()
                .filter_map(Surface::terminal)
                .any(|t| t.entity_id() == id)
        })
    }

    /// `impulse tasks send` (send_to_task).
    pub(crate) fn send_task_message(
        &mut self,
        request: &ControlRequest,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        let Command::Tasks(Tasks::Send(send)) = request.parsed() else {
            return failure(&reply, "usage: impulse tasks send <task>|--main <message>");
        };
        let json = request.wants_json();
        let body = cleaned(&send.message);
        if body.trim().is_empty() {
            return failure(&reply, "The message is empty.");
        }
        if body.len() > BRIEF_LIMIT {
            return failure(&reply, "The message holds more than 16 KB.");
        }
        let sender = {
            let tracker = &terminal.read(cx).agent;
            let workspace = self.workspace_of_terminal(&terminal);
            Sender {
                pane: tracker.id.clone(),
                terminal: terminal.clone(),
                agent: tracker
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    // A command run in a terminal without an agent.
                    .unwrap_or_else(|| "the terminal".into()),
                workspace: workspace.map(|w| w.name()),
                root: workspace.map(|w| w.root.to_string_lossy().into_owned()),
                repository: None,
                in_main: false,
            }
        };
        let Some(sender_root) = sender.root.clone() else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        remember(&sender.pane, &terminal);
        let target = send.task.clone();
        // Any repository's agents: the user is asked about each workspace
        // it sends to, as for its own repository's.
        let work = cx.background_spawn(async move {
            let resolved = resolve_anywhere(&cwd, &target)?;
            Ok::<_, String>((resolved, sender_repository(&sender_root)))
        });
        cx.spawn_in(window, async move |workbench, cx| {
            let resolved = work.await;
            let answered = workbench.update_in(cx, |workbench, window, cx| match resolved {
                Ok((resolved, (repository, in_main))) => workbench.send_resolved(
                    Sender {
                        repository,
                        in_main,
                        ..sender
                    },
                    resolved,
                    body,
                    send.now,
                    send.pane,
                    send.wait,
                    json,
                    reply.clone(),
                    window,
                    cx,
                ),
                Err(message) => failure(&reply, message),
            });
            if answered.is_err() {
                failure(&reply, "The window closed.");
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_resolved(
        &mut self,
        sender: Sender,
        resolved: Resolved,
        body: String,
        now: bool,
        pane: Option<String>,
        wait: Option<Option<f64>>,
        json: bool,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Decided again from the start if it has to wait for another
        // message's question.
        let again = (
            sender.clone(),
            resolved.clone(),
            body.clone(),
            pane.clone(),
            reply.clone(),
        );
        let agents = agents_at(&resolved.folder, Some((cx.entity_id(), self)), cx);
        let name = resolved.name.clone();
        let own = agents.iter().any(|a| a.pane == sender.pane);
        let others: Vec<&AgentTerminal> = agents.iter().filter(|a| a.pane != sender.pane).collect();
        let listed = || {
            others
                .iter()
                .map(|a| {
                    format!(
                        "{} in terminal {} ({})",
                        a.agent,
                        short(&a.pane),
                        describe_state(a.state)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let chosen = match (pane.as_deref().map(str::to_lowercase), others.len()) {
            (Some(pane), _) if sender.pane.to_lowercase().starts_with(&pane) && pane.len() >= 4 => {
                Err("That's your own terminal: send to another agent.".to_string())
            }
            (Some(pane), _) => {
                let found: Vec<&&AgentTerminal> = others
                    .iter()
                    .filter(|a| pane.len() >= 4 && a.pane.to_lowercase().starts_with(&pane))
                    .collect();
                match found.as_slice() {
                    [one] => Ok((**one).clone()),
                    _ if others.is_empty() => Err(format!("{name}: no agent is running.")),
                    _ => Err(format!(
                        "{name}: no agent in terminal {pane}. Its agents: {}.",
                        listed()
                    )),
                }
            }
            (None, 0) if own => Err(format!(
                "{name} is your own workspace, and no other agent runs there."
            )),
            (None, 0) => Err(format!("{name}: no agent is running.")),
            (None, 1) => Ok(others[0].clone()),
            (None, count) => Err(format!(
                "{name} runs {count} agents: {}. Say which with --pane <id> (send_to_task's pane).",
                listed()
            )),
        };
        let target = match chosen {
            Ok(target) => target,
            Err(message) => return failure(&reply, message),
        };
        remember(&target.pane, &target.terminal);
        // Only Pi (and Oh My Pi) and opencode take a message mid-turn.
        let steers = matches!(target.agent_id.as_str(), "pi" | "omp" | "opencode");
        let extra = (now && !steers).then(|| {
            format!(
                "{} takes messages only once it has finished what it's doing, so --now (now) made no difference.",
                target.agent
            )
        });
        let mode = if now && steers {
            Mode::Steer
        } else {
            Mode::FollowUp
        };
        let workspace = sender
            .workspace
            .clone()
            .or_else(|| sender.root.as_deref().map(name_of))
            .unwrap_or_default();
        let new = NewMessage {
            sender: sender.pane.clone(),
            sender_label: task_messages::sender_label(
                &sender.agent,
                &workspace,
                sender.repository.as_deref().map(name_of).as_deref(),
                sender.in_main,
            ),
            sender_root: sender
                .root
                .as_deref()
                .map(task_registry::canonical)
                .unwrap_or_default(),
            target: target.pane.clone(),
            target_folder: resolved.folder.clone(),
            target_name: name.clone(),
            target_is_main: resolved.is_main,
            agent: target.agent.clone(),
            body,
            mode,
        };
        let settings = SettingsStore::get(cx).clone();
        let project_trusted = !resolved.has_settings
            || crate::tasks::already_trusted_project_config(&resolved.main).is_some();
        let (allowed, sent) = with(|s| {
            (
                s.allowances.is_allowed(&sender.pane, &resolved.folder),
                s.allowances.sent(&sender.pane, &resolved.folder),
            )
        });
        let setting = MessageSetting::from_setting(&settings.agent_task_messages);
        let repository_trusted = self.trust.is_trusted(&resolved.main);
        let decision = task_requests::decide_message(
            setting,
            MessageRequest {
                repository_trusted,
                project_trusted,
                allowed_until_quit: allowed,
                sent_this_turn: sent,
                from_other_repository: sender.repository.as_deref()
                    != Some(task_registry::canonical(&resolved.main).as_str()),
            },
        );
        // Let through by trust alone, not by the user: checked again before
        // it goes (`drop_revoked`).
        let by_trust = !allowed && setting == MessageSetting::TrustedProjects && repository_trusted;
        let main = resolved.main.clone();
        let sender_pane = sender.pane.clone();
        let sender_terminal = sender.terminal.clone();
        let folder = resolved.folder.clone();
        let reply_for_deliver = reply.clone();
        let deliver = move |id: String, current: Option<(EntityId, &Workbench)>, cx: &mut App| {
            let reply = reply_for_deliver;
            with(|s| s.allowances.count(&sender_pane, &folder));
            sender_terminal.update(cx, |t, _| {
                t.agent.messaged_folders_this_turn.insert(folder.clone());
            });
            pump(&target.pane, cx);
            match wait {
                Some(timeout) => answer_when_replied(
                    id,
                    Some(sender_pane.clone()),
                    timeout,
                    json,
                    reply,
                    current,
                    cx,
                ),
                None => answer_sent(id, extra, json, reply, cx),
            }
        };
        match decision {
            MessageDecision::Refuse(why) => failure(&reply, why),
            MessageDecision::Send => {
                let id = with(|s| {
                    let id = s.mailbox.add(new, true, SystemTime::now());
                    if by_trust {
                        s.by_trust.insert(id.clone(), main);
                    }
                    id
                });
                bump_activity();
                deliver(id, Some((cx.entity_id(), self)), cx);
            }
            MessageDecision::Ask => {
                let at_cap = sent >= task_messages::MESSAGES_PER_TURN;
                if crate::agents::requests::uses_inbox_prompts(cx) {
                    let preview = new.body.trim().to_string();
                    let requester = new.sender_label.clone();
                    let target_name = new.target_name.clone();
                    let sender_pane_id = new.sender.clone();
                    let target_folder = new.target_folder.clone();
                    let id = with(|s| s.mailbox.add(new, false, SystemTime::now()));
                    bump_activity();
                    if !crate::agents::notify::app_in_front(cx) {
                        window.request_attention();
                    }
                    type DeliverFn = Box<
                        dyn for<'a> FnOnce(String, Option<(EntityId, &'a Workbench)>, &mut App),
                    >;
                    let deliver_cell: Rc<RefCell<Option<DeliverFn>>> =
                        Rc::new(RefCell::new(Some(Box::new(deliver))));
                    let cancel_reply = reply.clone();
                    let disconnect_id = id.clone();
                    let review_action: crate::agents::requests::RequestAction = {
                        let (id, sender, deliver_cell, reply) = (
                            id.clone(),
                            sender.clone(),
                            deliver_cell.clone(),
                            reply.clone(),
                        );
                        Box::new(move |workbench, window, cx| {
                            if let Some(deliver) = deliver_cell.borrow_mut().take() {
                                workbench.ask_about_message_dialog(
                                    id, sender, at_cap, false, json, deliver, reply, window, cx,
                                );
                            }
                        })
                    };
                    let sender_pane_key = sender_pane_id.clone();
                    let target_folder_key = target_folder.clone();
                    let approve_action: crate::agents::requests::RequestAction = {
                        let (id, deliver_cell, sender_pane_id, target_folder) = (
                            id.clone(),
                            deliver_cell.clone(),
                            sender_pane_id,
                            target_folder,
                        );
                        Box::new(move |workbench, _, cx| {
                            with(|s| {
                                s.mailbox.decide(&id, true);
                                if at_cap {
                                    s.allowances.reset(&sender_pane_id, &target_folder);
                                }
                            });
                            bump_activity();
                            if let Some(deliver) = deliver_cell.borrow_mut().take() {
                                deliver(id, Some((cx.entity_id(), workbench)), cx);
                            }
                        })
                    };
                    let decline_action: crate::agents::requests::RequestAction = {
                        let (id, reply) = (id.clone(), reply.clone());
                        Box::new(move |_, _, _| {
                            with(|s| s.mailbox.decide(&id, false));
                            bump_activity();
                            if let Some(message) = with(|s| s.mailbox.get(&id).cloned()) {
                                send(&reply, message_answer(&message, None, json));
                            }
                        })
                    };
                    let close_id = id.clone();
                    let close_reply = reply.clone();
                    let pending = crate::agents::requests::PendingRequest::new(
                        crate::agents::requests::RequestKind::SendMessage,
                        format!("Message · {} → {target_name}", sender.agent),
                        requester,
                        Some(resolved.main.clone()),
                        (!preview.is_empty()).then_some(preview),
                        "Review…",
                        Some("Send"),
                        "Decline",
                        move || cancel_reply.is_closed(),
                        review_action,
                        Some(approve_action),
                        decline_action,
                        move || {
                            with(|s| s.mailbox.decide(&close_id, false));
                            bump_activity();
                            failure(&close_reply, "The window closed.");
                        },
                    )
                    .with_message_key(sender_pane_key, target_folder_key)
                    .with_on_disconnect(move || {
                        with(|s| s.mailbox.decide(&disconnect_id, false));
                        bump_activity();
                    });
                    self.enqueue_agent_request(pending, window, cx);
                    return;
                }
                let me = cx.entity_id();
                if !with(|s| s.asking.insert(me)) {
                    // One question at a time: this one comes once the user
                    // has answered those before it, and its sender waits.
                    let (sender, resolved, body, pane, reply) = again;
                    let queued = Queued {
                        reply: reply.clone(),
                        decide: Box::new(move |workbench, window, cx| {
                            workbench.send_resolved(
                                sender, resolved, body, now, pane, wait, json, reply, window, cx,
                            )
                        }),
                    };
                    with(|s| s.queued.entry(me).or_default().push_back(queued));
                    return;
                }
                let id = with(|s| s.mailbox.add(new, false, SystemTime::now()));
                bump_activity();
                self.ask_about_message_dialog(
                    id, sender, at_cap, true, json, deliver, reply, window, cx,
                );
            }
        }
    }

    /// The question before a message goes: who sends it, to whom, the
    /// message, and whether to allow that pane's further messages there
    /// until Impulse quits. `from_modal_queue` is true in `"modal"` mode
    /// where `s.asking` serializes one alert at a time.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ask_about_message_dialog(
        &mut self,
        id: String,
        sender: Sender,
        at_cap: bool,
        from_modal_queue: bool,
        json: bool,
        deliver: impl for<'a> FnOnce(String, Option<(EntityId, &'a Workbench)>, &mut App) + 'static,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
            return;
        };
        let me = cx.entity_id();
        let workbench = cx.entity().downgrade();
        let target = if message.target_is_main {
            format!("{} (the main checkout)", message.target_name)
        } else {
            format!("the task {}", message.target_name)
        };
        let title = format!(
            "Send {}'s message to {} in {target}?",
            sender.agent, message.agent
        );
        let mut about = format!(
            "From {}. {} reads it as another agent's message, acts on it, and its reply goes back.",
            message.sender_label, message.agent
        );
        if at_cap {
            about += &format!(
                " It has sent {} messages there since its last turn you started.",
                task_messages::MESSAGES_PER_TURN
            );
        }
        let allow_label: gpui_kit::SharedString = format!(
            "Allow further messages from {} in {} to {} until Impulse quits",
            sender.agent,
            sender.workspace.clone().unwrap_or_default(),
            message.target_name
        )
        .into();
        let allow = Rc::new(Cell::new(false));
        let deliver = Rc::new(RefCell::new(Some(deliver)));
        let reply_for_no = reply.clone();
        let decided = Rc::new(Cell::new(false));
        let send_it: crate::tasks::Run = {
            let (id, allow, deliver, decided) =
                (id.clone(), allow.clone(), deliver.clone(), decided.clone());
            let (sender_pane, folder) = (message.sender.clone(), message.target_folder.clone());
            let workbench = workbench.clone();
            Rc::new(move |window, cx| {
                window.close_dialog(cx);
                if decided.replace(true) {
                    return;
                }
                if from_modal_queue {
                    ask_next(me, workbench.clone(), window, cx);
                }
                with(|s| {
                    if from_modal_queue {
                        s.asking.remove(&me);
                    }
                    s.mailbox.decide(&id, true);
                    if allow.get() {
                        s.allowances.allow(&sender_pane, &folder);
                    }
                    if at_cap {
                        s.allowances.reset(&sender_pane, &folder);
                    }
                });
                bump_activity();
                if let Some(deliver) = deliver.borrow_mut().take() {
                    deliver(id.clone(), None, cx);
                }
                if !from_modal_queue && allow.get() {
                    let sent_now = with(|s| s.allowances.sent(&sender_pane, &folder));
                    let remaining = task_messages::MESSAGES_PER_TURN.saturating_sub(sent_now);
                    if remaining > 0 {
                        let wb = workbench.clone();
                        let (sp, tf) = (sender_pane.clone(), folder.clone());
                        window.defer(cx, move |window, cx| {
                            let _ = wb.update(cx, |w, cx| {
                                w.approve_allowed_messages(&sp, &tf, remaining, window, cx);
                            });
                        });
                    }
                }
            })
        };
        let dont: crate::tasks::Run = {
            let (id, decided) = (id.clone(), decided.clone());
            Rc::new(move |window, cx| {
                window.close_dialog(cx);
                if decided.replace(true) {
                    return;
                }
                if from_modal_queue {
                    ask_next(me, workbench.clone(), window, cx);
                }
                with(|s| {
                    if from_modal_queue {
                        s.asking.remove(&me);
                    }
                    s.mailbox.decide(&id, false);
                });
                bump_activity();
                if let Some(message) = with(|s| s.mailbox.get(&id).cloned()) {
                    send(&reply_for_no, message_answer(&message, None, json));
                }
            })
        };
        // The window may close with the question up.
        {
            let (id, decided) = (id.clone(), decided.clone());
            let reply = reply.clone();
            cx.on_release(move |_, _| {
                if !decided.replace(true) {
                    let queued = with(|s| {
                        if from_modal_queue {
                            s.asking.remove(&me);
                        }
                        s.mailbox.decide(&id, false);
                        if from_modal_queue {
                            s.queued.remove(&me).unwrap_or_default()
                        } else {
                            VecDeque::new()
                        }
                    });
                    failure(&reply, "The window closed.");
                    for waiting in queued {
                        failure(&waiting.reply, "The window closed.");
                    }
                }
            })
            .detach();
        }
        sender.terminal.update(cx, |t, cx| t.request_attention(cx));
        if !crate::agents::notify::app_in_front(cx) {
            window.request_attention();
        }
        let body = message.body.clone();
        #[cfg(debug_assertions)]
        crate::debug_snapshot::note_sheet(
            vec![title.clone(), about.clone(), body.clone()],
            vec![("Send", send_it.clone()), ("Don't Send", dont.clone())],
        );
        let lines: usize = body
            .lines()
            .map(|l| l.chars().count().div_ceil(68).max(1))
            .sum();
        crate::ui::alert::Alert::new(title)
            .message(about)
            .accessory(Some(440.), move |_, cx| {
                let palette = crate::ui::alert::palette(cx);
                let checked = allow.clone();
                // As wide as the message: the checkbox's long title wraps
                // in it instead of widening the column past the alert.
                div()
                    .w(px(440.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(crate::ui::alert::command_list(
                        body.clone(),
                        lines,
                        &palette,
                    ))
                    .child(crate::ui::alert::checkbox(
                        "allow-messages",
                        allow_label.clone(),
                        checked.get(),
                        move |window, _| {
                            checked.set(!checked.get());
                            window.refresh();
                        },
                    ))
                    .into_any_element()
            })
            .button("Send", move |window, cx| send_it(window, cx))
            .button("Don't Send", move |window, cx| dont(window, cx))
            .escape(1)
            .show(window, cx);
    }

    /// `impulse tasks reply` (get_task_reply): the reply to the last message
    /// the caller sent that workspace.
    pub(crate) fn task_reply(
        &mut self,
        request: &ControlRequest,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        let Command::Tasks(Tasks::Reply { task, wait }) = request.parsed() else {
            return failure(&reply, "usage: impulse tasks reply <task>|--main");
        };
        let json = request.wants_json();
        let caller = terminal.read(cx).agent.id.clone();
        let caller_root = self
            .workspace_of_terminal(&terminal)
            .map(|w| task_registry::canonical(&w.root.to_string_lossy()));
        // The reply saved in the repository, for a message sent before
        // Impulse restarted.
        let work = cx.background_spawn(async move {
            let resolved = resolve_anywhere(&cwd, &task)?;
            let saved = caller_root.and_then(|root| {
                let common = impulse_git::branches::common_git_directory(&resolved.main)?;
                let replies = task_messages::saved_replies(&common);
                task_messages::saved_reply(&replies, &root, &resolved.folder).cloned()
            });
            Ok::<_, String>((resolved, saved))
        });
        cx.spawn_in(window, async move |_, cx| {
            let (resolved, saved) = match work.await {
                Ok(found) => found,
                Err(message) => return failure(&reply, message),
            };
            let Some(message) = with(|s| s.mailbox.last_sent(&caller, &resolved.folder).cloned())
            else {
                return match saved {
                    Some(saved) => send(
                        &reply,
                        message_answer(
                            &saved.message(),
                            Some("Saved in the repository: the last reply to a message from this workspace, sent from another terminal or before Impulse restarted."),
                            json,
                        ),
                    ),
                    None => failure(
                        &reply,
                        format!(
                            "You haven't sent {} a message since Impulse started, and it has no reply to you saved from before.",
                            resolved.name
                        ),
                    ),
                };
            };
            match wait {
                Some(timeout) if message.is_pending() => {
                    cx.update(|_, cx| {
                        answer_when_replied(
                            message.id,
                            Some(caller),
                            timeout,
                            json,
                            reply,
                            None,
                            cx,
                        )
                    })
                    .ok();
                }
                _ => {
                    let note = message.is_pending().then(|| {
                        format!("{} hasn't answered yet. {}", message.agent, later(&message))
                    });
                    send(&reply, message_answer(&message, note.as_deref(), json));
                }
            }
        })
        .detach();
    }

    // MARK: Task subscriptions and structured lifecycle event polling

    /// `impulse tasks subscribe` / `subscribe_task`: dynamically subscribe or
    /// unsubscribe the calling terminal's agent to a task's hook lifecycle notes
    /// (enforcing strict acyclic DAG directionality across `followers ∪ WaitGraph`).
    pub(crate) fn subscribe_task_control(
        &mut self,
        request: &ControlRequest,
        place: String,
        terminal: Option<Entity<TerminalView>>,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        let Command::Tasks(Tasks::Subscribe {
            task,
            events,
            unsubscribe,
        }) = request.parsed()
        else {
            return failure(
                &reply,
                "usage: impulse tasks subscribe (<task>|<path>|--main) [--events <list>] [--unsubscribe]",
            );
        };
        let json = request.wants_json();
        let mask = match FollowerEventMask::parse_list(&events) {
            Ok(mask) => mask,
            Err(err) => return failure(&reply, err),
        };
        let explicit_events = !events.is_empty();
        let caller_root = self
            .workspace_of_terminal(&terminal)
            .map(|w| w.root.to_string_lossy().into_owned());
        let work = cx.background_spawn(async move {
            let resolved = resolve_anywhere(&place, &task)?;
            let (caller_repo, _) = caller_root
                .as_deref()
                .map(sender_repository)
                .unwrap_or((None, false));
            Ok::<_, String>((resolved, caller_repo))
        });
        cx.spawn_in(window, async move |workbench, cx| {
            let (resolved, caller_repo) = match work.await {
                Ok(found) => found,
                Err(message) => return failure(&reply, message),
            };
            let _ = workbench.update(cx, |workbench, cx| {
                let (pane, has_agent) = {
                    let tracker = &terminal.read(cx).agent;
                    (tracker.id.clone(), tracker.agent.is_some())
                };
                if !has_agent && !unsubscribe {
                    return failure(
                        &reply,
                        "No coding agent is running in this terminal to receive lifecycle notes.",
                    );
                }
                let follower_folder =
                    terminal_workspace_folder(&terminal, Some((cx.entity_id(), workbench)), cx);
                if unsubscribe {
                    let remaining = with(|s| {
                        let mut kept_mask = FollowerEventMask::none();
                        if let Some(entries) = s.followers.get_mut(&resolved.folder) {
                            if explicit_events {
                                if let Some(entry) = entries.iter_mut().find(|e| e.pane == pane) {
                                    entry.mask = entry.mask.without(mask);
                                    kept_mask = entry.mask;
                                }
                                entries.retain(|e| !e.mask.is_empty());
                            } else {
                                entries.retain(|e| e.pane != pane);
                            }
                            if entries.is_empty() {
                                s.followers.remove(&resolved.folder);
                            }
                        }
                        if kept_mask.is_empty() {
                            s.unsubscribed
                                .insert((follower_folder, resolved.folder.clone()));
                            s.mailbox.withdraw_notes(&pane, &resolved.folder);
                        }
                        kept_mask
                    });
                    let answer = SubscribeTaskAnswer {
                        task: resolved.name,
                        path: resolved.folder,
                        subscribed: !remaining.is_empty(),
                        events: remaining.names().into_iter().map(String::from).collect(),
                        note: None,
                    };
                    return send(
                        &reply,
                        ControlResponse::answer(&answer, answer.text(), json),
                    );
                }

                let settings = SettingsStore::get(cx);
                let target_main = task_registry::canonical(&resolved.main);
                let from_other_repository = caller_repo.as_deref() != Some(target_main.as_str());
                let target_trusted = workbench.trust.is_trusted(&resolved.main);
                let caller_trusted = caller_repo
                    .as_deref()
                    .is_some_and(|r| workbench.trust.is_trusted(r));
                if let Err(why) = check_subscribe_policy(
                    settings.agent_task_notifications != "off",
                    MessageSetting::from_setting(&settings.agent_task_messages),
                    caller_trusted,
                    target_trusted,
                    from_other_repository,
                ) {
                    return failure(&reply, why);
                }

                match follow_task_with_mask(
                    &resolved.folder,
                    &terminal,
                    mask,
                    Some((cx.entity_id(), workbench)),
                    cx,
                ) {
                    Ok(effective) => {
                        let answer = SubscribeTaskAnswer {
                            task: resolved.name,
                            path: resolved.folder,
                            subscribed: true,
                            events: effective.names().into_iter().map(String::from).collect(),
                            note: None,
                        };
                        send(
                            &reply,
                            ControlResponse::answer(&answer, answer.text(), json),
                        );
                    }
                    Err(err) => failure(&reply, err),
                }
            });
        })
        .detach();
    }

    /// `impulse tasks events` / `poll_agent_events`: return structured lifecycle
    /// events since `cursor` from the 500-event ring buffer, optionally long-polling
    /// via channel wakeup when `wait` is true.
    pub(crate) fn poll_agent_events_control(
        &mut self,
        request: &ControlRequest,
        place: String,
        reply: ReplyTo,
        cx: &mut Context<Self>,
    ) {
        let Command::Tasks(Tasks::Events {
            cursor,
            tasks,
            kinds,
            wait,
            timeout,
        }) = request.parsed()
        else {
            return failure(&reply, "usage: impulse tasks events [--cursor <n>]");
        };
        let json = request.wants_json();
        let parsed_kinds = match AgentEventKind::parse_set(&kinds) {
            Ok(set) => set,
            Err(err) => return failure(&reply, err),
        };
        let explicit_repo = request.arguments.contains_key("repository");
        let work = cx.background_spawn(async move {
            build_events_filter(&place, explicit_repo, &tasks, parsed_kinds)
        });
        cx.spawn(async move |_, cx| {
            let filter = match work.await {
                Ok(filter) => filter,
                Err(message) => return failure(&reply, message),
            };
            let to_answer =
                |slice: impulse_kit::agents::event_log::EventPollSlice| AgentEventsAnswer {
                    cursor: slice.cursor,
                    dropped_older: slice.dropped_older,
                    events: slice
                        .events
                        .into_iter()
                        .map(|e| PolledAgentEvent {
                            cursor: e.cursor,
                            kind: e.kind.as_str().to_string(),
                            repository: e.repository,
                            task: e.task,
                            path: e.path,
                            pane: e.pane,
                            agent: e.agent,
                            detail: e.detail,
                            tool: e.tool,
                            files: e.files,
                            timestamp: e.timestamp,
                        })
                        .collect(),
                };

            let rx = subscribe_lifecycle();
            let initial = with(|s| s.event_log.poll(cursor, &filter));
            if !initial.events.is_empty() || initial.dropped_older || !wait {
                let ans = to_answer(initial);
                return send(&reply, ControlResponse::answer(&ans, ans.text(), json));
            }
            let limit = timeout.unwrap_or(50.0).clamp(0.1, 600.0);
            let started = Instant::now();
            loop {
                let elapsed = started.elapsed().as_secs_f64();
                if elapsed >= limit {
                    let slice = with(|s| s.event_log.poll(cursor, &filter));
                    let ans = to_answer(slice);
                    return send(&reply, ControlResponse::answer(&ans, ans.text(), json));
                }
                let wait_slice = Duration::from_secs_f64((limit - elapsed).max(0.01))
                    .min(Duration::from_millis(250));
                futures::select_biased! {
                    _ = rx.recv().fuse() => {}
                    _ = cx.background_executor().timer(wait_slice).fuse() => {}
                }
                if reply.is_closed() {
                    return;
                }
                let slice = with(|s| s.event_log.poll(cursor, &filter));
                if !slice.events.is_empty() || slice.dropped_older {
                    let ans = to_answer(slice);
                    return send(&reply, ControlResponse::answer(&ans, ans.text(), json));
                }
            }
        })
        .detach();
    }
}

/// Trust and policy gate for `subscribe_task`, aligned with `send_to_task` so
/// untrusted repositories cannot silently subscribe to another repository's
/// tasks and read their `last_turn_message` or permission details.
pub(super) fn check_subscribe_policy(
    notifications_enabled: bool,
    message_setting: MessageSetting,
    caller_trusted: bool,
    target_trusted: bool,
    from_other_repository: bool,
) -> Result<(), String> {
    if !notifications_enabled {
        return Err(
            "Task lifecycle notifications are turned off in Impulse's settings (agent_task_notifications)."
                .into(),
        );
    }
    if !target_trusted {
        return Err(
            "Subscribing to tasks in an untrusted repository isn't allowed; trust the repository first."
                .into(),
        );
    }
    if from_other_repository {
        if !caller_trusted {
            return Err(
                "An untrusted workspace can't subscribe to tasks in another repository.".into(),
            );
        }
        if message_setting == MessageSetting::Off {
            return Err(
                "Subscribing to tasks in another repository is turned off in Impulse's settings (agent_task_messages)."
                    .into(),
            );
        }
        if message_setting != MessageSetting::Always {
            return Err(
                "Subscribing to tasks in another repository requires both repositories to be trusted and agent_task_messages set to \"always\"."
                    .into(),
            );
        }
    }
    Ok(())
}

/// Resolve an `EventFilter` for `poll_agent_events` / `impulse tasks events`.
/// Never produces an unscoped `EventFilter { repository: None, tasks: empty }`
/// when `place` is outside a git repository (e.g. Scratch), and preserves
/// `repository: repo_root` whenever all requested tasks belong to `place`'s
/// repository.
pub(super) fn build_events_filter(
    place: &str,
    explicit_repo: bool,
    tasks: &[Target],
    kinds: std::collections::BTreeSet<AgentEventKind>,
) -> Result<EventFilter, String> {
    let repo_root = impulse_git::branches::repo_root(place).map(|r| {
        task_registry::canonical(&crate::tasks::main_checkout_root(r.trim_end_matches('/')))
    });
    if explicit_repo && repo_root.is_none() {
        return Err(format!("{place} isn't in a git repository."));
    }
    let mut task_set = std::collections::BTreeSet::new();
    let mut has_cross_repo_task = false;
    for target in tasks {
        match resolve_anywhere(place, target) {
            Ok(resolved) => {
                let resolved_main = task_registry::canonical(&resolved.main);
                if repo_root.as_deref() != Some(resolved_main.as_str()) {
                    has_cross_repo_task = true;
                }
                task_set.insert(resolved.folder);
            }
            Err(err) => {
                if let Target::Named(name) = target {
                    if let Some(ended) = crate::tasks::ended_task(place, name) {
                        task_set.insert(task_registry::canonical(&ended.path));
                        continue;
                    }
                }
                return Err(err);
            }
        }
    }
    if repo_root.is_none() && task_set.is_empty() {
        return Err(format!("{place} isn't in a git repository."));
    }
    Ok(EventFilter {
        repository: if explicit_repo || !has_cross_repo_task {
            repo_root
        } else {
            None
        },
        tasks: task_set,
        kinds,
    })
}

// MARK: Hook-driven parent-agent lifecycle notifications & event log helpers

pub(super) fn notifications_enabled(cx: &App) -> bool {
    cx.try_global::<SettingsStore>()
        .map(|s| s.settings.agent_task_notifications != "off")
        .unwrap_or(true)
}

/// Append a structured lifecycle event to `Store::event_log` and wake any
/// waiting `poll_agent_events` / `wait_for_task` callers and open
/// `AgentActivityView` tabs (without busting `Workbench::sync_chrome`).
pub(crate) fn record_lifecycle_event(event: NewLifecycleEvent) -> u64 {
    let cursor = with(|s| s.event_log.push(event));
    bump_subagent_activity();
    notify_lifecycle_watchers();
    cursor
}

/// Snapshot of recent structured lifecycle events (newest last) for UI consumers
/// such as `AgentActivityView`.
#[allow(dead_code)]
pub(crate) fn recent_lifecycle_events() -> Vec<impulse_kit::agents::event_log::AgentLifecycleEvent>
{
    with(|s| s.event_log.all().iter().cloned().collect())
}

/// Snapshot of active follower subscriptions `(child_folder, Vec<FollowerEntry>)`
/// for UI consumers such as `AgentActivityView`.
#[allow(dead_code)]
pub(crate) fn active_follower_subscriptions() -> Vec<(String, Vec<FollowerEntry>)> {
    with(|s| {
        s.followers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    })
}

/// Build and record a lifecycle event for `folder`, inferring canonical
/// workspace path and repository root without blocking on git subprocesses.
pub(crate) fn emit_folder_event(
    kind: AgentEventKind,
    folder: &str,
    pane: Option<&str>,
    agent: Option<&str>,
    tool: Option<&str>,
    detail: Option<String>,
    files: Vec<String>,
) {
    let canonical = normalize_workspace_folder(folder);
    let repository = impulse_git::branches::repo_root(&canonical).map(|r| {
        task_registry::canonical(&crate::tasks::main_checkout_root(r.trim_end_matches('/')))
    });
    let mut ev = NewLifecycleEvent::new(kind, repository, name_of(&canonical), canonical);
    ev.pane = pane.map(short);
    ev.agent = agent.map(String::from);
    ev.tool = tool.map(String::from);
    ev.detail = detail;
    ev.files = files;
    record_lifecycle_event(ev);
}

pub(super) static LAST_TURN_WRITER: OnceLock<std::sync::mpsc::Sender<(String, SavedLastTurn)>> =
    OnceLock::new();

pub(super) fn write_last_turn_for_folder_sync(folder: &str, saved: &SavedLastTurn) {
    let Some(root) = impulse_git::branches::repo_root(folder) else {
        return;
    };
    let root = task_registry::canonical(root.trim_end_matches('/'));
    let main = task_registry::canonical(&crate::tasks::main_checkout_root(&root));
    if root == main {
        return;
    }
    let Some(common) = impulse_git::branches::common_git_directory(&main) else {
        return;
    };
    let task_name = name_of(&root);
    if let Err(err) = write_last_turn(&common, &task_name, saved) {
        log::warn!("Couldn't save last-turn.json for {task_name}: {err}");
    }
}

/// Persist `.git/impulse/tasks/<task>/last-turn.json` via a single serialized
/// background worker so rapid transitions never overwrite newer state with
/// older state.
pub(crate) fn persist_last_turn_for_folder(folder: &str, saved: SavedLastTurn) {
    if std::env::var_os("IMPULSE_NO_PERSISTENCE").is_some() {
        return;
    }
    let folder = task_registry::canonical(folder);
    let tx = LAST_TURN_WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(String, SavedLastTurn)>();
        let _ = std::thread::Builder::new()
            .name("impulse-last-turn-writer".into())
            .spawn(move || {
                while let Ok((folder, saved)) = rx.recv() {
                    write_last_turn_for_folder_sync(&folder, &saved);
                }
            });
        tx
    });
    let _ = tx.send((folder, saved));
}

/// Pure loop-prevention predicate for silent turn-end notifications
/// (Invariants 2 & 3).
pub(crate) fn should_emit_turn_end_note(
    origin: &TurnOrigin,
    ended: &TurnEnd,
    called_finish_this_turn: bool,
    follower_mask: FollowerEventMask,
    follower_folder: &str,
    messaged_folders_this_turn: &HashSet<String>,
    follower_waiting_on_child: bool,
) -> bool {
    if !matches!(
        origin,
        TurnOrigin::InitialBrief | TurnOrigin::AgentMessage(_)
    ) {
        return false;
    }
    if !matches!(ended, TurnEnd::Finished) {
        return false;
    }
    if called_finish_this_turn || !follower_mask.turn_end || follower_waiting_on_child {
        return false;
    }
    if !follower_folder.is_empty() && messaged_folders_this_turn.contains(follower_folder) {
        return false;
    }
    true
}

/// Resolve live follower entries for `child_folder`, keeping `Store::followers`
/// alive and falling back across restarts to `TaskRecord::requested_from` when
/// exactly one live agent runs in that parent workspace.
pub(super) fn resolve_live_followers(child_folder: &str, cx: &App) -> Vec<(FollowerEntry, String)> {
    let child_folder = normalize_workspace_folder(child_folder);
    let stored = with(|s| s.followers.get(&child_folder).cloned().unwrap_or_default());
    let mut live: Vec<(FollowerEntry, String)> = stored
        .into_iter()
        .filter(|e| e.folder != child_folder)
        .filter_map(|e| running_agent(&e.pane, cx).map(|agent| (e, agent)))
        .collect();
    if !live.is_empty() {
        return live;
    }

    // Rehydrate across restarts from `.git/impulse/tasks.json`'s `requested_from`.
    let Some(root) = impulse_git::branches::repo_root(&child_folder) else {
        return live;
    };
    let main = crate::tasks::main_checkout_root(root.trim_end_matches('/'));
    let Some(record) =
        crate::tasks::registry(&main).and_then(|r| r.record_for_path(&child_folder).cloned())
    else {
        return live;
    };
    let Some(from) = record.requested_from else {
        return live;
    };
    let parent_folder = task_registry::canonical(&from);
    if parent_folder == child_folder
        || with(|s| {
            s.unsubscribed
                .contains(&(parent_folder.clone(), child_folder.clone()))
        })
    {
        return live;
    }
    let agents = agents_at(&parent_folder, None, cx);
    if let [only] = agents.as_slice() {
        if follow_task_with_mask(
            &child_folder,
            &only.terminal,
            FollowerEventMask::all(),
            None,
            cx,
        )
        .is_ok()
        {
            live.push((
                FollowerEntry {
                    pane: only.pane.clone(),
                    folder: parent_folder,
                    mask: FollowerEventMask::all(),
                },
                only.agent.clone(),
            ));
        }
    }
    live
}

pub(super) fn follower_is_waiting_on(
    follower_pane: &str,
    child_folder: &str,
    child_pane: Option<&str>,
    cx: &App,
) -> bool {
    let mut child_panes: Vec<String> = agents_at(child_folder, None, cx)
        .into_iter()
        .map(|a| a.pane)
        .collect();
    if let Some(cp) = child_pane {
        if !child_panes.iter().any(|p| p == cp) {
            child_panes.push(cp.to_string());
        }
    }
    with(|s| {
        let waited = s.graph.waits_on(follower_pane);
        child_panes.iter().any(|cp| waited.contains(&cp.as_str()))
    })
}

/// Withdraw any still-queued lifecycle notes for `child_folder` across all
/// followers (e.g. when a `NeedsInput` pause resolves before a busy parent's
/// turn ends).
pub(crate) fn withdraw_followers_queued_notes(child_folder: &str) {
    let canonical = normalize_workspace_folder(child_folder);
    let changed = with(|s| {
        let panes: Vec<String> = s
            .followers
            .get(&canonical)
            .map(|entries| entries.iter().map(|e| e.pane.clone()).collect())
            .unwrap_or_default();
        let mut any = false;
        for pane in panes {
            if s.mailbox.withdraw_notes(&pane, &canonical) {
                any = true;
            }
        }
        any
    });
    if changed {
        bump_activity();
    }
}

/// Coalesce any prior queued note for `(follower_pane, child_folder)` (Invariant 4)
/// before queueing the latest note.
pub(super) fn deliver_note_coalesced(
    follower_pane: &str,
    follower_agent: &str,
    child_folder: &str,
    text: &str,
    cx: &mut App,
) {
    with(|s| {
        s.mailbox.withdraw_notes(follower_pane, child_folder);
    });
    send_note(follower_pane, follower_agent, child_folder, text, cx);
}

/// Queue a concise 1-line mid-turn heads-up in `pending_hook_notes` if
/// `follower_pane` is currently `AgentState::Working`.
pub(super) fn queue_mid_turn_heads_up(
    follower_pane: &str,
    child_task: &str,
    line: String,
    cx: &mut App,
) {
    let Some(terminal) = with(|s| s.terminals.get(follower_pane).and_then(|w| w.upgrade())) else {
        return;
    };
    terminal.update(cx, |t, _| {
        if t.agent.state() != Some(AgentState::Working) {
            return;
        }
        let prefix = format!("Impulse [{child_task}]:");
        t.agent
            .pending_hook_notes
            .retain(|(conv, note)| conv.is_some() || !note.starts_with(&prefix));
        t.agent.pending_hook_notes.push((None, line));
    });
}

/// Build a concise git branch / commits-ahead / uncommitted summary for `folder`
/// (off the main thread).
pub(super) fn task_git_summary(folder: &str) -> (String, String) {
    let canonical = task_registry::canonical(folder);
    let task_name = name_of(&canonical);
    let snapshot = impulse_git::snapshot(&canonical, false);
    let uncommitted = snapshot.as_ref().map_or(0, |s| s.changed_file_count());
    let branch_from_snap = snapshot.as_ref().and_then(|s| s.branch.clone());
    let Some(root) = impulse_git::branches::repo_root(&canonical) else {
        return (
            task_name,
            format!(
                "{uncommitted} uncommitted file{}",
                if uncommitted == 1 { "" } else { "s" }
            ),
        );
    };
    let main = crate::tasks::main_checkout_root(root.trim_end_matches('/'));
    let record = crate::tasks::registry(&main).and_then(|r| r.record_for_path(&canonical).cloned());
    let branch = record
        .as_ref()
        .map(|r| r.branch.clone())
        .or(branch_from_snap)
        .unwrap_or_else(|| "detached".into());
    let commits_part = record.as_ref().and_then(|r| r.base_ref()).and_then(|base| {
        let full_branch = format!("refs/heads/{branch}");
        let (ahead, _) = impulse_git::operations::ahead_behind(&full_branch, &base, &main)?;
        let latest = (ahead > 0)
            .then(|| {
                impulse_git::operations::commits_ahead(&full_branch, &base, &main, 1)
                    .into_iter()
                    .next()
                    .map(|(_, subject)| subject)
            })
            .flatten();
        Some(match (ahead, latest) {
            (0, _) => format!("0 commits ahead of {base}"),
            (1, Some(subj)) => format!("1 commit ahead of {base} (\"{subj}\")"),
            (n, Some(subj)) => format!("{n} commits ahead of {base} (latest: \"{subj}\")"),
            (n, None) => format!("{n} commits ahead of {base}"),
        })
    });
    let dirty_part = if uncommitted == 0 {
        "working tree clean".to_string()
    } else {
        format!(
            "{uncommitted} uncommitted file{}",
            if uncommitted == 1 { "" } else { "s" }
        )
    };
    let summary = match commits_part {
        Some(commits) => format!("branch {branch} ({commits}; {dirty_part})"),
        None => format!("branch {branch} ({dirty_part})"),
    };
    (task_name, summary)
}

/// Trigger 6: Deliver one-way async reply wakeup notes for `send_to_task(wait: false)`.
pub(crate) fn deliver_async_reply_notices(notices: Vec<AsyncReplyNotice>, cx: &mut App) {
    if !notifications_enabled(cx) {
        return;
    }
    for notice in notices {
        let Some(sender_agent) = running_agent(&notice.sender_pane, cx) else {
            continue;
        };
        let raw_reply = notice.reply.describe(&notice.target_agent);
        let clipped = truncate_cleanly(&raw_reply, LIFECYCLE_NOTE_MESSAGE_LIMIT);
        let truncated_hint = if raw_reply.trim().chars().count() > LIFECYCLE_NOTE_MESSAGE_LIMIT {
            "\n\n(Truncated; call get_task_reply for the full reply.)"
        } else {
            ""
        };
        let body = format!(
            "Task {} ({}) replied to your earlier send_to_task message:\n\n{}{}\n\nNo reply to this note is needed.",
            notice.target_name, notice.target_agent, clipped, truncated_hint
        );
        deliver_note_coalesced(
            &notice.sender_pane,
            &sender_agent,
            &notice.target_folder,
            &body,
            cx,
        );
    }
}

/// Triggers 1 & 2: Silent Turn Completion (`TurnEnd::Finished`) and Turn Failure (`TurnEnd::Failed`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn on_turn_completed(
    pane: String,
    folder: String,
    agent_name: String,
    origin: TurnOrigin,
    ended: TurnEnd,
    last_message: Option<String>,
    last_tool: Option<String>,
    messaged_folders: HashSet<String>,
    called_finish: bool,
    answered_senders: HashSet<String>,
    cx: &mut App,
) {
    if !notifications_enabled(cx) {
        return;
    }
    // Invariant 3: A turn initiated solely by a system note never emits lifecycle notes.
    if origin == TurnOrigin::SystemNote {
        return;
    }
    let canonical = normalize_workspace_folder(&folder);
    let followers = resolve_live_followers(&canonical, cx);
    if followers.is_empty() {
        return;
    }
    match ended {
        TurnEnd::Interrupted => {}
        TurnEnd::Finished => {
            let recipients: Vec<(FollowerEntry, String)> = followers
                .into_iter()
                .filter(|(entry, _)| {
                    if answered_senders.contains(&entry.pane) {
                        return false;
                    }
                    let waiting = follower_is_waiting_on(&entry.pane, &canonical, Some(&pane), cx);
                    should_emit_turn_end_note(
                        &origin,
                        &TurnEnd::Finished,
                        called_finish,
                        entry.mask,
                        &entry.folder,
                        &messaged_folders,
                        waiting,
                    )
                })
                .collect();
            if recipients.is_empty() {
                return;
            }
            let folder_for_git = canonical.clone();
            let work = cx.background_spawn(async move { task_git_summary(&folder_for_git) });
            cx.spawn(async move |cx: &mut AsyncApp| {
                let (task_name, git_summary) = work.await;
                let msg_block = match last_message.as_deref().filter(|m| !m.trim().is_empty()) {
                    Some(msg) => {
                        let clipped = truncate_cleanly(msg, LIFECYCLE_NOTE_MESSAGE_LIMIT);
                        format!("\n\nLast message from {agent_name}:\n{clipped}")
                    }
                    None => String::new(),
                };
                let body = format!(
                    "Task {task_name} ({agent_name}) finished its turn on {git_summary} without calling finish_task or messaging you.{msg_block}\n\nInspect with get_task, send follow-up instructions with send_to_task, or call finish_task if ready. No reply to this note is needed."
                );
                cx.update(|cx| {
                    if !notifications_enabled(cx) {
                        return;
                    }
                    for (entry, _initial_agent) in recipients {
                        if let Some(live_agent) = running_agent(&entry.pane, cx) {
                            deliver_note_coalesced(&entry.pane, &live_agent, &canonical, &body, cx);
                        }
                    }
                });
            })
            .detach();
        }
        TurnEnd::Failed(error) => {
            let recipients: Vec<(FollowerEntry, String)> = followers
                .into_iter()
                .filter(|(entry, _)| {
                    entry.mask.failed
                        && !answered_senders.contains(&entry.pane)
                        && !follower_is_waiting_on(&entry.pane, &canonical, Some(&pane), cx)
                })
                .collect();
            if recipients.is_empty() {
                return;
            }
            let task_short = name_of(&canonical);
            let err_short = if error.trim().is_empty() {
                "an error".to_string()
            } else {
                truncate_cleanly(&error, 140)
            };
            for (entry, _) in &recipients {
                queue_mid_turn_heads_up(
                    &entry.pane,
                    &task_short,
                    format!(
                        "Impulse [{task_short}]: {agent_name}'s turn failed ({err_short}); full note queued for turn end."
                    ),
                    cx,
                );
            }
            let folder_for_git = canonical.clone();
            let work = cx.background_spawn(async move { task_git_summary(&folder_for_git) });
            cx.spawn(async move |cx: &mut AsyncApp| {
                let (task_name, git_summary) = work.await;
                let tool_part = last_tool
                    .as_deref()
                    .map(|t| format!(" (last tool: {t})"))
                    .unwrap_or_default();
                let err_detail = if error.trim().is_empty() {
                    "an unspecified error".to_string()
                } else {
                    truncate_cleanly(&error, 1_500)
                };
                let body = format!(
                    "Task {task_name} ({agent_name}) stopped on an error{tool_part}: {err_detail}\nState: {git_summary}.\n\nCheck on it with get_task or resume it with send_to_task. No reply to this note is needed."
                );
                cx.update(|cx| {
                    if !notifications_enabled(cx) {
                        return;
                    }
                    for (entry, _) in recipients {
                        if let Some(live_agent) = running_agent(&entry.pane, cx) {
                            deliver_note_coalesced(&entry.pane, &live_agent, &canonical, &body, cx);
                        }
                    }
                });
            })
            .detach();
        }
    }
}

/// Trigger 3: Blocked on Permission / Input (`NeedsInput`, fired after 6 s debounce).
pub(crate) fn notify_followers_needs_input(
    pane: String,
    folder: String,
    agent_name: String,
    requested_tool: Option<String>,
    detail: Option<String>,
    already_notified: HashSet<String>,
    cx: &mut App,
) {
    if !notifications_enabled(cx) {
        return;
    }
    let canonical = normalize_workspace_folder(&folder);
    let followers = resolve_live_followers(&canonical, cx);
    let recipients: Vec<(FollowerEntry, String)> = followers
        .into_iter()
        .filter(|(entry, _)| {
            entry.mask.needs_input
                && !already_notified.contains(&entry.pane)
                && !follower_is_waiting_on(&entry.pane, &canonical, Some(&pane), cx)
        })
        .collect();
    if recipients.is_empty() {
        return;
    }
    let task_name = name_of(&canonical);
    let what = match requested_tool.as_deref().filter(|t| !t.is_empty()) {
        Some(tool) => format!("permission to use {tool}"),
        None => "user input".to_string(),
    };
    let detail_line = detail
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .map(|d| format!("\nPrompt detail: {}", truncate_cleanly(d, 400)))
        .unwrap_or_default();
    let body = format!(
        "Task {task_name} ({agent_name}) is paused waiting for {what} in Impulse.{detail_line}\n\nProgress in {task_name} will resume once the user answers. No reply to this note is needed."
    );
    for (entry, follower_agent) in recipients {
        deliver_note_coalesced(&entry.pane, &follower_agent, &canonical, &body, cx);
    }
}

/// Trigger 4: Child Process Exited (`end_agent` / `SessionEnd`) while task is
/// active/unarchived and not already `"Ready to finish"`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn notify_followers_exited(
    pane: String,
    folder: String,
    agent_name: String,
    before: AgentState,
    exit_code: Option<i32>,
    last_message: Option<String>,
    last_tool: Option<String>,
    origin: TurnOrigin,
    cx: &mut App,
) {
    if !notifications_enabled(cx) || origin == TurnOrigin::SystemNote {
        return;
    }
    let canonical = normalize_workspace_folder(&folder);
    if !std::path::Path::new(&canonical).exists() {
        return;
    }
    if with(|s| {
        s.answering_archive.contains_key(&canonical) || s.told_archived.contains_key(&canonical)
    }) {
        return;
    }
    if crate::tasks::finish::is_task_finish_ready(&canonical, cx) {
        return;
    }
    // If another live agent is still running in that task folder, don't claim the task exited.
    if !agents_at(&canonical, None, cx).is_empty() {
        return;
    }
    // If the agent had already finished cleanly (`Done`/`Idle`) with exit code 0
    // after a `UserInteractive` session, stay quiet; notify when it exited
    // mid-turn (`Working`/`NeedsInput`), exited non-zero, or exited after an
    // agent/brief turn while the task is still open and not Ready to finish.
    let mid_turn = matches!(before, AgentState::Working | AgentState::NeedsInput);
    let non_zero = exit_code.is_some_and(|c| c != 0);
    if !mid_turn
        && !non_zero
        && !matches!(
            origin,
            TurnOrigin::InitialBrief | TurnOrigin::AgentMessage(_)
        )
    {
        return;
    }
    let followers = resolve_live_followers(&canonical, cx);
    let recipients: Vec<(FollowerEntry, String)> = followers
        .into_iter()
        .filter(|(entry, _)| {
            entry.mask.exited && !follower_is_waiting_on(&entry.pane, &canonical, Some(&pane), cx)
        })
        .collect();
    if recipients.is_empty() {
        return;
    }
    let task_short = name_of(&canonical);
    let status_text = match exit_code {
        Some(code) => format!("exit status {code}"),
        None => "session ended".to_string(),
    };
    for (entry, _) in &recipients {
        queue_mid_turn_heads_up(
            &entry.pane,
            &task_short,
            format!(
                "Impulse [{task_short}]: {agent_name} exited ({status_text}) while task is still open; full note queued for turn end."
            ),
            cx,
        );
    }
    let folder_for_git = canonical.clone();
    let work = cx.background_spawn(async move { task_git_summary(&folder_for_git) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (task_name, git_summary) = work.await;
        let tool_part = last_tool
            .as_deref()
            .map(|t| format!(", last tool: {t}"))
            .unwrap_or_default();
        let msg_part = last_message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .map(|m| {
                format!(
                    "\n\nLast message before exit:\n{}",
                    truncate_cleanly(m, 1_500)
                )
            })
            .unwrap_or_default();
        let body = format!(
            "Task {task_name}'s agent ({agent_name}) exited ({status_text}{tool_part}) while the task is still open on {git_summary}.{msg_part}\n\nInspect with get_task. No reply to this note is needed."
        );
        cx.update(|cx| {
            if !notifications_enabled(cx)
                || !std::path::Path::new(&canonical).exists()
                || crate::tasks::finish::is_task_finish_ready(&canonical, cx)
            {
                return;
            }
            for (entry, _) in recipients {
                if let Some(live_agent) = running_agent(&entry.pane, cx) {
                    deliver_note_coalesced(&entry.pane, &live_agent, &canonical, &body, cx);
                }
            }
        });
    })
    .detach();
}

/// Trigger 5: `TaskFinishView` reached `"Ready to finish"` (`Status::Waiting` /
/// landing choice) or paused on a failed Finish step—even when `finish_task`
/// was called from *inside* the child task!
pub(crate) fn notify_followers_finish_outcome(
    info: &crate::tasks::finish::FinishPendingInfo,
    requester_terminal: Option<EntityId>,
    cx: &mut App,
) {
    let canonical = task_registry::canonical(&info.root);
    if !info.failed {
        emit_folder_event(
            AgentEventKind::TaskFinishReady,
            &canonical,
            None,
            info.requester.as_deref(),
            None,
            Some(info.detail.clone()),
            Vec::new(),
        );
    }
    if !notifications_enabled(cx) {
        return;
    }
    // Identify if an external follower called `finish_task` directly and is
    // already receiving the synchronous RPC response for this Finish stop.
    let direct_caller_pane = requester_terminal.and_then(|entity_id| {
        for (workbench, _) in crate::workbench::session::workbenches(cx) {
            let workbench = workbench.read(cx);
            for ws in &workbench.workspaces {
                for term in ws.all_surfaces().filter_map(Surface::terminal) {
                    if term.entity_id() == entity_id {
                        return Some(term.read(cx).agent.id.clone());
                    }
                }
            }
        }
        None
    });
    let followers = resolve_live_followers(&canonical, cx);
    let recipients: Vec<(FollowerEntry, String)> = followers
        .into_iter()
        .filter(|(entry, _)| {
            if direct_caller_pane.as_deref() == Some(entry.pane.as_str()) {
                return false;
            }
            if info.failed {
                entry.mask.finish_ready || entry.mask.failed
            } else {
                entry.mask.finish_ready
            }
        })
        .collect();
    if recipients.is_empty() {
        return;
    }
    let body = if info.failed {
        format!(
            "Finish Task for {} paused on a failing check or step: {}\n\nYou can inspect the task with get_task or message its agent with send_to_task. No reply to this note is needed.",
            info.task_name, info.detail
        )
    } else {
        format!(
            "Task {} passed Finish checks and is ready to finish ({}). Impulse will send another note once the user lands and archives it. No reply to this note is needed.",
            info.task_name, info.detail
        )
    };
    for (entry, follower_agent) in recipients {
        deliver_note_coalesced(&entry.pane, &follower_agent, &canonical, &body, cx);
    }
}
