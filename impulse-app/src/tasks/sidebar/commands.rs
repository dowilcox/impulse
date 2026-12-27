use super::*;

impl Workbench {
    /// The task commands from the palette, menus and keys.
    pub(crate) fn run_task_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            "new_task" => self.present_new_task(None, false, window, cx),
            "finish_task" => self.open_finish_task(None, window, cx),
            "archive_task" => {
                let index = self.active;
                self.archive_task(index, window, cx)
            }
            "new_task_from_branch" => self.show_palette("task:", window, cx),
            _ => {}
        }
    }

    pub(super) fn workspace_group_items(&self) -> Vec<(String, bool)> {
        self.workspaces
            .iter()
            .map(|w| (tasks::group_key(w), w.task.is_task))
            .collect()
    }

    /// The sidebar's groups: workspaces in their order, those of one
    /// repository gathered at the first one's place with any non-task primary
    /// workspace first. Each group: its header's name (a repository with two
    /// or more workspaces), its rows.
    pub(crate) fn workspace_groups(&self) -> Vec<(Option<String>, Vec<usize>)> {
        let items = self.workspace_group_items();
        normalized_groups(&items)
            .into_iter()
            .map(|group| {
                let name = (group.len() > 1)
                    .then(|| self.workspaces[group[0]].task.repository_name())
                    .flatten();
                (name, group)
            })
            .collect()
    }

    /// Put the workspaces in the order of `order` (indexes into them),
    /// keeping the same one shown. The order is saved with the session.
    pub(super) fn reorder_workspaces(&mut self, order: Vec<usize>, cx: &mut Context<Self>) {
        if order.len() != self.workspaces.len() {
            return;
        }
        let active = self.workspaces[self.active].id;
        let mut old: Vec<Option<Workspace>> = std::mem::take(&mut self.workspaces)
            .into_iter()
            .map(Some)
            .collect();
        self.workspaces = order.into_iter().filter_map(|i| old[i].take()).collect();
        self.active = self
            .workspaces
            .iter()
            .position(|w| w.id == active)
            .unwrap_or(0);
        cx.notify();
    }

    /// Where workspace `index` lands one row up (-1) or down (+1) as the
    /// sidebar shows them (a repository's workspaces together).
    pub(super) fn moved_order(&self, index: usize, step: isize) -> Option<Vec<usize>> {
        let items = self.workspace_group_items();
        move_workspace_order(&items, index, step)
    }

    pub(crate) fn move_workspace(&mut self, index: usize, step: isize, cx: &mut Context<Self>) {
        if let Some(order) = self.moved_order(index, step) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// A workspace row dropped on another: among its repository's rows when
    /// they share one, else its whole group to the target's group.
    pub(crate) fn drop_workspace(&mut self, dragged: u64, target: u64, cx: &mut Context<Self>) {
        let find = |id: u64| self.workspaces.iter().position(|w| w.id == id);
        let (Some(from), Some(to)) = (find(dragged), find(target)) else {
            return;
        };
        let items = self.workspace_group_items();
        if let Some(order) = drop_workspace_order(&items, from, to) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// A workspace row dropped into empty space at the bottom of the list:
    /// move its whole group to the end.
    pub(crate) fn drop_workspace_at_end(&mut self, dragged: u64, cx: &mut Context<Self>) {
        let Some(from) = self.workspaces.iter().position(|w| w.id == dragged) else {
            return;
        };
        let items = self.workspace_group_items();
        if let Some(order) = drop_workspace_at_end_order(&items, from) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// Whether the sidebar shows the rows of the repository group whose
    /// key (`tasks::group_key`) is `key`.
    pub(crate) fn repository_collapsed(&self, key: &str) -> bool {
        self.collapsed_repositories.contains(key)
    }

    /// The sidebar shows the workspace you switched to, however you did (a
    /// click, the palette, a notification, `impulse open`): its
    /// repository's rows come out from under a collapsed header. Only when
    /// the active workspace changes, so collapsing the one you're in sticks.
    pub(crate) fn follow_active_repository(&mut self) {
        let Some(workspace) = self.workspaces.get(self.active) else {
            return;
        };
        if self.collapse_follows == Some(workspace.id) {
            return;
        }
        self.collapse_follows = Some(workspace.id);
        self.collapsed_repositories
            .remove(&tasks::group_key(workspace));
    }

    /// Collapse or expand a repository's group in the sidebar
    /// (`follow_active_repository` expands the one you switch into).
    pub(crate) fn toggle_repository(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed_repositories.remove(key) {
            self.collapsed_repositories.insert(key.to_string());
        }
        cx.notify();
    }

    /// The row's task chips: "Ready to finish", "merged", and the overlap count.
    pub(crate) fn task_chips(&self, index: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = &self.palette;
        let workspace = &self.workspaces[index];
        let task = &workspace.task;
        let mut chips = Vec::new();
        if let Some((view, info)) = workspace.all_surfaces().find_map(|s| match s {
            crate::workbench::workspace::Surface::TaskFinish(view) => view
                .read(cx)
                .pending_info()
                .map(|info| (view.clone(), info)),
            _ => None,
        }) {
            let label = if info.failed {
                "Finish paused"
            } else {
                "Ready to finish"
            };
            let color = if info.failed { p.warning } else { p.attention };
            let help = info.detail;
            chips.push(
                div()
                    .id(("finish-ready", workspace.id))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(color.opacity(0.14)))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hsla(color.opacity(0.24))))
                    .font_family(crate::workbench::UI_FONT)
                    .text_size(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(color))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |workbench, _, window, cx| {
                        cx.stop_propagation();
                        workbench.reveal_finish_tab(&view, window, cx);
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        if task.merged {
            chips.push(
                div()
                    .id(("merged", workspace.id))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .text_color(hsla(p.success))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Its branch is merged into its base: archive it when you're done",
                        )
                        .build(window, cx)
                    })
                    .child("merged")
                    .into_any_element(),
            );
        }
        if !task.overlaps.is_empty() {
            let path = task_registry::canonical(&workspace.root.to_string_lossy());
            let mut shared: Vec<&String> = task.overlaps.iter().flat_map(|p| &p.files).collect();
            shared.sort();
            shared.dedup();
            let help = task
                .overlaps
                .iter()
                .map(|pair| {
                    let count = pair.files.len();
                    format!(
                        "Shares {count} file{} with {}",
                        if count == 1 { "" } else { "s" },
                        pair.other(&path).name
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let id = workspace.id;
            chips.push(
                div()
                    .id(("overlaps", id))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |workbench, _, window, cx| {
                        cx.stop_propagation();
                        workbench.present_overlaps(id, window, cx)
                    }))
                    .child(icon("triangle-alert", 10., p.warning))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .text_color(hsla(p.warning))
                            .child(shared.len().to_string()),
                    )
                    .into_any_element(),
            );
        }
        chips
    }

    /// The row's tooltip: its folder, branch, task summary and state.
    pub(crate) fn workspace_help(&self, index: usize) -> String {
        let workspace = &self.workspaces[index];
        let mut lines = vec![match workspace.kind {
            Kind::Scratch => "Scratch: the file tree follows the active tab".to_string(),
            Kind::Folder => workspace.root.display().to_string(),
        }];
        if !workspace.branch.is_empty() {
            lines.push(format!("Branch: {}", workspace.branch));
        }
        if let Some(summary) = &workspace.task.summary {
            lines.push(summary.clone());
        }
        if workspace.subagent.is_some() {
            lines.push("A Claude Code subagent's worktree".into());
        }
        if workspace.task.merged {
            lines.push("Merged into its base".into());
        } else if workspace.task.upstream_gone {
            lines
                .push("Its branch was deleted on the remote; it may have been merged there".into());
        }
        let tabs = workspace.tabs.len();
        lines.push(format!("{tabs} tab{}", if tabs == 1 { "" } else { "s" }));
        lines.join("\n")
    }

    /// The row's context menu, built lazily when right-clicked (avoiding
    /// O(W^2) `moved_order` checks and menu allocations on every render).
    pub(crate) fn workspace_menu(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui_kit::App) -> MenuSpec + 'static {
        let id = self.workspaces[index].id;
        let workbench = cx.entity().downgrade();
        move |_, cx| {
            let Some(entity) = workbench.upgrade() else {
                return MenuSpec::new();
            };
            let root_for_summary = {
                let w = entity.read(cx);
                let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) else {
                    return MenuSpec::new();
                };
                w.workspaces[index].root.clone()
            };
            let changed =
                crate::git::repository_state::RepositoryStore::summary(&root_for_summary, cx)
                    .is_some_and(|r| r.changed > 0);
            let items: Vec<(String, bool, Option<MenuAction>)> = {
                let w = entity.read(cx);
                let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) else {
                    return MenuSpec::new();
                };
                let workspace = &w.workspaces[index];
                let task = &workspace.task;
                let in_repository = task.common_dir.is_some();
                let mut items: Vec<(String, bool, Option<MenuAction>)> = Vec::new();
                let mut push = |title: &str, enabled: bool, run: Option<MenuAction>| {
                    items.push((title.to_string(), enabled, run));
                };
                if task.merged {
                    push(
                        "Archive Task…",
                        true,
                        action(|w, i, window, cx| w.archive_task(i, window, cx)),
                    );
                    push("", false, None);
                } else if task.is_task {
                    push(
                        "Finish Task…",
                        true,
                        action(|w, i, window, cx| w.open_finish_task(Some(i), window, cx)),
                    );
                    push("", false, None);
                }
                if in_repository {
                    push(
                        "New Task…",
                        true,
                        action(|w, i, window, cx| w.present_new_task(Some(i), false, window, cx)),
                    );
                    if !task.is_task && changed {
                        push(
                            "Move Changes to New Task…",
                            true,
                            action(|w, i, window, cx| {
                                w.present_new_task(Some(i), true, window, cx)
                            }),
                        );
                    }
                    push(
                        "Project Setup…",
                        true,
                        action(|w, i, window, cx| w.open_project_setup(Some(i), None, window, cx)),
                    );
                }
                push(
                    "Open Folder as Workspace…",
                    true,
                    action(|w, _, window, cx| w.run_command("open_workspace", window, cx)),
                );
                push("", false, None);
                push(
                    "Rename…",
                    true,
                    action(|w, i, window, cx| w.rename_workspace(i, window, cx)),
                );
                if workspace.kind == Kind::Folder {
                    push(
                        crate::workbench::file_tree_actions::REVEAL,
                        true,
                        action(|w, i, _, cx| {
                            crate::workbench::file_tree_actions::reveal(
                                &w.workspaces[i].root.clone(),
                                cx,
                            )
                        }),
                    );
                    push(
                        "Copy Path",
                        true,
                        action(|w, i, _, cx| {
                            let path = w.workspaces[i].root.to_string_lossy().into_owned();
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path));
                        }),
                    );
                }
                push("", false, None);
                if !(w.tabs_in_sidebar(cx) && index == w.active) {
                    let group_key = tasks::group_key(workspace);
                    let collapsed = w.repository_collapsed(&group_key);
                    push(
                        if collapsed { "Expand" } else { "Collapse" },
                        true,
                        action(move |w, _, _, cx| {
                            w.toggle_repository(&group_key, cx);
                        }),
                    );
                }
                push(
                    "Move Up",
                    w.moved_order(index, -1).is_some(),
                    action(|w, i, _, cx| w.move_workspace(i, -1, cx)),
                );
                push(
                    "Move Down",
                    w.moved_order(index, 1).is_some(),
                    action(|w, i, _, cx| w.move_workspace(i, 1, cx)),
                );
                push("", false, None);
                if task.is_task && !task.merged {
                    push(
                        "Archive Task…",
                        true,
                        action(|w, i, window, cx| w.archive_task(i, window, cx)),
                    );
                }
                if task.repository_has_merged_tasks {
                    push(
                        "Archive Merged Tasks…",
                        true,
                        action(|w, i, window, cx| w.present_archive_merged_tasks(i, window, cx)),
                    );
                }
                if w.can_close_workspace(index) {
                    push(
                        "Close Workspace",
                        true,
                        action(|w, i, window, cx| w.close_workspace(i, window, cx)),
                    );
                }
                items
            };
            let mut menu = MenuSpec::new();
            for (title, enabled, run) in items {
                let Some(run) = run else {
                    menu = menu.separator();
                    continue;
                };
                let workbench = workbench.clone();
                menu = menu.item_enabled(title, enabled, move |window, cx| {
                    let _ = workbench.update(cx, |w, cx| {
                        if let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) {
                            run(w, index, window, cx)
                        }
                    });
                });
            }
            menu
        }
    }

    /// The overlap chip's list: each workspace this one shares files with,
    /// the files (opened in this workspace on click), and a conflict check.
    pub(super) fn present_overlaps(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspaces.iter().find(|w| w.id == id) else {
            return;
        };
        let path = task_registry::canonical(&workspace.root.to_string_lossy());
        let main = tasks::main_checkout_root(&path);
        let workbench = cx.entity().downgrade();
        let view = cx.new(|_| OverlapList {
            palette: self.palette.clone(),
            workbench,
            workspace_id: id,
            path,
            main: task_registry::canonical(&main),
            pairs: workspace.task.overlaps.clone(),
            conflicts: HashMap::new(),
            scroll: gpui_kit::ScrollHandle::new(),
        });
        crate::ui::overlays::open_dialog(window, cx, move |dialog, _, _| {
            dialog
                .w(px(420.))
                .title("Changed in more than one workspace")
                .child(view.clone())
        });
    }
}

