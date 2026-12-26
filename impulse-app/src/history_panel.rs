//! Dedicated Git History sidebar drawer (`SidebarPanel::History`):
//! compact commit log with live `HistoryQuery` filtering, current-branch vs
//! all-branches scope toggle, infinite paging, full keyboard navigation,
//! right-click context menu, and one-click opening of commit diffs in Review
//! or the full Git History graph.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    actions, div, prelude::*, px, uniform_list, AnyElement, App, ClipboardItem, Context, Entity,
    EntityId, EventEmitter, FocusHandle, Focusable as _, FontWeight, KeyBinding, Role,
    ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window,
};
use impulse_git::history_query::HistoryQuery;
use impulse_git::log::{self, LogEntry, LogScope};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::dates::{abbreviated_relative, local_medium_date_time, seconds_ago};
use impulse_kit::trust::WorkspaceTrust;

use crate::context_menu::{MenuSpec, RightClickMenu as _};
use crate::repository_state::{RepositoryEvent, RepositoryState};
use crate::workbench_chrome::{drawer_filter_input, hsla, icon, icon_button, tooltip, tracked};

actions!(
    history_panel,
    [MoveDown, MoveUp, Confirm, OpenInGraph, Escape]
);

/// Key bindings for moving between the History drawer's filter field and
/// commit list.
pub fn bind_keys(cx: &mut App) {
    let filter_ctx = Some("HistoryPanelFilter > Input");
    cx.bind_keys([
        KeyBinding::new("down", MoveDown, filter_ctx),
        KeyBinding::new("escape", Escape, filter_ctx),
    ]);
    let list_ctx = Some("HistoryPanelList");
    cx.bind_keys([
        KeyBinding::new("down", MoveDown, list_ctx),
        KeyBinding::new("up", MoveUp, list_ctx),
        KeyBinding::new("j", MoveDown, list_ctx),
        KeyBinding::new("k", MoveUp, list_ctx),
        KeyBinding::new("enter", Confirm, list_ctx),
        KeyBinding::new("secondary-enter", OpenInGraph, list_ctx),
        KeyBinding::new("escape", Escape, list_ctx),
    ]);
}

/// First page size (fast initial paint).
const FIRST_PAGE: usize = 80;
/// Larger subsequent pages to amortize `git log --skip` walks.
const LATER_PAGE: usize = 200;
/// Start fetching the next page when within this many rows of the end.
const PREFETCH_ROWS: usize = 16;
/// Maximum commits auto-prefetched while a client-side free-text filter is active,
/// preventing an O(N^2) paging storm when few commits match.
const FILTER_PREFETCH_CAP: usize = 400;
/// Height of one compact two-line commit row in `uniform_list`.
const ROW_HEIGHT: f32 = 46.;
/// Refresh relative timestamps (`"2m ago"`) while drawn.
const AGES_STEP: Duration = Duration::from_secs(30);

