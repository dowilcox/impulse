//! History: a repository's commits with their lane graph, as the Swift
//! `HistorySurface` shows them. The header switches between the current
//! branch and all branches (or shows the branch or path it was opened on)
//! and filters: free text matches the loaded commits' subjects, authors,
//! SHAs and refs, while `author:`, `path:`, `since:` and `until:` read
//! history again (`impulse_git::history_query`), with presets in its menu.
//! Each row has its graph cell (curved lane lines, a dot, a ring for
//! merges), ↑ for commits not pushed yet and ↓ for ones not pulled, branch
//! and tag chips with their own menus, the fork point from the default
//! branch (older commits dimmed), the subject (HEAD's in bold), author,
//! date and short SHA, a page at a time; its menu checks out, branches,
//! tags, merges, rebases, cherry-picks, reverts, resets and compares.
//! Below, the selected commit's message and details over its diff (the
//! Review list, for that commit). Up and Down move the selection; refs
//! moving (a commit, a fetch, a tag) refresh what's loaded in place.

mod menu;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::context_menu::{DropdownMenuButton as _, MenuSpec, RightClickMenu as _};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    canvas, div, point, prelude::*, px, uniform_list, AnyElement, App, Bounds, ClipboardItem,
    Context, Entity, EventEmitter, FocusHandle, FontWeight, Hsla, KeyDownEvent, PathBuilder,
    Pixels, ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window,
};
use impulse_git::history_query::HistoryQuery;
use impulse_git::log::{CommitDetails, ForkPoint, LogEntry, LogScope};
use impulse_git::operations::ResetMode;
use impulse_git::types::DiffScope;
use impulse_kit::chrome::{ChromePalette, Rgba as KitRgba};
use impulse_kit::dates;
use impulse_kit::git::commit_graph::{GraphCommit, GraphRow, Layout as GraphLayout};
use impulse_kit::git::refs::RefDecoration;
use impulse_kit::theme::ResolvedTheme;
use impulse_kit::trust::WorkspaceTrust;

use crate::repository_state::{RepositoryEvent, RepositoryStore};
use crate::review_view::ReviewView;
use crate::workbench_chrome::{hsla, icon};

/// The first page, read as fast as git can give one.
const PAGE: usize = 300;
/// Every page after it: git walks history from its start for each, so a few
/// large ones cost far less than many small ones.
const LATER_PAGE: usize = 4_000;
/// `reveal` looks no further back than this.
const REVEAL_LIMIT: usize = 6_000;
/// The next page is read when this few rows are left below.
const ROWS_AHEAD: usize = 50;
/// How long the keyboard's selection rests on a commit before it's read.
const REST: Duration = Duration::from_millis(100);
const ROW_HEIGHT: f32 = 28.0;
const LANE_WIDTH: f32 = 13.0;
const MAX_LANES: usize = 8;
/// How many commits divergence and the fork point look through.
const SURROUNDINGS_LIMIT: usize = 2000;

/// What a commit's (or a ref chip's) menu asks the workbench to do.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryAction {
    Checkout,
    BranchHere,
    TagHere,
    CherryPick,
    Revert,
    Reset(ResetMode),
    /// Merge a branch, tag or commit into the current branch.
    Merge(String),
    /// Rebase the current branch onto a branch, tag or commit.
    RebaseOnto(String),
    Compare(DiffScope),
    SwitchToBranch(String),
    DeleteBranch(String),
    PushTag(String),
    DeleteTag(String),
    DeleteRemoteTag(String),
}

pub struct HistoryEvent {
    pub action: HistoryAction,
    pub entry: LogEntry,
}

/// What a page of history is read with.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    scope: LogScope,
    path: Option<String>,
    query: HistoryQuery,
}

/// The current branch, the remotes (to tell `origin/x` from a local
/// `origin/x`), and where tags are pushed: for the menus.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryContext {
    pub branch: Option<String>,
    pub remotes: Vec<String>,
    pub tag_remote: Option<String>,
}

/// What the filter's text matches, lowercased once per entry.
struct SearchKey {
    subject: String,
    author: String,
    refs: Vec<String>,
}

impl SearchKey {
    fn new(entry: &LogEntry) -> Self {
        SearchKey {
            subject: entry.subject.to_lowercase(),
            author: entry.author.to_lowercase(),
            refs: entry.refs.iter().map(|r| r.to_lowercase()).collect(),
        }
    }

    fn matches(&self, text: &str, sha: &str) -> bool {
        self.subject.contains(text)
            || self.author.contains(text)
            || sha.starts_with(text)
            || self.refs.iter().any(|r| r.contains(text))
    }
}

/// Commits with all that's worked out about them, off the main thread.
struct Page {
    entries: Vec<LogEntry>,
    rows: Vec<GraphRow>,
    keys: Vec<SearchKey>,
    /// The layout after them, for the next page.
    graph: GraphLayout,
    /// The most lanes a row spans.
    lanes: usize,
}

impl Page {
    /// `entries`, which come right after the commits `graph` laid out.
    fn new(entries: Vec<LogEntry>, mut graph: GraphLayout) -> Self {
        let commits: Vec<GraphCommit> = entries
            .iter()
            .map(|e| GraphCommit::new(e.sha.clone(), e.parents.clone()))
            .collect();
        let rows = graph.append(&commits);
        Page {
            lanes: rows.iter().map(|r| r.width).max().unwrap_or(1),
            keys: entries.iter().map(SearchKey::new).collect(),
            rows,
            graph,
            entries,
        }
    }
}

/// Whether `root` is trusted, or every folder is (`ask_to_trust_folders`
/// off).
fn is_trusted(trust: &WorkspaceTrust, root: &str, cx: &App) -> bool {
    !crate::settings_store::SettingsStore::get(cx).ask_to_trust_folders || trust.is_trusted(root)
}