/// What the overlap chip opens.
pub(super) struct OverlapList {
    pub(super) palette: ChromePalette,
    pub(super) workbench: gpui_kit::WeakEntity<Workbench>,
    pub(super) workspace_id: u64,
    pub(super) path: String,
    /// The repository's main checkout, whose changes can move into a task.
    pub(super) main: String,
    pub(super) pairs: Vec<Pair>,
    /// Conflict checks by pair: `None` while running, the files once done.
    pub(super) conflicts: HashMap<String, Option<Vec<String>>>,
    /// The list's scroll, for its scrollbar.
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl OverlapList {
    pub(super) fn check(&mut self, pair: Pair, window: &mut Window, cx: &mut Context<Self>) {
        let key = pair.key();
        self.conflicts.insert(key.clone(), None);
        let work = cx
            .background_executor()
            .spawn(async move { tasks::conflicts(&pair).unwrap_or_default() });
        cx.spawn_in(window, async move |list, cx| {
            let found = work.await;
            let _ = list.update(cx, |list, cx| {
                list.conflicts.insert(key, Some(found));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for OverlapList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let mut column = div()
            .id("overlaps")
            .flex()
            .flex_col()
            .gap(px(14.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        for (n, pair) in self.pairs.clone().into_iter().enumerate() {
            let other = pair.other(&self.path).clone();
            let found = self.conflicts.get(&pair.key()).cloned();
            let mut files = div().flex().flex_col().gap(px(2.));
            for (f, file) in pair.files.iter().take(20).enumerate() {
                let conflicting = found
                    .as_ref()
                    .and_then(|f| f.as_ref())
                    .is_some_and(|c| c.contains(file));
                let target = Path::new(&self.path).join(file);
                let (workbench, id) = (self.workbench.clone(), self.workspace_id);
                files = files.child(
                    div()
                        .id(("overlap-file", n * 100 + f))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let target = target.clone();
                            let _ = workbench.update(cx, |w, cx| {
                                if let Some(index) = w.workspaces.iter().position(|ws| ws.id == id)
                                {
                                    w.activate_workspace(index, window, cx);
                                }
                                w.open_file(&target, window, cx)
                            });
                        })
                        .when(conflicting, |d| {
                            d.child(icon("triangle-alert", 10., p.danger))
                        })
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(hsla(if conflicting {
                                    p.danger
                                } else {
                                    p.text_secondary
                                }))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(file.clone()),
                        ),
                );
            }
            if pair.files.len() > 20 {
                files = files.child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(format!("…and {} more", pair.files.len() - 20)),
                );
            }
            let status: AnyElement = match found {
                None => chrome_button(
                    ("overlap-check", n),
                    "Check for Conflicts",
                    None,
                    ButtonKind::Secondary,
                    false,
                    &p,
                )
                .on_click(
                    cx.listener(move |list, _, window, cx| list.check(pair.clone(), window, cx)),
                )
                .into_any_element(),
                Some(None) => div()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
                    .child("Checking…")
                    .into_any_element(),
                Some(Some(files)) => div()
                    .text_size(px(11.))
                    .text_color(hsla(if files.is_empty() {
                        p.success
                    } else {
                        p.danger
                    }))
                    .child(if files.is_empty() {
                        "These would merge without conflicts.".to_string()
                    } else {
                        format!("{} would conflict.", files.len())
                    })
                    .into_any_element(),
            };
            let offers_move = other.path == self.main || self.path == self.main;
            let (workbench, id) = (self.workbench.clone(), self.workspace_id);
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Also changed in {}", other.name)),
                    )
                    .child(files)
                    .child(div().flex().items_center().gap(px(8.)).child(status).when(
                        offers_move,
                        |d| {
                            d.child(
                                chrome_button(
                                    ("overlap-move", n),
                                    "Move to New Task…",
                                    None,
                                    ButtonKind::Ghost,
                                    false,
                                    &p,
                                )
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = workbench.update(cx, |w, cx| {
                                        let index = w.workspaces.iter().position(|ws| ws.id == id);
                                        w.present_new_task(index, true, window, cx)
                                    });
                                }),
                            )
                        },
                    )),
            );
        }
        div()
            .relative()
            .text_color(hsla(p.text))
            .rounded(px(metrics::RADIUS))
            .child(column)
            .vertical_scrollbar(&self.scroll)
    }
}