/// Events `HistoryPanel` emits to `Workbench`.
#[derive(Clone, Debug)]
pub(crate) enum HistoryPanelEvent {
    /// Open a commit's diff in the Review tab (`DiffScope::Commit`).
    OpenCommitReview { root: String, sha: String },
    /// Open the full Git History graph tab, optionally scrolled to a commit.
    OpenFullGraph {
        root: String,
        sha: Option<String>,
        scope: LogScope,
    },
    /// Return keyboard focus to the active main tab.
    ReturnFocus,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RefKind {
    Head,
    Branch,
    Tag,
    Remote,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct PrimaryRef {
    label: String,
    kind: RefKind,
}

/// Precomputed lowercased fields for zero-allocation free-text filtering.
struct SearchKey {
    subject: String,
    author: String,
    refs: Vec<String>,
}

impl SearchKey {
    fn new(entry: &LogEntry) -> Self {
        Self {
            subject: entry.subject.to_lowercase(),
            author: entry.author.to_lowercase(),
            refs: entry.refs.iter().map(|r| r.to_lowercase()).collect(),
        }
    }

    fn matches(&self, sha: &str, needle_lower: &str) -> bool {
        if needle_lower.is_empty() {
            return true;
        }
        self.subject.contains(needle_lower)
            || self.author.contains(needle_lower)
            || sha.starts_with(needle_lower)
            || self.refs.iter().any(|r| r.contains(needle_lower))
    }
}

/// Pick the most informative compact ref decoration for a sidebar commit row.
fn primary_ref(refs: &[String]) -> Option<PrimaryRef> {
    for r in refs {
        if let Some(branch) = r.strip_prefix("HEAD -> ") {
            return Some(PrimaryRef {
                label: branch.to_string(),
                kind: RefKind::Head,
            });
        }
        if r == "HEAD" {
            return Some(PrimaryRef {
                label: "HEAD".into(),
                kind: RefKind::Head,
            });
        }
    }
    for r in refs {
        if let Some(tag) = r.strip_prefix("tag: ") {
            return Some(PrimaryRef {
                label: tag.to_string(),
                kind: RefKind::Tag,
            });
        }
    }
    for r in refs {
        if !r.contains('/') {
            return Some(PrimaryRef {
                label: r.clone(),
                kind: RefKind::Branch,
            });
        }
    }
    refs.first().map(|r| PrimaryRef {
        label: r.clone(),
        kind: RefKind::Remote,
    })
}

fn commit_row_tooltip(entry: &LogEntry) -> String {
    let subject = if entry.subject.is_empty() {
        "(no commit message)"
    } else {
        entry.subject.as_str()
    };
    let date = local_medium_date_time(entry.date);
    let mut lines = vec![
        subject.to_string(),
        entry.sha.clone(),
        format!("{} · {date}", entry.author),
    ];
    if !entry.refs.is_empty() {
        lines.push(format!("Refs: {}", entry.refs.join(", ")));
    }
    lines.join("\n")
}

fn is_trusted(trust: &WorkspaceTrust, root: &str, cx: &App) -> bool {
    !crate::settings_store::SettingsStore::get(cx).ask_to_trust_folders || trust.is_trusted(root)
}

fn tabular_figures() -> gpui_kit::FontFeatures {
    static FEATURES: OnceLock<gpui_kit::FontFeatures> = OnceLock::new();
    FEATURES
        .get_or_init(|| gpui_kit::FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

pub(crate) struct HistoryPanel {
    palette: ChromePalette,
    trust: Arc<WorkspaceTrust>,
    repo_id: Option<EntityId>,
    root: Option<String>,
    branch: Option<String>,
    scope: LogScope,
    filter: Entity<InputState>,
    query: HistoryQuery,
    query_lower: String,
    applied_server_query: HistoryQuery,
    entries: Vec<LogEntry>,
    keys: Vec<SearchKey>,
    visible: Vec<usize>,
    selected: Option<usize>,
    loading: bool,
    paging: bool,
    exhausted: bool,
    error: Option<String>,
    load_gen: u64,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    ages_drawn: Instant,
    _ages_timer: Option<Task<()>>,
    _repo_sub: Option<Subscription>,
    _repo_obs: Option<Subscription>,
    _repo_refresh: Option<Task<()>>,
    _filter_sub: Subscription,
    _focus_subs: [Subscription; 2],
    _query_debounce: Option<Task<()>>,
    _load_task: Option<Task<()>>,
}

impl EventEmitter<HistoryPanelEvent> for HistoryPanel {}

impl HistoryPanel {
    pub(crate) fn new(
        palette: ChromePalette,
        trust: Arc<WorkspaceTrust>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx
            .new(|cx| InputState::new(window, cx).placeholder("Filter commits, author:, path:..."));
        let _filter_sub = cx.subscribe_in(&filter, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.on_filter_change(cx),
            InputEvent::PressEnter { .. } => {
                if this.query.server() != this.applied_server_query {
                    this._query_debounce = None;
                    this.reload(true, cx);
                }
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        });
        let list_focus = cx.focus_handle();
        let _focus_subs = [
            cx.on_focus(&list_focus, window, |_, _, cx| cx.notify()),
            cx.on_blur(&list_focus, window, |_, _, cx| cx.notify()),
        ];
        Self {
            palette,
            trust,
            repo_id: None,
            root: None,
            branch: None,
            scope: LogScope::Head,
            filter,
            query: HistoryQuery::default(),
            query_lower: String::new(),
            applied_server_query: HistoryQuery::default(),
            entries: Vec::new(),
            keys: Vec::new(),
            visible: Vec::new(),
            selected: None,
            loading: false,
            paging: false,
            exhausted: false,
            error: None,
            load_gen: 0,
            list_focus,
            scroll: UniformListScrollHandle::new(),
            ages_drawn: Instant::now(),
            _ages_timer: None,
            _repo_sub: None,
            _repo_obs: None,
            _repo_refresh: None,
            _filter_sub,
            _focus_subs,
            _query_debounce: None,
            _load_task: None,
        }
    }

    pub(crate) fn set_palette(&mut self, palette: ChromePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub(crate) fn repo_id(&self) -> Option<EntityId> {
        self.repo_id
    }

    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            let focus = self.filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            if self.selected.is_none() {
                self.selected = Some(0);
            }
            window.focus(&self.list_focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.list_focus.contains_focused(window, cx)
            || self.filter.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Follow `repo`'s ref changes via `RepositoryEvent::moves_refs()` instead
    /// of reloading on working-tree file edits.
    pub(crate) fn sync_repo(
        &mut self,
        repo: Option<Entity<RepositoryState>>,
        cx: &mut Context<Self>,
    ) {
        let next_id = repo.as_ref().map(Entity::entity_id);
        let next_branch = repo.as_ref().and_then(|r| r.read(cx).branch_label());
        if self.repo_id == next_id {
            if self.branch != next_branch {
                self.branch = next_branch;
                cx.notify();
            }
            return;
        }
        self.repo_id = next_id;
        self.root = repo.as_ref().map(|r| r.read(cx).root.clone());
        self.branch = next_branch;
        self._repo_refresh = None;
        self._repo_sub = repo.as_ref().map(|r| {
            cx.subscribe(r, |panel, _, event: &RepositoryEvent, cx| {
                if event.moves_refs() {
                    panel.schedule_repo_reload(cx);
                }
            })
        });
        self._repo_obs = repo.as_ref().map(|r| {
            cx.observe(r, |panel, repo, cx| {
                let branch = repo.read(cx).branch_label();
                if panel.branch != branch {
                    panel.branch = branch;
                    cx.notify();
                }
            })
        });
        self.selected = None;
        self.entries.clear();
        self.keys.clear();
        self.visible.clear();
        self.error = None;
        self.exhausted = false;
        self.reload(true, cx);
    }

    fn schedule_repo_reload(&mut self, cx: &mut Context<Self>) {
        self._repo_refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = this.update(cx, |panel, cx| panel.reload(false, cx));
        }));
    }

    /// Keep relative ages (`"2m ago"`) fresh while the drawer is actually being
    /// drawn; stops ticking automatically once hidden.
    fn tick_ages(&mut self, cx: &mut Context<Self>) {
        self.ages_drawn = Instant::now();
        if self._ages_timer.is_some() || self.visible.is_empty() {
            return;
        }
        self._ages_timer = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(AGES_STEP).await;
            let keep = this
                .update(cx, |panel, cx| {
                    let recent = panel.ages_drawn.elapsed() <= AGES_STEP + Duration::from_secs(5);
                    if !recent || panel.visible.is_empty() {
                        panel._ages_timer = None;
                        return false;
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }));
    }

    fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        self.scope = match self.scope {
            LogScope::Head => LogScope::All,
            _ => LogScope::Head,
        };
        self.reload(true, cx);
    }

    fn on_filter_change(&mut self, cx: &mut Context<Self>) {
        self.query = HistoryQuery::parse(&self.filter.read(cx).value());
        self.query_lower = self.query.text.trim().to_lowercase();
        self.rebuild_visible();
        cx.notify();
        if self.query.server() == self.applied_server_query {
            self._query_debounce = None;
            return;
        }
        self._query_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.query.server() != panel.applied_server_query {
                    panel.reload(true, cx);
                }
            });
        }));
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.query = HistoryQuery::default();
        self.query_lower.clear();
        if self.applied_server_query != HistoryQuery::default() {
            self.reload(true, cx);
        } else {
            self.rebuild_visible();
            cx.notify();
        }
    }

    fn reload(&mut self, reset_scroll: bool, cx: &mut Context<Self>) {
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self._load_task = None;
        self.applied_server_query = self.query.server();
        let Some(root) = self.root.clone() else {
            self.entries.clear();
            self.keys.clear();
            self.visible.clear();
            self.selected = None;
            self.loading = false;
            self.paging = false;
            self.exhausted = true;
            self.error = None;
            cx.notify();
            return;
        };
        if reset_scroll {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.loading = true;
        self.paging = false;
        self.exhausted = false;
        self.error = None;
        let limit = if reset_scroll {
            FIRST_PAGE
        } else {
            self.entries.len().max(FIRST_PAGE)
        };
        let scope = self.scope.clone();
        let query = self.applied_server_query.clone();
        let trusted = is_trusted(&self.trust, &root, cx);
        cx.notify();
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let entries = log::entries(&root, &scope, None, &query, 0, limit, trusted)?;
                    let keys: Vec<SearchKey> = entries.iter().map(SearchKey::new).collect();
                    Ok::<_, impulse_git::operations::OperationError>((entries, keys))
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.load_gen != gen {
                    return;
                }
                panel.loading = false;
                match result {
                    Ok((entries, keys)) => {
                        panel.exhausted = entries.len() < limit;
                        let selected_sha = panel.selected_entry().map(|e| e.sha.clone());
                        panel.entries = entries;
                        panel.keys = keys;
                        panel.rebuild_visible();
                        if let Some(sha) = selected_sha {
                            panel.selected = panel
                                .visible
                                .iter()
                                .position(|&i| panel.entries[i].sha == sha)
                                .or_else(|| (!panel.visible.is_empty()).then_some(0));
                        }
                    }
                    Err(err) => {
                        panel.entries.clear();
                        panel.keys.clear();
                        panel.visible.clear();
                        panel.selected = None;
                        panel.exhausted = true;
                        panel.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.paging || self.exhausted {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let gen = self.load_gen;
        let skip = self.entries.len();
        let scope = self.scope.clone();
        let query = self.applied_server_query.clone();
        let trusted = is_trusted(&self.trust, &root, cx);
        self.paging = true;
        cx.notify();
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let more =
                        log::entries(&root, &scope, None, &query, skip, LATER_PAGE, trusted)?;
                    let keys: Vec<SearchKey> = more.iter().map(SearchKey::new).collect();
                    Ok::<_, impulse_git::operations::OperationError>((more, keys))
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.load_gen != gen {
                    return;
                }
                panel.paging = false;
                match result {
                    Ok((more, keys)) => {
                        if more.len() < LATER_PAGE {
                            panel.exhausted = true;
                        }
                        let start = panel.entries.len();
                        panel.entries.extend(more);
                        panel.keys.extend(keys);
                        let needle = &panel.query_lower;
                        for idx in start..panel.entries.len() {
                            if panel.keys[idx].matches(&panel.entries[idx].sha, needle) {
                                panel.visible.push(idx);
                            }
                        }
                    }
                    Err(_) => {
                        panel.exhausted = true;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn rebuild_visible(&mut self) {
        let needle = &self.query_lower;
        self.visible = if needle.is_empty() {
            (0..self.entries.len()).collect()
        } else {
            self.entries
                .iter()
                .enumerate()
                .filter(|(idx, entry)| self.keys[*idx].matches(&entry.sha, needle))
                .map(|(idx, _)| idx)
                .collect()
        };
        if let Some(sel) = self.selected {
            if self.visible.is_empty() {
                self.selected = None;
            } else if sel >= self.visible.len() {
                self.selected = Some(self.visible.len() - 1);
            }
        }
    }

    fn selected_entry(&self) -> Option<&LogEntry> {
        let row = self.selected?;
        let &entry_idx = self.visible.get(row)?;
        self.entries.get(entry_idx)
    }

    fn move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let next = if self.filter.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.list_focus, cx);
            self.selected.unwrap_or(0).min(self.visible.len() - 1)
        } else {
            match self.selected {
                Some(i) => (i + 1).min(self.visible.len() - 1),
                None => 0,
            }
        };
        self.selected = Some(next);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected {
            Some(0) | None => {
                let focus = self.filter.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Some(i) => {
                let prev = i - 1;
                self.selected = Some(prev);
                self.scroll.scroll_to_item(prev, ScrollStrategy::Nearest);
            }
        }
        cx.notify();
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(root), Some(entry)) = (self.root.clone(), self.selected_entry()) {
            cx.emit(HistoryPanelEvent::OpenCommitReview {
                root,
                sha: entry.sha.clone(),
            });
        }
    }

    fn open_in_graph(&mut self, _: &OpenInGraph, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            let sha = self.selected_entry().map(|e| e.sha.clone());
            cx.emit(HistoryPanelEvent::OpenFullGraph {
                root,
                sha,
                scope: self.scope.clone(),
            });
        }
    }

    fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        let in_filter = self.filter.read(cx).focus_handle(cx).is_focused(window);
        if in_filter && !self.filter.read(cx).value().is_empty() {
            self.clear_filter(window, cx);
            return;
        }
        cx.emit(HistoryPanelEvent::ReturnFocus);
    }

    fn render_row(
        &self,
        row_index: usize,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let Some(&entry_idx) = self.visible.get(row_index) else {
            return div()
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Spinner::new()
                        .with_size(px(12.))
                        .color(hsla(p.text_tertiary)),
                )
                .into_any_element();
        };
        let entry = &self.entries[entry_idx];
        let is_selected = self.selected == Some(row_index);
        let root = self.root.clone().unwrap_or_default();
        let sha_review = entry.sha.clone();
        let sha_graph = entry.sha.clone();
        let root_graph = root.clone();
        let scope_click = self.scope.clone();
        let short_sha = entry.short_sha().to_string();
        let subject = if entry.subject.is_empty() {
            "(no commit message)".to_string()
        } else {
            entry.subject.clone()
        };
        let author = entry.author.clone();
        let age = abbreviated_relative(seconds_ago(entry.date));
        let badge = primary_ref(&entry.refs);
        let extra_refs = entry
            .refs
            .len()
            .saturating_sub(usize::from(badge.is_some()));

        let menu_panel = cx.entity().downgrade();
        let menu_root = root.clone();
        let menu_sha = entry.sha.clone();
        let menu_short = short_sha.clone();
        let menu_subject = entry.subject.clone();
        let menu_scope = self.scope.clone();

        let row_bg = if is_selected {
            Some(if list_focused { p.selection } else { p.raised })
        } else {
            None
        };
        let row_tip = commit_row_tooltip(entry);

        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(6.))
            .py(px(2.))
            .child(
                div()
                    .id(("history-drawer-row", row_index))
                    .role(Role::ListItem)
                    .aria_label(format!("{short_sha} {subject}"))
                    .aria_selected(is_selected)
                    .group("history-row")
                    .w_full()
                    .h_full()
                    .px(px(8.))
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .tooltip(tooltip(row_tip))
                    .when_some(row_bg, |d, bg| d.bg(hsla(bg)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(
                        move |panel, event: &gpui_kit::ClickEvent, window, cx| {
                            panel.selected = Some(row_index);
                            window.focus(&panel.list_focus, cx);
                            if event.modifiers().secondary() {
                                cx.emit(HistoryPanelEvent::OpenFullGraph {
                                    root: root_graph.clone(),
                                    sha: Some(sha_graph.clone()),
                                    scope: scope_click.clone(),
                                });
                            } else {
                                cx.emit(HistoryPanelEvent::OpenCommitReview {
                                    root: root.clone(),
                                    sha: sha_review.clone(),
                                });
                            }
                            cx.notify();
                        },
                    ))
                    .right_click_menu(move |_, _| {
                        let p1 = menu_panel.clone();
                        let r1 = menu_root.clone();
                        let s1 = menu_sha.clone();
                        let p2 = menu_panel.clone();
                        let r2 = menu_root.clone();
                        let s2 = menu_sha.clone();
                        let sc2 = menu_scope.clone();
                        let full_sha = menu_sha.clone();
                        let short = menu_short.clone();
                        let msg = menu_subject.clone();
                        MenuSpec::new()
                            .item("Open Commit Diff", move |_, cx| {
                                let _ = p1.update(cx, |_, cx| {
                                    cx.emit(HistoryPanelEvent::OpenCommitReview {
                                        root: r1.clone(),
                                        sha: s1.clone(),
                                    });
                                });
                            })
                            .item("Open in Full History Graph", move |_, cx| {
                                let _ = p2.update(cx, |_, cx| {
                                    cx.emit(HistoryPanelEvent::OpenFullGraph {
                                        root: r2.clone(),
                                        sha: Some(s2.clone()),
                                        scope: sc2.clone(),
                                    });
                                });
                            })
                            .separator()
                            .item("Copy Commit SHA", move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(full_sha.clone()));
                            })
                            .item("Copy Short SHA", move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(short.clone()));
                            })
                            .item("Copy Commit Message", move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(msg.clone()));
                            })
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .font_weight(if is_selected {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(hsla(p.text))
                                    .child(subject),
                            )
                            .when_some(badge, |d, badge| {
                                let (bg, fg) = match badge.kind {
                                    RefKind::Head => (p.accent.opacity(0.18), p.accent),
                                    RefKind::Tag => (p.warning.opacity(0.16), p.warning),
                                    RefKind::Branch => (p.raised, p.text_secondary),
                                    RefKind::Remote => (p.raised, p.text_tertiary),
                                };
                                d.child(
                                    div()
                                        .flex_none()
                                        .max_w(px(76.))
                                        .px(px(4.))
                                        .py(px(0.5))
                                        .rounded(px(3.))
                                        .bg(hsla(bg))
                                        .border_1()
                                        .border_color(hsla(p.hairline))
                                        .font_family("JetBrains Mono")
                                        .text_size(px(9.5))
                                        .text_color(hsla(fg))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(if extra_refs > 0 {
                                            format!("{} +{extra_refs}", badge.label)
                                        } else {
                                            badge.label
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(hsla(if is_selected {
                                        p.accent
                                    } else {
                                        p.text_tertiary
                                    }))
                                    .child(short_sha),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_secondary))
                                    .child(author),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family("JetBrains Mono")
                                    .font_features(tabular_figures())
                                    .text_size(px(10.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(age),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick_ages(cx);
        let p = self.palette.clone();
        let has_repo = self.root.is_some();
        let all_branches = self.scope == LogScope::All;
        let scope_label = if all_branches {
            "All branches".to_string()
        } else {
            self.branch
                .clone()
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "HEAD".into())
        };
        let scope_help = if all_branches {
            "Showing all branches — click for current branch"
        } else {
            "Showing current branch — click for all branches"
        };

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(metrics::DRAWER_HEADER_HEIGHT))
            .px(px(10.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                tracked("HISTORY")
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text_tertiary)),
            )
            .when(has_repo, |d| {
                d.child(
                    div()
                        .id("history-drawer-scope")
                        .role(Role::Button)
                        .aria_label(scope_help)
                        .max_w(px(104.))
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .bg(hsla(if all_branches {
                            p.accent.opacity(0.16)
                        } else {
                            p.raised
                        }))
                        .border_1()
                        .border_color(hsla(if all_branches {
                            p.accent.opacity(0.35)
                        } else {
                            p.hairline
                        }))
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .text_color(hsla(if all_branches {
                            p.accent
                        } else {
                            p.text_secondary
                        }))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(p.hover)))
                        .tooltip(tooltip(scope_help))
                        .on_click(cx.listener(|panel, _, _, cx| panel.toggle_scope(cx)))
                        .child(scope_label),
                )
            })
            .child(div().flex_1().min_w(px(4.)))
            .when(has_repo && self.loading && !self.visible.is_empty(), |d| {
                d.child(
                    Spinner::new()
                        .with_size(px(11.))
                        .color(hsla(p.text_tertiary)),
                )
            })
            .when(has_repo, |d| {
                d.child(
                    icon_button(
                        "history-drawer-refresh",
                        "refresh-cw",
                        "Refresh Git History",
                        22.,
                        13.,
                        false,
                        &p,
                    )
                    .on_click(cx.listener(|panel, _, _, cx| panel.reload(false, cx))),
                )
                .child(
                    icon_button(
                        "history-drawer-full-graph",
                        "external-link",
                        "Open Full Git History Graph",
                        22.,
                        13.,
                        false,
                        &p,
                    )
                    .on_click(cx.listener(|panel, _, _, cx| {
                        if let Some(root) = panel.root.clone() {
                            let sha = panel.selected_entry().map(|e| e.sha.clone());
                            cx.emit(HistoryPanelEvent::OpenFullGraph {
                                root,
                                sha,
                                scope: panel.scope.clone(),
                            });
                        }
                    })),
                )
            });

        let filter_bar = div()
            .key_context("HistoryPanelFilter")
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::escape))
            .flex_none()
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(drawer_filter_input(
                "history-drawer-filter-clear",
                &self.filter,
                &p,
                window,
                cx,
            ));

        let body: AnyElement = if !has_repo {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .px(px(16.))
                .child(icon("history", 20., p.text_tertiary))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.text_secondary))
                        .child("Not a git repository"),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child("Open a repository to browse commits"),
                )
                .into_any_element()
        } else if let Some(error) = &self.error {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(16.))
                .child(icon("triangle-alert", 20., p.danger))
                .child(
                    div()
                        .max_w(px(220.))
                        .text_center()
                        .text_size(px(11.5))
                        .text_color(hsla(p.danger))
                        .child(error.clone()),
                )
                .child(
                    div()
                        .id("history-drawer-retry")
                        .role(Role::Button)
                        .aria_label("Retry")
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .bg(hsla(p.raised))
                        .border_1()
                        .border_color(hsla(p.hairline))
                        .text_size(px(11.))
                        .text_color(hsla(p.text))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(p.hover)))
                        .on_click(cx.listener(|panel, _, _, cx| {
                            panel.reload(true, cx);
                        }))
                        .child("Retry"),
                )
                .into_any_element()
        } else if self.loading && self.visible.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Spinner::new()
                        .with_size(px(16.))
                        .color(hsla(p.text_tertiary)),
                )
                .into_any_element()
        } else if self.visible.is_empty() {
            let has_filter = !self.filter.read(cx).value().trim().is_empty();
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(16.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(p.text_secondary))
                        .child(if has_filter {
                            "No commits match filter"
                        } else {
                            "No commits yet"
                        }),
                )
                .when(has_filter, |d| {
                    d.child(
                        div()
                            .id("history-drawer-clear-empty")
                            .role(Role::Button)
                            .aria_label("Clear Filter")
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(metrics::RADIUS_SMALL))
                            .bg(hsla(p.raised))
                            .border_1()
                            .border_color(hsla(p.hairline))
                            .text_size(px(11.))
                            .text_color(hsla(p.text))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(cx.listener(|panel, _, window, cx| {
                                panel.clear_filter(window, cx);
                            }))
                            .child("Clear Filter"),
                    )
                })
                .into_any_element()
        } else {
            let list_focused = self.list_focus.is_focused(window);
            let count = self.visible.len() + usize::from(self.paging);
            let view = cx.entity();
            div()
                .id("history-drawer-list")
                .key_context("HistoryPanelList")
                .track_focus(&self.list_focus)
                .on_action(cx.listener(Self::move_down))
                .on_action(cx.listener(Self::move_up))
                .on_action(cx.listener(Self::confirm))
                .on_action(cx.listener(Self::open_in_graph))
                .on_action(cx.listener(Self::escape))
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list("history-drawer-commits", count, move |range, _, cx| {
                        view.update(cx, |panel, cx| {
                            let allow_prefetch = panel.query_lower.is_empty()
                                || panel.entries.len() < FILTER_PREFETCH_CAP;
                            if allow_prefetch
                                && range.end + PREFETCH_ROWS >= panel.visible.len()
                                && !panel.loading
                                && !panel.paging
                                && !panel.exhausted
                            {
                                let this = cx.entity();
                                cx.defer(move |cx| {
                                    this.update(cx, |panel, cx| panel.load_more(cx))
                                });
                            }
                            range
                                .map(|row| panel.render_row(row, list_focused, cx))
                                .collect::<Vec<_>>()
                        })
                    })
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.panel))
            .child(header)
            .when(has_repo, |d| d.child(filter_bar))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn sample(subject: &str, author: &str, sha: &str, refs: &[&str]) -> LogEntry {
        LogEntry {
            sha: sha.into(),
            parents: Vec::new(),
            author: author.into(),
            email: "dev@example.com".into(),
            date: SystemTime::now(),
            subject: subject.into(),
            refs: refs.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn primary_ref_prefers_head_then_tag_then_local_branch() {
        assert_eq!(
            primary_ref(&["origin/main".into(), "HEAD -> main".into()]),
            Some(PrimaryRef {
                label: "main".into(),
                kind: RefKind::Head,
            })
        );
        assert_eq!(
            primary_ref(&["origin/main".into(), "tag: v1.2.0".into(), "release".into()]),
            Some(PrimaryRef {
                label: "v1.2.0".into(),
                kind: RefKind::Tag,
            })
        );
        assert_eq!(
            primary_ref(&["origin/feat".into(), "feat".into()]),
            Some(PrimaryRef {
                label: "feat".into(),
                kind: RefKind::Branch,
            })
        );
        assert_eq!(
            primary_ref(&["origin/main".into()]),
            Some(PrimaryRef {
                label: "origin/main".into(),
                kind: RefKind::Remote,
            })
        );
        assert_eq!(primary_ref(&[]), None);
    }

    #[test]
    fn commit_row_tooltip_includes_subject_sha_author_and_all_refs() {
        let entry = sample(
            "Fix sidebar drawer layout",
            "Jane Developer",
            "a1b2c3d4e5f67890abcdef1234567890abcdef12",
            &["HEAD -> main", "origin/main", "tag: v1.0.0"],
        );
        let tip = commit_row_tooltip(&entry);
        assert!(tip.contains("Fix sidebar drawer layout"));
        assert!(tip.contains("a1b2c3d4e5f67890abcdef1234567890abcdef12"));
        assert!(tip.contains("Jane Developer · "));
        assert!(tip.contains("Refs: HEAD -> main, origin/main, tag: v1.0.0"));

        let no_refs = sample("", "Alex", "deadbeef", &[]);
        let tip_no_refs = commit_row_tooltip(&no_refs);
        assert!(tip_no_refs.contains("(no commit message)"));
        assert!(!tip_no_refs.contains("Refs:"));
    }

    #[test]
    fn search_key_matches_subject_author_sha_and_refs() {
        let entry = sample(
            "Add git history sidebar drawer",
            "Jane Developer",
            "a1b2c3d4e5f6",
            &["HEAD -> main"],
        );
        let key = SearchKey::new(&entry);
        assert!(key.matches(&entry.sha, ""));
        assert!(key.matches(&entry.sha, "sidebar"));
        assert!(key.matches(&entry.sha, "jane"));
        assert!(key.matches(&entry.sha, "a1b2c"));
        assert!(key.matches(&entry.sha, "main"));
        assert!(!key.matches(&entry.sha, "unrelated"));
    }
}