pub struct HistoryView {
    pub root: String,
    trust: std::sync::Arc<WorkspaceTrust>,
    /// The file or folder it follows (repository-relative), if any.
    pub path: Option<String>,
    pub scope: LogScope,
    filter: Entity<InputState>,
    query: HistoryQuery,
    applied: Request,
    /// Bumped by every reload, so pages read for an older one are dropped.
    generation: u64,
    entries: Vec<LogEntry>,
    rows: Vec<GraphRow>,
    keys: Vec<SearchKey>,
    /// The entries the filter's text keeps, as indices.
    visible: Vec<usize>,
    graph: GraphLayout,
    max_lanes: usize,
    /// The commits the loaded history starts from (`log::tips`).
    tips: Option<Vec<String>>,
    selected: Option<String>,
    /// The commit whose details and changes were last asked for: the
    /// selected one, once the keyboard rests on it.
    shown: Option<String>,
    details: Option<CommitDetails>,
    _details: Option<Task<()>>,
    /// Shows the selected commit once the keyboard rests on it.
    _rest: Option<Task<()>>,
    expanded: bool,
    outgoing: HashSet<String>,
    incoming: HashSet<String>,
    fork: Option<ForkPoint>,
    compare_base: Option<LogEntry>,
    pub context: HistoryContext,
    review: Entity<ReviewView>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    palette: ChromePalette,
    lane_colors: Vec<KitRgba>,
    loading: bool,
    /// The read under way is a page (not a refresh in place): the
    /// spinner shows under the rows.
    paging: bool,
    exhausted: bool,
    /// Nothing was read yet: it is when it's first drawn, or asked for a
    /// commit (a restored tab may stay hidden).
    unread: bool,
    /// The repository changed since the last read, which follows when it's
    /// next drawn: a hidden tab doesn't follow every change.
    stale: bool,
    error: Option<String>,
    /// A commit to select once its page is loaded (Show Commit for This
    /// Line).
    reveal: Option<String>,
    /// The graph's height as you last dragged it (Swift's
    /// `historyGraphHeight`); none for 40% of the view.
    graph_height: Option<f32>,
    /// True while `GraphDivider` is actively being dragged.
    dragging_divider: bool,
    /// Commit SHA recently copied via `sha_chip`, for brief `"Copied"` feedback.
    copied_sha: Option<String>,
    _copied_reset: Option<Task<()>>,
    _save_graph_height: Option<Task<()>>,
    _query_reload: Option<Task<()>>,
    _refresh: Option<Task<()>>,
    /// Drawing the commits' ages again now and then (`age`), and whether
    /// any were drawn since the last time.
    ages: Option<Task<()>>,
    ages_drawn: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HistoryEvent> for HistoryView {}

impl HistoryView {
    pub fn new(
        root: String,
        path: Option<String>,
        scope: LogScope,
        trust: std::sync::Arc<WorkspaceTrust>,
        theme: &ResolvedTheme,
        palette: &ChromePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let review = cx.new(|cx| {
            ReviewView::new(
                root.clone(),
                DiffScope::Commit { sha: "HEAD".into() },
                theme,
                palette,
                cx,
            )
        });
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter, or author: path: since:"));
        let repository = RepositoryStore::state(&root, cx);
        let subscriptions = vec![
            cx.observe(&review, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |view, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    view.filter_changed(cx)
                }
            }),
            // Refs moved (a tag, a branch, a fetch, from Impulse or a
            // terminal): refresh what's loaded. A new tag leaves the
            // snapshot as it was, so this comes from the watcher's events.
            cx.subscribe(&repository, |view, _, event: &RepositoryEvent, cx| {
                if event.moves_refs() {
                    view.stale = true;
                    cx.notify();
                }
            }),
            // The snapshot changed (not for progress lines): refresh too.
            {
                let mut seen = repository.read(cx).generation;
                cx.observe(&repository, move |view, repository, cx| {
                    let now = repository.read(cx).generation;
                    if now != seen {
                        seen = now;
                        view.stale = true;
                        cx.notify();
                    }
                })
            },
        ];
        let applied = Request {
            scope: scope.clone(),
            path: path.clone(),
            query: HistoryQuery::default(),
        };
        HistoryView {
            root,
            trust,
            path,
            scope,
            filter,
            query: HistoryQuery::default(),
            applied,
            generation: 0,
            entries: Vec::new(),
            rows: Vec::new(),
            keys: Vec::new(),
            visible: Vec::new(),
            graph: GraphLayout::default(),
            max_lanes: 1,
            tips: None,
            selected: None,
            shown: None,
            details: None,
            _details: None,
            _rest: None,
            expanded: false,
            outgoing: HashSet::new(),
            incoming: HashSet::new(),
            fork: None,
            compare_base: None,
            context: HistoryContext::default(),
            review,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            palette: palette.clone(),
            lane_colors: build_lane_colors(theme, palette),
            loading: false,
            paging: false,
            exhausted: false,
            unread: true,
            stale: false,
            error: None,
            reveal: None,
            graph_height: load_graph_height(),
            dragging_divider: false,
            copied_sha: None,
            _copied_reset: None,
            _save_graph_height: None,
            _query_reload: None,
            _refresh: None,
            ages: None,
            ages_drawn: false,
            _subscriptions: subscriptions,
        }
    }

    /// Drawn: the commits' ages are again now and then, until the view is
    /// hidden.
    fn age(&mut self, cx: &mut Context<Self>) {
        self.ages_drawn = true;
        if self.ages.is_some() {
            return;
        }
        self.ages = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(crate::agent_views::AGES_STEP)
                .await;
            let drawn = this.update(cx, |view, cx| {
                let drawn = std::mem::take(&mut view.ages_drawn);
                if drawn {
                    cx.notify();
                } else {
                    view.ages = None;
                }
                drawn
            });
            if !matches!(drawn, Ok(true)) {
                break;
            }
        }));
    }

    /// Drawn: read history the first time, and what changed since.
    fn read_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.unread {
            self.reload(cx);
        } else if std::mem::take(&mut self.stale) {
            self.schedule_refresh(cx);
        }
    }

    /// "History · trailhead", or the followed file's name.
    pub fn title(&self) -> String {
        let name = |path: &str| {
            std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string())
        };
        match &self.path {
            Some(path) => format!("History · {}", name(path)),
            None if self.root.is_empty() => "History".into(),
            None => format!("History · {}", name(&self.root)),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Open or toggle in-diff Find in the embedded Review pane.
    pub fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.review
            .update(cx, |review, cx| review.toggle_find(window, cx));
    }

    /// Order two SHAs as `(older, newer)` using their positions in `self.entries`
    /// (which are newest-first: larger index is older).
    pub(super) fn ordered_range(&self, sha_a: &str, sha_b: &str) -> (String, String) {
        let pos_a = self.entries.iter().position(|e| e.sha == sha_a);
        let pos_b = self.entries.iter().position(|e| e.sha == sha_b);
        order_commit_range(sha_a, pos_a, sha_b, pos_b)
    }

    /// Two-commit compare banner when a compare base is active.
    fn compare_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = self.compare_base.as_ref()?;
        let p = &self.palette;
        let selected_entry = self
            .selected
            .as_deref()
            .and_then(|sha| self.entries.iter().find(|e| e.sha == sha))
            .filter(|e| e.sha != base.sha);
        let banner = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(28.))
            .px(px(10.))
            .bg(hsla(p.accent.opacity(0.10)))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(icon("git-compare", 12., p.accent));
        let banner = if let Some(other) = selected_entry {
            let (from, to) = self.ordered_range(&base.sha, &other.sha);
            let from_short: String = from.chars().take(7).collect();
            let to_short: String = to.chars().take(7).collect();
            let entry_for_event = other.clone();
            banner
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(11.5))
                        .text_color(hsla(p.text))
                        .child(format!("Comparing {from_short}..{to_short}")),
                )
                .child(
                    div()
                        .id("history-open-compare")
                        .px(px(8.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .bg(hsla(p.accent.opacity(0.18)))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.accent))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(p.accent.opacity(0.28))))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(HistoryEvent {
                                action: HistoryAction::Compare(DiffScope::Range {
                                    from: from.clone(),
                                    to: to.clone(),
                                }),
                                entry: entry_for_event.clone(),
                            });
                        }))
                        .child("Open in Review"),
                )
        } else {
            banner.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(format!(
                        "Compare base: {} — Shift-click another commit to compare",
                        base.short_sha()
                    )),
            )
        };
        Some(
            banner
                .child(
                    div()
                        .id("history-clear-compare")
                        .px(px(6.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .text_color(hsla(p.text_secondary))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(p.hover)))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.compare_base = None;
                            cx.notify();
                        }))
                        .child("Clear"),
                )
                .into_any_element(),
        )
    }

    pub fn review(&self) -> &Entity<ReviewView> {
        &self.review
    }

    pub fn set_theme(
        &mut self,
        theme: &ResolvedTheme,
        palette: &ChromePalette,
        cx: &mut Context<Self>,
    ) {
        self.palette = palette.clone();
        self.lane_colors = build_lane_colors(theme, palette);
        self.review
            .update(cx, |review, cx| review.set_theme(theme, palette, cx));
        cx.notify();
    }

    /// Show another scope's history, keeping the selected commit.
    pub fn set_scope(&mut self, scope: LogScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.reload(cx);
    }

    /// Type `text` into the filter (the snapshot's `history-filter=`).
    pub fn set_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx)
        });
        self.filter_changed(cx);
    }

    // MARK: Loading

    /// Read history from the start.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.unread = false;
        self.stale = false;
        self.clear(cx);
        self.tips = None;
        self.loading = false;
        self.paging = false;
        self.exhausted = false;
        self.applied = Request {
            scope: self.scope.clone(),
            path: self.path.clone(),
            query: self.query.server(),
        };
        self.load_page(cx);
        self.load_surroundings(cx);
        cx.notify();
    }

    /// Whether the repository's folder is trusted (every folder is with
    /// "Ask before trusting folders" off): History's git reads are
    /// restricted otherwise (`impulse_git::log`).
    fn trusted(&self, cx: &App) -> bool {
        is_trusted(&self.trust, &self.root, cx)
    }

    /// The next page of history (the first when there's none yet).
    fn load_page(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.exhausted {
            return;
        }
        self.loading = true;
        self.paging = true;
        let (root, request, skip, graph, generation) = (
            self.root.clone(),
            self.applied.clone(),
            self.entries.len(),
            self.graph.clone(),
            self.generation,
        );
        let limit = if skip == 0 { PAGE } else { LATER_PAGE };
        let trusted = self.trusted(cx);
        let task = cx.background_spawn(async move {
            // Read before the first page, so a ref moving meanwhile shows
            // next time.
            let tips = (skip == 0)
                .then(|| impulse_git::log::tips(&root, &request.scope, trusted))
                .flatten();
            let page = impulse_git::log::entries(
                &root,
                &request.scope,
                request.path.as_deref(),
                &request.query,
                skip,
                limit,
                trusted,
            );
            (tips, page.map(|entries| Page::new(entries, graph)))
        });
        cx.spawn(async move |this, cx| {
            let (tips, page) = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.loading = false;
                view.paging = false;
                match page {
                    Ok(page) => {
                        view.error = None;
                        view.exhausted = page.entries.len() < limit;
                        if skip == 0 {
                            view.tips = tips;
                        }
                        view.append(page);
                        if view.reveal.is_some() {
                            view.reveal_pending(cx);
                        } else if view.selected.is_none() {
                            if let Some(first) = view.visible.first().copied() {
                                view.select(first, ScrollStrategy::Nearest, cx);
                            }
                        }
                    }
                    Err(error) => {
                        view.error = Some(error.to_string());
                        view.exhausted = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Add a page: only its rows are filtered.
    fn append(&mut self, page: Page) {
        let start = self.entries.len();
        self.max_lanes = self.max_lanes.max(page.lanes).min(MAX_LANES);
        self.graph = page.graph;
        self.rows.extend(page.rows);
        self.keys.extend(page.keys);
        self.entries.extend(page.entries);
        let text = self.search_text();
        let kept: Vec<usize> = (start..self.entries.len())
            .filter(|&i| self.keeps(i, &text))
            .collect();
        self.visible.extend(kept);
    }

    /// No commits. Those there were may be many: freeing them isn't waited
    /// for.
    fn clear(&mut self, cx: &mut Context<Self>) {
        let old = (
            std::mem::take(&mut self.entries),
            std::mem::take(&mut self.rows),
            std::mem::take(&mut self.keys),
        );
        cx.background_spawn(async move { drop(old) }).detach();
        self.visible.clear();
        self.graph = GraphLayout::default();
        self.max_lanes = 1;
    }

    fn search_text(&self) -> String {
        self.query.text.trim().to_lowercase()
    }

    fn keeps(&self, index: usize, text: &str) -> bool {
        text.is_empty() || self.keys[index].matches(text, &self.entries[index].sha)
    }

    fn update_visible(&mut self) {
        let text = self.search_text();
        self.visible = (0..self.entries.len())
            .filter(|&i| self.keeps(i, &text))
            .collect();
    }

    /// The graph only makes sense for unfiltered history.
    fn shows_graph(&self) -> bool {
        self.query == HistoryQuery::default()
    }

    /// On HEAD's history, from before the branch forked off the default
    /// branch.
    fn is_before_fork(&self, sha: &str) -> bool {
        self.scope == LogScope::Head
            && self
                .fork
                .as_ref()
                .is_some_and(|fork| !fork.branch_only.contains(sha))
    }

    /// Divergence from the upstream, the fork point, and the menus' context.
    fn load_surroundings(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let trusted = self.trusted(cx);
        let task = cx.background_spawn(async move {
            let divergence = impulse_git::log::divergence(&root, SURROUNDINGS_LIMIT, trusted);
            let fork = impulse_git::log::fork_point(&root, SURROUNDINGS_LIMIT, trusted);
            let context = HistoryContext {
                branch: impulse_git::operations::current_branch(&root),
                remotes: impulse_git::operations::remotes(&root),
                tag_remote: impulse_git::operations::default_remote(&root, None),
            };
            (divergence, fork, context)
        });
        cx.spawn(async move |this, cx| {
            let ((outgoing, incoming), fork, context) = task.await;
            let _ = this.update(cx, |view, cx| {
                view.outgoing = outgoing;
                view.incoming = incoming;
                view.fork = fork;
                view.context = context;
                cx.notify();
            });
        })
        .detach();
    }

    /// The filter's text changed: filter what's loaded now, and read history
    /// again once typing settles if its tokens changed.
    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.query = HistoryQuery::parse(&self.filter.read(cx).value());
        self.update_visible();
        cx.notify();
        if self.query.server() == self.applied.query {
            self._query_reload = None;
            return;
        }
        self._query_reload = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.query.server() != view.applied.query {
                    view.reload(cx);
                }
            });
        }));
    }

    fn set_filter_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_filter(&text, window, cx);
    }

    /// The repository changed: once it settles, bring the loaded commits up
    /// to date in place.
    fn schedule_refresh(&mut self, cx: &mut Context<Self>) {
        self._refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |view, cx| view.refresh_in_place(cx));
        }));
    }

    /// When the history still starts from the same commits, only the
    /// decorations are read again; otherwise every loaded commit is. The
    /// selection and scroll position stay.
    fn refresh_in_place(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            // A page is being read, from where the history now starts: its
            // end has this follow.
            self.stale = true;
            return;
        }
        self.loading = true;
        let count = self.entries.len().max(PAGE);
        let (root, request, loaded, generation) = (
            self.root.clone(),
            self.applied.clone(),
            self.tips.clone(),
            self.generation,
        );
        let trusted = self.trusted(cx);
        let task = cx.background_spawn(async move {
            let current = impulse_git::log::tips(&root, &request.scope, trusted);
            if current.is_some() && current == loaded {
                let decorations = impulse_git::log::decorations(&root, trusted).ok();
                (current, decorations, None)
            } else {
                let page = impulse_git::log::entries(
                    &root,
                    &request.scope,
                    request.path.as_deref(),
                    &request.query,
                    0,
                    count,
                    trusted,
                )
                .ok()
                .map(|entries| Page::new(entries, GraphLayout::default()));
                (current, None, page)
            }
        });
        cx.spawn(async move |this, cx| {
            let (current, decorations, page) = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.loading = false;
                if let Some(decorations) = decorations {
                    view.tips = current;
                    view.apply_decorations(decorations, cx);
                } else if let Some(page) = page {
                    view.tips = current;
                    if page.entries != view.entries {
                        view.exhausted = page.entries.len() < count;
                        view.clear(cx);
                        view.append(page);
                        cx.notify();
                    }
                } else {
                    // Not read: the next refresh reads everything again.
                    view.tips = None;
                }
                // Asked for meanwhile: no page could be read for it.
                view.reveal_pending(cx);
                if view.stale {
                    cx.notify();
                }
            });
        })
        .detach();
        self.load_surroundings(cx);
    }

    /// Put the refs from `decorations` on the loaded commits.
    fn apply_decorations(
        &mut self,
        decorations: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for (entry, key) in self.entries.iter_mut().zip(self.keys.iter_mut()) {
            let refs = decorations.get(&entry.sha).cloned().unwrap_or_default();
            if refs != entry.refs {
                entry.refs = refs;
                *key = SearchKey::new(entry);
                changed = true;
            }
        }
        if changed {
            self.update_visible();
            cx.notify();
        }
    }

    // MARK: Selection

    /// Select commit `sha` (it may be abbreviated), loading pages until
    /// it's there (at most a few thousand commits back).
    pub fn reveal(&mut self, sha: String, cx: &mut Context<Self>) {
        self.reveal = Some(sha);
        if self.unread {
            return self.reload(cx);
        }
        self.reveal_pending(cx);
    }

    fn reveal_pending(&mut self, cx: &mut Context<Self>) {
        let Some(sha) = self.reveal.clone() else {
            return;
        };
        let found = self.visible.iter().copied().find(|&i| {
            let full = &self.entries[i].sha;
            full.starts_with(&sha) || sha.starts_with(full.as_str())
        });
        if let Some(index) = found {
            self.reveal = None;
            self.select(index, ScrollStrategy::Center, cx);
        } else if self.exhausted || self.entries.len() > REVEAL_LIMIT {
            self.reveal = None;
            if self.selected.is_none() {
                if let Some(first) = self.visible.first().copied() {
                    self.select(first, ScrollStrategy::Center, cx);
                }
            }
        } else {
            self.load_page(cx);
        }
    }

    /// Show `sha` (a parent chip): select it and its changes.
    fn show(&mut self, sha: String, cx: &mut Context<Self>) {
        self.show_commit(sha.clone(), cx);
        self.reveal(sha, cx);
    }

    /// The details and changes of `sha`, whether or not it's loaded. Those
    /// shown stay until they're there; a commit passed on the way is dropped.
    fn show_commit(&mut self, sha: String, cx: &mut Context<Self>) {
        self._rest = None;
        self.selected = Some(sha.clone());
        self.shown = Some(sha.clone());
        // A file's history shows that file in each commit (Swift's
        // `focusPath`).
        let focus = self
            .path
            .as_ref()
            .map(|path| std::path::Path::new(&self.root).join(path));
        self.review.update(cx, |review, cx| {
            review.show_scope(DiffScope::Commit { sha: sha.clone() }, cx);
            if let Some(path) = &focus {
                review.reveal_path(path, cx);
            }
        });
        let root = self.root.clone();
        let trusted = self.trusted(cx);
        let task =
            cx.background_spawn(async move { impulse_git::log::details(&root, &sha, trusted) });
        self._details = Some(cx.spawn(async move |this, cx| {
            let details = task.await;
            let _ = this.update(cx, |view, cx| {
                view.details = details;
                view.expanded = false;
                cx.notify();
            });
        }));
    }

    /// Select entry `index`, scrolled into view: a click or an arrow key
    /// only as far as it takes (`Nearest`), a reveal to the middle, as
    /// Swift's `scrollTo(sha)` and its `scrollToken` do.
    fn select(&mut self, index: usize, strategy: ScrollStrategy, cx: &mut Context<Self>) {
        if let Some(sha) = self.move_to(index, strategy, cx) {
            self.show_commit(sha, cx);
        }
    }

    /// Selects entry `index` without reading it yet; its SHA.
    fn move_to(
        &mut self,
        index: usize,
        strategy: ScrollStrategy,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let sha = self.entries.get(index)?.sha.clone();
        if let Some(row) = self.visible.iter().position(|&i| i == index) {
            self.scroll.scroll_to_item(row, strategy);
            if row + ROWS_AHEAD >= self.visible.len() {
                self.load_page(cx);
            }
        }
        self.selected = Some(sha.clone());
        cx.notify();
        Some(sha)
    }

    fn selected_row(&self) -> Option<usize> {
        let sha = self.selected.as_deref()?;
        self.visible
            .iter()
            .position(|&i| self.entries[i].sha == sha)
    }

    /// Up and Down through the visible rows.
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.compare_base.is_some() {
            self.compare_base = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let delta: i64 = match event.keystroke.key.as_str() {
            "down" => 1,
            "up" => -1,
            _ => return,
        };
        if self.visible.is_empty() {
            return;
        }
        self.move_selection(delta, cx);
        cx.stop_propagation();
    }

    /// Moves the selection `delta` rows. With a key held, only the commit it
    /// comes to rest on is read, not each one passed.
    pub fn move_selection(&mut self, delta: i64, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let row = self.selected_row().map(|r| r as i64).unwrap_or(-1);
        let next = (row + delta).clamp(0, self.visible.len() as i64 - 1) as usize;
        let Some(sha) = self.move_to(self.visible[next], ScrollStrategy::Nearest, cx) else {
            return;
        };
        self._rest = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |view, cx| {
                if view.shown.as_ref() != Some(&sha) {
                    view.show_commit(sha, cx);
                }
            });
        }));
    }

    /// What's loaded, selected and shown, for the snapshot's `dump=`.
    pub fn debug_state(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": "history",
            "root": self.root,
            "commits": self.entries.len(),
            "rows": self.visible.len(),
            "selected": self.selected,
            "details": self.details.as_ref().map(|d| d.sha.clone()),
        })
    }

    /// Copy `text` to the clipboard.
    fn copy(text: String, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Copy a commit SHA and show brief `"Copied"` feedback in the details bar.
    fn copy_sha(&mut self, sha: String, cx: &mut Context<Self>) {
        Self::copy(sha.clone(), cx);
        self.copied_sha = Some(sha);
        cx.notify();
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copied_sha = None;
                cx.notify();
            });
        }));
    }

    // MARK: Drawing

    fn lane_colors(&self) -> Vec<KitRgba> {
        self.lane_colors.clone()
    }

    fn refs(&self, entry: &LogEntry) -> Vec<RefDecoration> {
        entry
            .refs
            .iter()
            .map(|r| RefDecoration::parse(r, &self.context.remotes))
            .collect()
    }

    fn ref_chip(
        &self,
        id: (&'static str, usize),
        decoration: RefDecoration,
        entry: &LogEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let (color, name) = match &decoration {
            RefDecoration::Tag(_) => (p.warning, "tag"),
            RefDecoration::RemoteBranch { .. } => (p.text_secondary, "globe"),
            _ => (p.accent, "git-branch"),
        };
        let remote = matches!(decoration, RefDecoration::RemoteBranch { .. });
        let head = matches!(
            decoration,
            RefDecoration::Head { .. } | RefDecoration::DetachedHead
        );
        let label = decoration.label();
        let view = cx.entity();
        let entry = entry.clone();
        div()
            .id(id)
            .flex()
            // Whole while the row has room; only a crowded row cuts the
            // name short (Swift's chip truncates like any text in the row).
            .flex_shrink(1.)
            .min_w_0()
            .items_center()
            .gap(px(3.))
            .px(px(5.))
            .h(px(17.))
            .rounded(px(4.))
            .bg(hsla(
                if remote { p.text_tertiary } else { color }.opacity(0.14),
            ))
            .text_size(px(10.5))
            .font_weight(if head {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(hsla(color))
            .child(icon(name, 9., color))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .right_click_menu(move |_, cx| {
                let context = view.read(cx).context.clone();
                menu::ref_items(&view, &decoration, &entry, &context)
            })
            .into_any_element()
    }

    fn row(
        &self,
        index: usize,
        lanes: usize,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let entry = &self.entries[index];
        let selected = self.selected.as_deref() == Some(entry.sha.as_str());
        let head = entry.refs.iter().any(|r| r.starts_with("HEAD"));
        let row = self.rows.get(index).cloned();
        let colors = self.lane_colors();
        let before_fork = self.is_before_fork(&entry.sha);
        let fork_here =
            self.scope == LogScope::Head && self.fork.as_ref().is_some_and(|f| f.sha == entry.sha);
        let is_compare_base = self
            .compare_base
            .as_ref()
            .is_some_and(|b| b.sha == entry.sha);
        let mut line = div()
            .id(("commit", index))
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(ROW_HEIGHT))
            .pl(px(if lanes > 0 { 2. } else { 10. }))
            .pr(px(10.))
            .relative()
            .cursor_pointer()
            .when(selected, |d| d.bg(hsla(p.selection)))
            .when(!selected && is_compare_base, |d| {
                d.bg(hsla(p.warning.opacity(0.14)))
            })
            .when(!selected && !is_compare_base, |d| {
                d.hover(|s| s.bg(hsla(p.hover)))
            })
            .on_click(
                cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    if event.modifiers().shift {
                        if let Some(anchor_sha) = view.selected.clone() {
                            if let Some(clicked) = view.entries.get(index).cloned() {
                                if clicked.sha != anchor_sha {
                                    if let Some(anchor_entry) =
                                        view.entries.iter().find(|e| e.sha == anchor_sha).cloned()
                                    {
                                        view.compare_base = Some(anchor_entry);
                                    }
                                    let (from, to) = view.ordered_range(&anchor_sha, &clicked.sha);
                                    view.select(index, ScrollStrategy::Nearest, cx);
                                    cx.emit(HistoryEvent {
                                        action: HistoryAction::Compare(DiffScope::Range {
                                            from,
                                            to,
                                        }),
                                        entry: clicked,
                                    });
                                    return;
                                }
                            }
                        }
                    }
                    view.select(index, ScrollStrategy::Nearest, cx)
                }),
            )
            .when(lanes > 0, |d| {
                d.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            if let Some(row) = &row {
                                paint_graph(row, lanes, &colors, bounds, window);
                            }
                        },
                    )
                    .flex_none()
                    .w(px(lanes as f32 * LANE_WIDTH + 6.))
                    .h(px(ROW_HEIGHT)),
                )
            });
        if self.outgoing.contains(&entry.sha) {
            line = line.child(icon("arrow-up", 10., p.accent));
        } else if self.incoming.contains(&entry.sha) {
            line = line.child(icon("arrow-down", 10., p.info));
        }
        if self
            .compare_base
            .as_ref()
            .is_some_and(|b| b.sha == entry.sha)
        {
            line = line.child(icon("git-compare", 11., p.warning));
        }
        for (n, decoration) in self.refs(entry).into_iter().enumerate() {
            line = line.child(self.ref_chip(("ref", index * 64 + n), decoration, entry, cx));
        }
        if fork_here {
            line = line.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(17.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(hsla(p.text_tertiary.opacity(0.5)))
                    .child(icon("git-fork", 10., p.text_secondary)),
            );
        }
        let view = cx.entity();
        let menu_entry = entry.clone();
        line.child(
            // From its own width, so a crowded row takes from the subject
            // and the chips alike (SwiftUI's equal footing) instead of
            // emptying the subject first.
            div()
                .flex_grow(1.)
                .flex_shrink(1.)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.))
                .text_color(hsla(if before_fork { p.text_tertiary } else { p.text }))
                .when(head, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(entry.subject.clone()),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(110.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.))
                .text_color(hsla(p.text_tertiary))
                .child(entry.author.clone()),
        )
        .child(
            div()
                .flex_none()
                .w(px(58.))
                .flex()
                .justify_end()
                .text_size(px(11.))
                .text_color(hsla(p.text_tertiary))
                .child(dates::abbreviated_relative(dates::seconds_ago(entry.date))),
        )
        .child(
            div()
                .flex_none()
                .font_family("JetBrains Mono")
                .text_size(px(10.5))
                .text_color(hsla(p.text_tertiary))
                .child(entry.short_sha().to_string()),
        )
        // The focus ring is drawn over the row, so it takes no room from
        // the graph, whose lanes must meet the rows above and below.
        .when(selected && focused, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .border(px(1.5))
                    .border_color(hsla(p.focus_ring)),
            )
        })
        .right_click_menu(move |_, cx| menu::commit_items(&view, &menu_entry, cx))
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let mut header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            // Swift's 36 header and the 1 pt hairline under it.
            .h(px(37.))
            .px(px(10.))
            .bg(hsla(p.panel))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(icon("history", 13., p.text_secondary));
        header = match &self.path {
            Some(path) => header.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .text_color(hsla(p.text))
                    .child(path.clone()),
            ),
            None => header.child(self.scope_switch(cx)),
        };
        let filtering = self.query.has_server_filters();
        let view = cx.entity();
        let empty = self.filter.read(cx).value().is_empty();
        header
            .child(div().flex_1().min_w(px(4.)))
            .child(self.filter_field(window, cx))
            .child(
                // Swift's `ChromeMenuButton`: 4 either side, at least 22 square.
                gpui_kit::component::button::Button::new("history-presets")
                    .ghost()
                    .compact()
                    .px(px(4.))
                    .h(px(22.))
                    .min_w(px(22.))
                    .tooltip("Filter presets")
                    .child(icon(
                        "list-filter",
                        13.,
                        if filtering {
                            p.accent
                        } else {
                            p.text_secondary
                        },
                    ))
                    .dropdown(move |_, _| {
                        let preset = |menu: MenuSpec,
                                      label: &'static str,
                                      key: &'static str,
                                      value: &'static str| {
                            let view = view.clone();
                            menu.item(label, move |window, cx| {
                                view.update(cx, |view, cx| {
                                    let text = view.filter.read(cx).value().to_string();
                                    let next = HistoryQuery::setting(key, Some(value), &text);
                                    view.set_filter_text(next, window, cx)
                                })
                            })
                        };
                        let (mine, clear) = (view.clone(), view.clone());
                        let menu = MenuSpec::new()
                            .item("My Commits", move |window, cx| {
                                let (root, trusted) = {
                                    let view = mine.read(cx);
                                    (view.root.clone(), view.trusted(cx))
                                };
                                let Some(name) = impulse_git::log::user_name(&root, trusted) else {
                                    return;
                                };
                                mine.update(cx, |view, cx| {
                                    let text = view.filter.read(cx).value().to_string();
                                    let next = HistoryQuery::setting("author", Some(&name), &text);
                                    view.set_filter_text(next, window, cx)
                                })
                            })
                            .separator();
                        let menu = preset(menu, "Last 7 Days", "since", "1w");
                        let menu = preset(menu, "Last 30 Days", "since", "30d");
                        preset(menu, "Last Year", "since", "1y")
                            .separator()
                            .item_enabled("Clear Filter", !empty, move |window, cx| {
                                clear.update(cx, |view, cx| {
                                    view.set_filter_text(String::new(), window, cx)
                                })
                            })
                    }),
            )
    }

    /// The filter: `chrome_text_field` with Swift's `ChromeTextField` clear
    /// button, a 10-point "×" at the end, where the input's own sits 9
    /// points further in.
    fn filter_field(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::workbench_chrome::chrome_text_field(
            &self.filter,
            "search",
            &self.palette,
            window,
            cx,
        )
        .w(px(300.))
        .flex_shrink(1.)
    }

    /// Current branch / All branches, plus the branch History was opened on
    /// (Manage Branches ▸ Show History).
    fn scope_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let mut options = vec![
            (LogScope::Head, "Current branch".to_string()),
            (LogScope::All, "All branches".to_string()),
        ];
        if let LogScope::Branch(name) = &self.scope {
            options.push((self.scope.clone(), name.clone()));
        }
        let mut switch = crate::workbench_chrome::segmented(p);
        for (n, (scope, label)) in options.into_iter().enumerate() {
            let selected = scope == self.scope;
            switch = switch.child(
                crate::workbench_chrome::segment(("history-scope", n), label, selected, p)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !matches!(scope, LogScope::Branch(_)) {
                            view.set_scope(scope.clone(), cx)
                        }
                    })),
            );
        }
        switch
    }

    fn sha_chip(
        &self,
        id: (&'static str, usize),
        sha: &str,
        name: &'static str,
        tooltip: &'static str,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let p = &self.palette;
        let hover_bg = p.raised.mix(p.text, 0.08);
        let hover_text = p.text;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.))
            .px(px(5.))
            .h(px(18.))
            .rounded(px(4.))
            .bg(hsla(p.raised))
            .text_color(hsla(p.text_secondary))
            .cursor_pointer()
            .hover(move |s| s.bg(hsla(hover_bg)).text_color(hsla(hover_text)))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
            })
            .child(icon(name, 9., p.text_secondary))
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(10.5))
                    .child(sha.chars().take(7).collect::<String>()),
            )
    }

    /// The selected commit: message, who and when, SHA and parents.
    fn details_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let Some(details) = &self.details else {
            return div().into_any_element();
        };
        let subject = details.subject().to_string();
        let body = details.body();
        let lines = body.lines().count();
        let shown: String = if self.expanded || lines <= 4 {
            body.clone()
        } else {
            body.lines().take(4).collect::<Vec<_>>().join("\n")
        };
        let sha = details.sha.clone();
        let copied = self.copied_sha.as_deref() == Some(details.sha.as_str());
        let sha_button = if copied {
            div()
                .id(("sha", 0usize))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.))
                .px(px(5.))
                .h(px(18.))
                .rounded(px(4.))
                .bg(hsla(p.success.opacity(0.14)))
                .text_color(hsla(p.success))
                .cursor_pointer()
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Copied SHA to clipboard")
                        .build(window, cx)
                })
                .on_click(cx.listener(move |view, _, _, cx| view.copy_sha(sha.clone(), cx)))
                .child(icon("check", 9., p.success))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .child("Copied"),
                )
        } else {
            self.sha_chip(("sha", 0), &details.sha, "copy", "Copy SHA")
                .on_click(cx.listener(move |view, _, _, cx| view.copy_sha(sha.clone(), cx)))
        };
        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(sha_button);
        for (n, parent) in details.parents.iter().enumerate() {
            let parent = parent.clone();
            chips = chips.child(
                self.sha_chip(("parent", n), &parent, "arrow-down", "Show parent")
                    .on_click(cx.listener(move |view, _, _, cx| view.show(parent.clone(), cx))),
            );
        }
        div()
            .flex()
            .flex_none()
            .flex_col()
            .min_w_0()
            .gap(px(6.))
            .px(px(12.))
            .py(px(10.))
            .bg(hsla(p.panel))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child(subject),
            )
            .when(!body.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .max_h(px(180.))
                        .text_size(px(12.))
                        .text_color(hsla(p.text_secondary))
                        .child(shown)
                        .overflow_y_scrollbar()
                        .id(gpui_kit::SharedString::from(format!(
                            "history-commit-body-{}",
                            details.sha
                        ))),
                )
                .when(lines > 4, |d| {
                    d.child(
                        div()
                            .id("show-more")
                            .text_size(px(11.))
                            .text_color(hsla(p.accent))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.expanded = !view.expanded;
                                cx.notify();
                            }))
                            .child(if self.expanded {
                                "Show less"
                            } else {
                                "Show more"
                            }),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(6.))
                    .gap_y(px(4.))
                    .min_w_0()
                    .text_size(px(11.5))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.text))
                                    .child(details.author.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_color(hsla(p.text_tertiary))
                                    .child(dates::local_medium_date_time(details.date)),
                            )
                            .when(details.committer != details.author, |d| {
                                d.child(
                                    div()
                                        .flex_shrink(1.)
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_color(hsla(p.text_tertiary))
                                        .child(format!("· committed by {}", details.committer)),
                                )
                            }),
                    )
                    .child(chips),
            )
            .into_any_element()
    }
}