thread_local! {
    static DRAGGING_WORKSPACE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn dragging_workspace_id(cx: &gpui_kit::App) -> Option<u64> {
    if cx.has_active_drag() {
        DRAGGING_WORKSPACE.with(std::cell::Cell::get)
    } else {
        DRAGGING_WORKSPACE.with(|c| c.set(None));
        None
    }
}

/// A sidebar workspace row being dragged to a new place.
#[derive(Clone)]
pub(crate) struct DraggedWorkspace {
    pub id: u64,
    pub group_index: usize,
    pub in_group_index: usize,
}

#[derive(Clone, Copy)]
pub(super) enum DragPreviewKind {
    WorkspaceCard { collapsed: bool },
    SwitcherRow,
    ChildTask,
    ActivityCard,
}

#[derive(Clone)]
pub(super) struct DragPreviewItem {
    pub(super) icon_name: &'static str,
    pub(super) icon_color: impulse_kit::chrome::Rgba,
    pub(super) label: String,
    pub(super) highlighted: bool,
}

/// Visual snapshot of the workspace card or task row being dragged so the
/// floating drag preview matches the actual sidebar item.
pub(super) struct WorkspaceDragPreview {
    pub(super) palette: Option<ChromePalette>,
    pub(super) width: f32,
    pub(super) active: bool,
    pub(super) collapsed: bool,
    pub(super) is_switcher: bool,
    pub(super) is_child: bool,
    pub(super) is_activity: bool,
    pub(super) icon_name: &'static str,
    pub(super) name: String,
    pub(super) inline_subtitle: Option<String>,
    pub(super) second_line: Option<String>,
    pub(super) port_label: Option<String>,
    pub(super) diff: Option<(usize, usize)>,
    pub(super) nested: Vec<DragPreviewItem>,
    pub(super) extra_nested: usize,
}

pub(super) fn spawn_workspace_drag_preview(
    workbench: &gpui_kit::WeakEntity<Workbench>,
    id: u64,
    kind: DragPreviewKind,
    cx: &mut gpui_kit::App,
) -> Entity<WorkspaceDragPreview> {
    DRAGGING_WORKSPACE.with(|c| c.set(Some(id)));
    let preview = workbench
        .update(cx, |w, cx| w.build_workspace_drag_preview(id, kind, cx))
        .unwrap_or_else(|_| WorkspaceDragPreview::empty());
    cx.new(|_| preview)
}

impl WorkspaceDragPreview {
    pub(super) fn empty() -> Self {
        Self {
            palette: None,
            width: 240.,
            active: false,
            collapsed: true,
            is_switcher: false,
            is_child: false,
            is_activity: false,
            icon_name: "folder",
            name: String::new(),
            inline_subtitle: None,
            second_line: None,
            port_label: None,
            diff: None,
            nested: Vec::new(),
            extra_nested: 0,
        }
    }
}

impl Workbench {
    pub(super) fn build_workspace_drag_preview(
        &self,
        id: u64,
        kind: DragPreviewKind,
        cx: &mut Context<Self>,
    ) -> WorkspaceDragPreview {
        const MAX_NESTED_PREVIEW: usize = 4;
        let p = self.palette.clone();
        let card_width = (self.sidebar_width(cx) - metrics::ACTIVITY_RAIL_WIDTH - 17.).max(180.);
        let Some(index) = self.workspaces.iter().position(|w| w.id == id) else {
            return WorkspaceDragPreview::empty();
        };
        let ws = &self.workspaces[index];
        let repo = crate::git::repository_state::RepositoryStore::summary(&ws.root, cx);
        let port_label = ws.ports.first().map(|first| {
            let extra = ws.ports.len().saturating_sub(1);
            if extra > 0 {
                format!(":{} +{extra}", first.port)
            } else {
                format!(":{}", first.port)
            }
        });
        let diff = repo
            .as_ref()
            .filter(|r| r.changed > 0)
            .map(|r| (r.added, r.removed));
        let icon_name = match (kind, ws.kind, repo.is_some()) {
            (DragPreviewKind::ChildTask, _, _) => "check",
            (_, Kind::Scratch, _) => "square-terminal",
            (_, Kind::Folder, true) => "folder-git-2",
            (_, Kind::Folder, false) => "folder",
        };

        match kind {
            DragPreviewKind::SwitcherRow => {
                let trailing = if !ws.branch.is_empty() {
                    Some(ws.branch.clone())
                } else {
                    Some(ws.tabs.len().to_string())
                };
                WorkspaceDragPreview {
                    palette: Some(p),
                    width: card_width,
                    active: false,
                    collapsed: false,
                    is_switcher: true,
                    is_child: false,
                    is_activity: false,
                    icon_name,
                    name: ws.name(),
                    inline_subtitle: trailing,
                    second_line: None,
                    port_label: None,
                    diff: None,
                    nested: Vec::new(),
                    extra_nested: 0,
                }
            }
            DragPreviewKind::ChildTask => WorkspaceDragPreview {
                palette: Some(p),
                width: (card_width - 14.).max(166.),
                active: index == self.active,
                collapsed: false,
                is_switcher: false,
                is_child: true,
                is_activity: false,
                icon_name,
                name: ws.name(),
                inline_subtitle: None,
                second_line: (!ws.branch.is_empty()).then(|| ws.branch.clone()),
                port_label,
                diff,
                nested: Vec::new(),
                extra_nested: 0,
            },
            DragPreviewKind::ActivityCard => {
                let all_roots: Vec<String> = self
                    .workspaces
                    .iter()
                    .map(|w| task_registry::canonical(&w.root.to_string_lossy()))
                    .collect();
                let requests = self.agent_requests.summaries();
                let is_group_primary = self
                    .workspace_groups()
                    .into_iter()
                    .any(|(_, g)| g.first().copied() == Some(index));
                let summary = self.workspace_activity_summary(
                    index,
                    is_group_primary,
                    &all_roots,
                    &requests,
                    cx,
                );
                let status = if let Some(sub) = summary.waiting_subtitle {
                    sub
                } else {
                    let mut status_parts = Vec::new();
                    if summary.working > 0 {
                        status_parts.push(format!("{} working", summary.working));
                    }
                    if summary.finished > 0 {
                        status_parts.push(format!("{} finished", summary.finished));
                    }
                    if status_parts.is_empty() && summary.ports > 0 {
                        status_parts.push(apps_running_label(summary.ports));
                    }
                    if status_parts.is_empty() {
                        "Idle".to_string()
                    } else {
                        status_parts.join(" · ")
                    }
                };
                WorkspaceDragPreview {
                    palette: Some(p),
                    width: card_width,
                    active: index == self.active,
                    collapsed: false,
                    is_switcher: false,
                    is_child: false,
                    is_activity: true,
                    icon_name,
                    name: ws.name(),
                    inline_subtitle: None,
                    second_line: Some(status),
                    port_label,
                    diff,
                    nested: Vec::new(),
                    extra_nested: 0,
                }
            }
            DragPreviewKind::WorkspaceCard { collapsed } => {
                let group = self
                    .workspace_groups()
                    .into_iter()
                    .find(|(_, g)| g.contains(&index))
                    .map(|(_, g)| g)
                    .unwrap_or_else(|| vec![index]);
                let group_active = group.contains(&self.active);
                let mut all_nested = Vec::new();
                if !collapsed {
                    let agents = self.drawer_agents_in(index, cx);
                    let mut shown_terminals = std::collections::HashSet::new();
                    for agent in &agents {
                        shown_terminals.insert(agent.terminal.entity_id());
                        let (a_icon, a_color) = if agent.needs_you {
                            ("bot", p.attention)
                        } else if agent.state == AgentState::Working {
                            ("bot", p.working)
                        } else if agent.state == AgentState::Done {
                            ("check", p.success)
                        } else {
                            ("bot", p.text_tertiary)
                        };
                        all_nested.push(DragPreviewItem {
                            icon_name: a_icon,
                            icon_color: a_color,
                            label: if agent.state == AgentState::Idle {
                                agent.agent_name.clone()
                            } else {
                                agent.summary.clone()
                            },
                            highlighted: false,
                        });
                    }
                    for &ci in group.iter().skip(1) {
                        let cws = &self.workspaces[ci];
                        all_nested.push(DragPreviewItem {
                            icon_name: "check",
                            icon_color: if cws.task.merged {
                                p.success
                            } else {
                                p.text_tertiary
                            },
                            label: cws.name(),
                            highlighted: ci == self.active,
                        });
                    }
                    for (t, tab) in ws.tabs.iter().enumerate() {
                        let surface = tab.focused_surface();
                        if let Some(term) = surface.terminal() {
                            if shown_terminals.contains(&term.entity_id()) {
                                continue;
                            }
                        }
                        let active_tab = index == self.active && t == ws.active;
                        all_nested.push(DragPreviewItem {
                            icon_name: surface.icon(),
                            icon_color: if active_tab {
                                p.accent
                            } else {
                                p.text_tertiary
                            },
                            label: crate::workbench::chrome::surface_tab_title(surface, cx),
                            highlighted: active_tab,
                        });
                    }
                }
                let extra_nested = all_nested.len().saturating_sub(MAX_NESTED_PREVIEW);
                all_nested.truncate(MAX_NESTED_PREVIEW);
                let inline_subtitle = if ws.kind == Kind::Scratch {
                    Some("follows tab".into())
                } else if !ws.branch.is_empty() {
                    Some(ws.branch.clone())
                } else {
                    None
                };
                WorkspaceDragPreview {
                    palette: Some(p),
                    width: card_width,
                    active: group_active,
                    collapsed,
                    is_switcher: false,
                    is_child: false,
                    is_activity: false,
                    icon_name,
                    name: ws.name(),
                    inline_subtitle,
                    second_line: None,
                    port_label,
                    diff,
                    nested: all_nested,
                    extra_nested,
                }
            }
        }
    }
}

impl Render for WorkspaceDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Some(p) = self.palette.as_ref() else {
            return div().into_any_element();
        };
        let port_pill = self.port_label.as_ref().map(|label| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .h(px(18.))
                .rounded_full()
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .child(div().size(px(6.)).rounded_full().bg(hsla(p.success)))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .text_color(hsla(p.text_secondary))
                        .child(label.clone()),
                )
        });

        if self.is_switcher {
            return div()
                .w(px(self.width))
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .bg(hsla(p.overlay))
                .border_1()
                .border_color(hsla(p.accent.opacity(0.65)))
                .shadow_lg()
                .opacity(0.94)
                .font_family(crate::workbench::UI_FONT)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_size(px(12.5))
                        .text_color(hsla(p.text))
                        .child(self.name.clone()),
                )
                .when_some(self.inline_subtitle.clone(), |d, sub| {
                    d.child(
                        div()
                            .flex_none()
                            .max_w(px(118.))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .font_family(MONO)
                            .font_features(tabular_figures())
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(sub),
                    )
                })
                .into_any_element();
        }

        if self.collapsed {
            return div()
                .relative()
                .w(px(self.width))
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .bg(hsla(p.overlay))
                .border_1()
                .border_color(hsla(p.accent.opacity(0.65)))
                .shadow_lg()
                .opacity(0.94)
                .font_family(crate::workbench::UI_FONT)
                .when(self.active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(hsla(p.accent)),
                    )
                })
                .child(icon("chevron-right", 12., p.text_tertiary))
                .child(icon(
                    self.icon_name,
                    13.,
                    if self.active {
                        p.accent
                    } else {
                        p.text_tertiary
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.text))
                        .child(self.name.clone()),
                )
                .when_some(self.inline_subtitle.clone(), |d, sub| {
                    d.child(
                        div()
                            .flex_shrink(1.)
                            .max_w(px(96.))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(sub),
                    )
                })
                .into_any_element();
        }

        if self.is_child || self.is_activity {
            return div()
                .relative()
                .w(px(self.width))
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(8.))
                .py(px(7.))
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .bg(hsla(p.overlay))
                .border_1()
                .border_color(hsla(p.accent.opacity(0.65)))
                .shadow_lg()
                .opacity(0.94)
                .font_family(crate::workbench::UI_FONT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(icon(
                            self.icon_name,
                            if self.is_child { 12. } else { 13. },
                            if self.active {
                                p.accent
                            } else {
                                p.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(self.name.clone()),
                        )
                        .children(port_pill),
                )
                .when(self.second_line.is_some() || self.diff.is_some(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .pl(px(19.))
                            .min_w_0()
                            .when_some(self.second_line.clone(), |d, line| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .when(self.is_child, |d| d.font_family("JetBrains Mono"))
                                        .text_size(px(11.))
                                        .text_color(hsla(p.text_tertiary))
                                        .child(line),
                                )
                            })
                            .when_some(self.diff, |d, (added, removed)| {
                                d.child(diff_stat(added, removed, p))
                            }),
                    )
                })
                .into_any_element();
        }

        // Expanded Active Workspace Hero Card preview
        let header = div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .px(px(8.))
            .py(px(7.))
            .when(self.active, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(hsla(p.accent)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .flex_1()
                    .child(icon(
                        self.icon_name,
                        14.,
                        if self.active {
                            p.accent
                        } else {
                            p.text_secondary
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text))
                            .child(self.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .children(port_pill)
                    .when_some(self.diff, |d, (added, removed)| {
                        d.child(diff_stat(added, removed, p))
                    })
                    .when_some(self.inline_subtitle.clone(), |d, sub| {
                        d.child(
                            div()
                                .max_w(px(110.))
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .font_family(MONO)
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_secondary))
                                .child(sub),
                        )
                    }),
            );

        div()
            .relative()
            .w(px(self.width))
            .flex()
            .flex_col()
            .rounded(px(metrics::RADIUS))
            .overflow_hidden()
            .bg(hsla(p.overlay))
            .border_1()
            .border_color(hsla(p.accent.opacity(0.65)))
            .shadow_lg()
            .opacity(0.94)
            .font_family(crate::workbench::UI_FONT)
            .child(header)
            .when(!self.nested.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p(px(4.))
                        .border_t_1()
                        .border_color(hsla(p.hairline))
                        .bg(hsla(p.chrome.opacity(0.65)))
                        .children(self.nested.iter().map(|item| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .h(px(metrics::ROW_HEIGHT))
                                .px(px(6.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .when(item.highlighted, |d| d.bg(hsla(p.raised)))
                                .child(icon(item.icon_name, 12., item.icon_color))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .text_size(px(11.5))
                                        .text_color(hsla(if item.highlighted {
                                            p.text
                                        } else {
                                            p.text_secondary
                                        }))
                                        .child(item.label.clone()),
                                )
                        }))
                        .when(self.extra_nested > 0, |d| {
                            d.child(
                                div()
                                    .px(px(6.))
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(format!("+{} more", self.extra_nested)),
                            )
                        }),
                )
            })
            .into_any_element()
    }
}