/// One row's graph: lane lines curving into and out of the commit's dot,
/// a ring for a merge (`GraphCell`).
fn paint_graph(
    row: &GraphRow,
    lanes: usize,
    colors: &[KitRgba],
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let mid = bounds.size.height / 2.;
    let x = |lane: usize| bounds.origin.x + px(9. + lane as f32 * LANE_WIDTH);
    let top = bounds.origin.y;
    let color = |lane: usize| -> Hsla { hsla(colors[lane % colors.len()]) };
    let curve = |from: gpui_kit::Point<Pixels>,
                 to: gpui_kit::Point<Pixels>,
                 window: &mut Window,
                 c: Hsla| {
        let mut path = PathBuilder::stroke(px(1.6));
        path.move_to(from);
        let dy = to.y - from.y;
        path.cubic_bezier_to(
            to,
            point(from.x, from.y + dy * 0.6),
            point(to.x, from.y + dy * 0.6),
        );
        if let Ok(path) = path.build() {
            window.paint_path(path, c);
        }
    };
    for s in row.top.iter().filter(|s| s.from < lanes || s.to < lanes) {
        curve(
            point(x(s.from), top),
            point(x(s.to), top + mid),
            window,
            color(s.from),
        );
    }
    for s in row.bottom.iter().filter(|s| s.from < lanes || s.to < lanes) {
        curve(
            point(x(s.from), top + mid),
            point(x(s.to), top + bounds.size.height),
            window,
            color(s.to),
        );
    }
    let center = point(x(row.lane), top + mid);
    let dot = Bounds::new(
        center - point(px(4.), px(4.)),
        gpui_kit::size(px(8.), px(8.)),
    );
    if row.is_merge() {
        window.paint_quad(gpui_kit::quad(
            dot,
            px(4.),
            gpui_kit::transparent_black(),
            px(1.6),
            color(row.lane),
            Default::default(),
        ));
    } else {
        window.paint_quad(gpui_kit::fill(dot, color(row.lane)).corner_radii(px(4.)));
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.read_if_needed(cx);
        self.age(cx);
        if self.dragging_divider && !cx.has_active_drag() {
            self.dragging_divider = false;
        }
        let p = self.palette.clone();
        let lanes = if self.shows_graph() {
            self.max_lanes
        } else {
            0
        };
        let focused = self.focus.is_focused(window);
        // While a page loads, a spinner under the rows (Swift's
        // ProgressRing), so an empty list doesn't read as no history.
        let spinner = self.paging && self.error.is_none();
        let show_empty = self.error.is_none() && self.visible.is_empty() && !self.paging;
        let count = self.visible.len() + usize::from(spinner);
        let view = cx.entity();
        let list: AnyElement = match &self.error {
            Some(error) => div()
                .p(px(16.))
                .text_size(px(12.))
                .text_color(hsla(p.danger))
                .child(error.clone())
                .into_any_element(),
            None if show_empty => {
                let filtered = !self.filter.read(cx).value().trim().is_empty();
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
                            .child(if filtered {
                                "No commits match this filter"
                            } else {
                                "No commits yet"
                            }),
                    )
                    .when(filtered, |d| {
                        d.child(
                            div()
                                .id("history-empty-clear-filter")
                                .flex()
                                .items_center()
                                .h(px(24.))
                                .px(px(10.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(hsla(p.hairline_strong))
                                .text_size(px(11.5))
                                .text_color(hsla(p.text))
                                .cursor_pointer()
                                .hover(|s| s.bg(hsla(p.hover)))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.set_filter_text(String::new(), window, cx);
                                }))
                                .child("Clear Filter"),
                        )
                    })
                    .into_any_element()
            }
            None => uniform_list("history", count, move |range, _, cx| {
                view.update(cx, |view, cx| {
                    // The last rows are on screen: read the next page.
                    if range.end + ROWS_AHEAD >= view.visible.len()
                        && !view.loading
                        && !view.exhausted
                    {
                        let this = cx.entity();
                        cx.defer(move |cx| this.update(cx, |view, cx| view.load_page(cx)));
                    }
                    range
                        .map(|row| match view.visible.get(row) {
                            Some(&index) => view.row(index, lanes, focused, cx).into_any_element(),
                            None => div()
                                .h(px(ROW_HEIGHT))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Spinner::new()
                                        .with_size(px(12.))
                                        .color(hsla(view.palette.text_tertiary)),
                                )
                                .into_any_element(),
                        })
                        .collect::<Vec<_>>()
                })
            })
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element(),
        };
        let list = if self.error.is_some() || show_empty {
            list
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(list)
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        div()
            .id("history-view")
            .key_context("History")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.content))
            .on_drag_move(cx.listener(Self::drag_divider))
            // The graph (with its header) gets the height you last gave it,
            // or 40%; a shorter window takes it from the graph down to 120.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .map(|d| match self.graph_height {
                        Some(height) => d.h(px(height)),
                        None => d.h(gpui_kit::relative(0.4)),
                    })
                    .min_h(px(GRAPH_MIN_HEIGHT))
                    .child(self.header(window, cx))
                    .children(self.compare_banner(cx))
                    .child(list),
            )
            .child(self.divider(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(CHANGES_MIN_HEIGHT))
                    .child(self.details_bar(cx))
                    .child(div().flex_1().min_h_0().child(self.review.clone())),
            )
    }
}

/// The divider between the graph and the changes being dragged.
struct GraphDivider;

/// A drag that draws nothing under the pointer.
struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const GRAPH_MIN_HEIGHT: f32 = 120.;
const CHANGES_MIN_HEIGHT: f32 = 160.;
const DIVIDER_GRIP: f32 = 7.;

impl HistoryView {
    /// The hairline under the graph, with a deferred 7px grab band (Swift's
    /// split view divider): drag to resize, double-click for 40% again;
    /// 2px accent indicator while hovered or dragged.
    fn divider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let dragging = self.dragging_divider;
        let view = cx.entity().downgrade();
        let line = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(DIVIDER_GRIP / 2. - 1.))
            .h(px(2.))
            .bg(hsla(p.accent.opacity(0.8)))
            .when(!dragging, |d| {
                d.invisible()
                    .group_hover("history-divider", |s| s.visible())
            });
        div()
            .relative()
            .flex_none()
            .h(px(1.))
            .bg(hsla(p.hairline))
            .child(
                gpui_kit::deferred(
                    div()
                        .id("history-divider")
                        .group("history-divider")
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(-(DIVIDER_GRIP - 1.) / 2.))
                        .h(px(DIVIDER_GRIP))
                        .cursor_row_resize()
                        .on_drag(GraphDivider, move |_, _, _, cx| {
                            let _ = view.update(cx, |v, cx| {
                                v.dragging_divider = true;
                                cx.notify();
                            });
                            let release_view = view.clone();
                            cx.new(move |cx| {
                                cx.on_release(move |_: &mut NoPreview, cx| {
                                    let _ = release_view.update(cx, |v, cx| {
                                        v.dragging_divider = false;
                                        cx.notify();
                                    });
                                })
                                .detach();
                                NoPreview
                            })
                        })
                        .on_click(cx.listener(|view, event: &gpui_kit::ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                view.graph_height = None;
                                view.save_graph_height(cx);
                                cx.notify();
                            }
                        }))
                        .child(line),
                )
                .with_priority(1),
            )
    }

    fn drag_divider(
        &mut self,
        event: &gpui_kit::DragMoveEvent<GraphDivider>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total = f32::from(event.bounds.size.height);
        let wanted = f32::from(event.event.position.y - event.bounds.top());
        let height = wanted
            .min(total - CHANGES_MIN_HEIGHT)
            .max(GRAPH_MIN_HEIGHT)
            .round();
        if self.graph_height != Some(height) {
            self.graph_height = Some(height);
            self.save_graph_height(cx);
            cx.notify();
        }
    }

    /// Remember the height once the dragging stops.
    fn save_graph_height(&mut self, cx: &mut Context<Self>) {
        let height = self.graph_height;
        self._save_graph_height = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let path = graph_height_path();
            let _ = match height {
                Some(height) => std::fs::write(path, format!("{height}\n")),
                None => std::fs::remove_file(path),
            };
        }));
    }
}

/// Where the graph's height is kept (the Swift app keeps it in its
/// defaults; here, a file in the data directory), for every History.
fn graph_height_path() -> std::path::PathBuf {
    impulse_kit::paths::data_dir(cfg!(debug_assertions)).join("history-graph-height")
}

fn load_graph_height() -> Option<f32> {
    std::fs::read_to_string(graph_height_path())
        .ok()?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|height| height.is_finite() && *height >= GRAPH_MIN_HEIGHT)
}

impl gpui_kit::Focusable for HistoryView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Distinct lane hues from the active theme: deduplicates when `accent`
/// shares a hue with `info` (GitHub Light) or `warning` (Harbor), pulling in
/// `theme.cyan` and `p.attention` so every theme gets at least 6 distinct lanes.
fn build_lane_colors(theme: &ResolvedTheme, p: &ChromePalette) -> Vec<KitRgba> {
    let candidates = [
        p.accent,
        p.success,
        p.warning,
        p.info,
        p.working,
        p.danger,
        KitRgba::from_hex(&theme.cyan),
        p.attention,
    ];
    let mut colors = Vec::with_capacity(candidates.len());
    for color in candidates {
        if !colors.contains(&color) {
            colors.push(color);
        }
    }
    colors
}

/// Order two commit SHAs chronologically as `(older, newer)` from their
/// positions in a newest-first list (larger index = older).
pub(super) fn order_commit_range(
    sha_a: &str,
    pos_a: Option<usize>,
    sha_b: &str,
    pos_b: Option<usize>,
) -> (String, String) {
    if pos_a.unwrap_or(0) > pos_b.unwrap_or(0) {
        (sha_a.to_string(), sha_b.to_string())
    } else {
        (sha_b.to_string(), sha_a.to_string())
    }
}

#[cfg(test)]
mod compare_tests {
    use super::*;

    #[test]
    fn orders_older_commit_first_from_newest_first_indices() {
        // Index 5 is older than index 1 in newest-first history.
        assert_eq!(
            order_commit_range("older", Some(5), "newer", Some(1)),
            ("older".into(), "newer".into())
        );
        assert_eq!(
            order_commit_range("newer", Some(1), "older", Some(5)),
            ("older".into(), "newer".into())
        );
    }

    #[test]
    fn all_builtin_themes_have_distinct_lane_colors() {
        for name in impulse_kit::theme::builtin_theme_names() {
            let theme = impulse_kit::theme::builtin_theme(name).unwrap();
            let palette = ChromePalette::new(&theme, false);
            let colors = build_lane_colors(&theme, &palette);
            assert!(
                colors.len() >= 6,
                "{name}: expected at least 6 distinct lane colors, got {}",
                colors.len()
            );
            for (i, a) in colors.iter().enumerate() {
                for b in &colors[i + 1..] {
                    assert_ne!(a, b, "{name}: duplicate lane color {a:?}");
                }
            }
        }
    }
}
