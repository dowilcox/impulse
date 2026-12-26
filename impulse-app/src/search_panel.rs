//! The sidebar's project search (the Swift `SidebarSearchBar` and
//! `SearchResultsList`): a field searching file contents as you type
//! (Return searches at once), Match Case, Whole Word, Regex, collapsible
//! Include/Exclude file globs, file-grouped virtualized results with match
//! highlights, selective dismissal, keyboard navigation, and Replace All
//! with Undo.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    actions, div, prelude::*, px, uniform_list, App, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, FontWeight, KeyBinding, Role, ScrollStrategy, SharedString, StyledText,
    Subscription, Task, TextRun, UniformListScrollHandle, Window,
};
use impulse_git::search::{parse_globs, validate_search, SearchOptions, SearchResult, StopOnDrop};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::project_replace::{CompiledQuery, ReplaceOptions, Segment};

use crate::workbench_chrome::{hsla, icon, tooltip};

actions!(
    search_panel,
    [MoveDown, MoveUp, ExpandOrOpen, Collapse, Confirm, Escape]
);

/// Key bindings for moving between the search inputs and the grouped result list.
pub fn bind_keys(cx: &mut App) {
    let query_ctx = Some("SearchPanelQuery > Input");
    cx.bind_keys([KeyBinding::new("down", MoveDown, query_ctx)]);
    let panel_input_ctx = Some("SearchPanel > Input");
    cx.bind_keys([KeyBinding::new("escape", Escape, panel_input_ctx)]);
    let list_ctx = Some("SearchPanelList");
    cx.bind_keys([
        KeyBinding::new("down", MoveDown, list_ctx),
        KeyBinding::new("up", MoveUp, list_ctx),
        KeyBinding::new("left", Collapse, list_ctx),
        KeyBinding::new("right", ExpandOrOpen, list_ctx),
        KeyBinding::new("enter", Confirm, list_ctx),
        KeyBinding::new("escape", Escape, list_ctx),
    ]);
}

/// How many results the list shows (the Swift content search limit).
const LIMIT: usize = 500;

/// Compact height shared by file header rows and match rows in `uniform_list`.
const ROW_HEIGHT: f32 = 24.;

fn tabular_figures() -> gpui_kit::FontFeatures {
    static FEATURES: std::sync::OnceLock<gpui_kit::FontFeatures> = std::sync::OnceLock::new();
    FEATURES
        .get_or_init(|| gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

fn header_scope_badge(all_workspaces: bool, workspace_label: &str, scope_count: usize) -> String {
    if all_workspaces {
        if scope_count == 1 {
            "1 workspace".to_string()
        } else {
            format!("{scope_count} workspaces")
        }
    } else {
        workspace_label.to_string()
    }
}

/// A workspace root registered for multi-workspace search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceRoot {
    pub name: String,
    pub raw: String,
    pub canonical: String,
}

/// Normalize, canonicalize, and deduplicate workspace roots (preserving order).
pub(crate) fn normalize_workspace_roots(roots: Vec<(String, PathBuf)>) -> Vec<WorkspaceRoot> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (name, path) in roots {
        let raw = path.to_string_lossy().into_owned();
        if raw.is_empty() {
            continue;
        }
        let canonical = std::fs::canonicalize(&path)
            .ok()
            .and_then(|p| p.to_str().map(ToString::to_string))
            .unwrap_or_else(|| raw.clone());
        if seen.insert(canonical.clone()) {
            out.push(WorkspaceRoot {
                name,
                raw,
                canonical,
            });
        }
    }
    out
}

/// Resolve which directories should be searched for the current scope mode.
pub(crate) fn resolve_search_targets(
    all_workspaces: bool,
    active_root: &str,
    scope_roots: &[WorkspaceRoot],
) -> Vec<String> {
    if all_workspaces && !scope_roots.is_empty() {
        scope_roots.iter().map(|r| r.raw.clone()).collect()
    } else if !active_root.is_empty() {
        vec![active_root.to_string()]
    } else {
        Vec::new()
    }
}

fn strip_root_parent(full_path: &str, root: &str) -> Option<String> {
    if root.is_empty() {
        return None;
    }
    let rel = Path::new(full_path).strip_prefix(Path::new(root)).ok()?;
    let parent = rel.parent().and_then(Path::to_str).unwrap_or("");
    Some(parent.to_string())
}

/// Determine the workspace badge (in `All workspaces` mode) and relative parent
/// directory for a matched file path.
pub(crate) fn workspace_and_relative_dir(
    full_path: &str,
    all_workspaces: bool,
    active_root: &str,
    active_canonical: &str,
    scope_roots: &[WorkspaceRoot],
) -> (Option<String>, String) {
    if all_workspaces {
        // Longest prefix wins so nested worktrees or sub-workspaces attribute
        // to the most specific open workspace.
        let best = scope_roots
            .iter()
            .filter_map(|root| {
                let (matched_len, dir) = strip_root_parent(full_path, &root.canonical)
                    .map(|dir| (root.canonical.len(), dir))
                    .or_else(|| {
                        strip_root_parent(full_path, &root.raw).map(|dir| (root.raw.len(), dir))
                    })?;
                Some((matched_len, root.name.clone(), dir))
            })
            .max_by_key(|(len, _, _)| *len);
        if let Some((_, ws_name, dir)) = best {
            return (Some(ws_name), dir);
        }
    }
    let dir = strip_root_parent(full_path, active_canonical)
        .or_else(|| strip_root_parent(full_path, active_root))
        .unwrap_or_else(|| {
            Path::new(full_path)
                .parent()
                .and_then(Path::to_str)
                .unwrap_or("")
                .to_string()
        });
    (None, dir)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TreeRow {
    File {
        path: String,
        name: String,
        workspace: Option<String>,
        dir: String,
        count: usize,
        collapsed: bool,
    },
    Match {
        path: String,
        line_number: Option<u32>,
        column_start: Option<u32>,
        line_content: String,
    },
}

/// Build the flattened file-grouped tree rows, deduplicating identical match
/// locations (e.g. when searching overlapping workspace roots) and applying
/// collapse and dismissal filters.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_tree_rows(
    results: &[SearchResult],
    collapsed_files: &HashSet<String>,
    dismissed_files: &HashSet<String>,
    dismissed_matches: &HashSet<(String, u32, u32)>,
    all_workspaces: bool,
    active_root: &str,
    active_canonical: &str,
    scope_roots: &[WorkspaceRoot],
) -> (Vec<TreeRow>, usize, usize) {
    let mut groups: Vec<(String, String, Vec<&SearchResult>)> = Vec::new();
    let mut by_path: HashMap<&str, usize> = HashMap::new();
    let mut seen_matches: HashSet<(&str, Option<u32>, Option<u32>)> = HashSet::new();

    for result in results {
        if dismissed_files.contains(&result.path) {
            continue;
        }
        if !dismissed_matches.is_empty() {
            if let (Some(line), Some(col)) = (result.line_number, result.column_start) {
                if dismissed_matches.contains(&(result.path.clone(), line, col)) {
                    continue;
                }
            }
        }
        if !seen_matches.insert((
            result.path.as_str(),
            result.line_number,
            result.column_start,
        )) {
            continue;
        }
        if let Some(&idx) = by_path.get(result.path.as_str()) {
            groups[idx].2.push(result);
        } else {
            let idx = groups.len();
            by_path.insert(result.path.as_str(), idx);
            groups.push((result.path.clone(), result.name.clone(), vec![result]));
        }
    }

    let mut rows = Vec::new();
    let mut visible_matches = 0;
    let visible_files = groups.len();
    for (path, name, matches) in groups {
        let collapsed = collapsed_files.contains(&path);
        let (workspace, dir) = workspace_and_relative_dir(
            &path,
            all_workspaces,
            active_root,
            active_canonical,
            scope_roots,
        );
        let count = matches.len();
        visible_matches += count;
        rows.push(TreeRow::File {
            path: path.clone(),
            name,
            workspace,
            dir,
            count,
            collapsed,
        });
        if !collapsed {
            for m in matches {
                rows.push(TreeRow::Match {
                    path: m.path.clone(),
                    line_number: m.line_number,
                    column_start: m.column_start,
                    line_content: m
                        .line_content
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    }
    (rows, visible_files, visible_matches)
}

pub enum SearchPanelEvent {
    Open(PathBuf, Option<u32>),
    /// Close Search: back to the file tree.
    Close,
    ReplaceAll {
        query: String,
        replacement: String,
        options: ReplaceOptions,
        files: BTreeSet<PathBuf>,
        excluded_matches: HashMap<PathBuf, HashSet<(u32, u32)>>,
    },
}

/// A search of a folder's files going on in the background, its results
/// taken as they come.
pub(crate) struct SearchResults(async_channel::Receiver<Vec<SearchResult>>);

impl SearchResults {
    /// Start one; it ends once the guard that comes with it is dropped.
    pub(crate) fn start(
        root: String,
        query: String,
        limit: usize,
        case_sensitive: bool,
        cx: &gpui_kit::AsyncApp,
    ) -> (Self, StopOnDrop) {
        let options = SearchOptions {
            case_sensitive,
            ..Default::default()
        };
        Self::start_with_options(root, query, limit, options, cx)
    }

    /// Start a content search with full `SearchOptions`.
    pub(crate) fn start_with_options(
        root: String,
        query: String,
        limit: usize,
        options: SearchOptions,
        cx: &gpui_kit::AsyncApp,
    ) -> (Self, StopOnDrop) {
        Self::start_multi_with_options(vec![root], query, limit, options, cx)
    }

    /// Start a content search across one or more workspace roots, stopping
    /// once `limit` results are sent or the guard is dropped.
    pub(crate) fn start_multi_with_options(
        roots: Vec<String>,
        query: String,
        limit: usize,
        options: SearchOptions,
        cx: &gpui_kit::AsyncApp,
    ) -> (Self, StopOnDrop) {
        let guard = StopOnDrop::default();
        let stop = guard.0.clone();
        let (sender, receiver) = async_channel::unbounded();
        cx.background_executor()
            .spawn(async move {
                let mut remaining = limit;
                for root in roots {
                    if stop.is_stopped() || remaining == 0 {
                        break;
                    }
                    let mut root_sent = 0usize;
                    let _ = impulse_git::search::search_contents_until_with_options(
                        &root,
                        &query,
                        remaining,
                        &options,
                        &stop,
                        &mut |results| {
                            root_sent += results.len();
                            let _ = sender.try_send(results);
                        },
                    );
                    remaining = remaining.saturating_sub(root_sent);
                }
            })
            .detach();
        (Self(receiver), guard)
    }

    /// What was found since the last time, waiting for some; `None` once
    /// the search is over.
    pub(crate) async fn next(&self) -> Option<Vec<SearchResult>> {
        let mut results = self.0.recv().await.ok()?;
        while let Ok(mut more) = self.0.try_recv() {
            results.append(&mut more);
        }
        Some(results)
    }
}

pub struct SearchPanel {
    pub root: String,
    canonical_root: String,
    active_workspace_name: Option<String>,
    all_roots: Vec<(String, PathBuf)>,
    scope_roots: Vec<WorkspaceRoot>,
    pub all_workspaces: bool,
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    include_globs: Entity<InputState>,
    exclude_globs: Entity<InputState>,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    filters_visible: bool,
    replace_visible: bool,
    regex_error: Option<String>,
    pub results: Vec<SearchResult>,
    collapsed_files: HashSet<String>,
    dismissed_files: HashSet<String>,
    dismissed_matches: HashSet<(String, u32, u32)>,
    rows: Vec<TreeRow>,
    visible_files: usize,
    visible_matches: usize,
    selected: Option<usize>,
    list_focus: FocusHandle,
    searching: bool,
    searched: String,
    searched_options: ReplaceOptions,
    compiled_query: Option<CompiledQuery>,
    scroll: UniformListScrollHandle,
    palette: ChromePalette,
    _search: Option<Task<()>>,
    _canonicalize: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SearchPanelEvent> for SearchPanel {}

impl SearchPanel {
    pub fn new(palette: ChromePalette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search project…"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with…"));
        let include_globs =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. *.rs, src/**"));
        let exclude_globs =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. tests/**, *.lock"));
        let list_focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_focus(&list_focus, window, |_, _, cx| cx.notify()),
            cx.on_blur(&list_focus, window, |_, _, cx| cx.notify()),
            cx.subscribe(&query, |panel, _, event: &InputEvent, cx| match event {
                InputEvent::Change => panel.schedule(Duration::from_millis(250), cx),
                InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
            }),
            cx.subscribe(
                &replacement,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
                    InputEvent::PressEnter { .. } => panel.replace_all(cx),
                },
            ),
            cx.subscribe(
                &include_globs,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => panel.schedule(Duration::from_millis(300), cx),
                    InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            ),
            cx.subscribe(
                &exclude_globs,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => panel.schedule(Duration::from_millis(300), cx),
                    InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            ),
        ];
        SearchPanel {
            root: String::new(),
            canonical_root: String::new(),
            active_workspace_name: None,
            all_roots: Vec::new(),
            scope_roots: Vec::new(),
            all_workspaces: false,
            query,
            replacement,
            include_globs,
            exclude_globs,
            case_sensitive: false,
            whole_word: false,
            regex: false,
            filters_visible: false,
            replace_visible: false,
            regex_error: None,
            results: Vec::new(),
            collapsed_files: HashSet::new(),
            dismissed_files: HashSet::new(),
            dismissed_matches: HashSet::new(),
            rows: Vec::new(),
            visible_files: 0,
            visible_matches: 0,
            selected: None,
            list_focus,
            searching: false,
            searched: String::new(),
            searched_options: ReplaceOptions::default(),
            compiled_query: None,
            scroll: UniformListScrollHandle::new(),
            palette,
            _search: None,
            _canonicalize: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub(crate) fn active_workspace_name(&self) -> Option<&str> {
        self.active_workspace_name.as_deref()
    }

    pub(crate) fn all_roots(&self) -> &[(String, PathBuf)] {
        &self.all_roots
    }

    pub fn set_palette(&mut self, palette: ChromePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    /// Search this folder from now on (the active workspace's). Resolves
    /// `canonical_root` off the UI thread to avoid blocking on slow mounts.
    pub fn set_root(&mut self, root: String, cx: &mut Context<Self>) {
        if root != self.root {
            self.canonical_root = root.clone();
            self.root = root.clone();
            if !root.is_empty() && !impulse_kit::automount::reached(Path::new(&root)) {
                let target = root.clone();
                let task = cx.background_executor().spawn(async move {
                    std::fs::canonicalize(&target)
                        .ok()
                        .and_then(|p| p.to_str().map(ToString::to_string))
                        .unwrap_or(target)
                });
                cx.spawn(async move |this, cx| {
                    let canonical = task.await;
                    let _ = this.update(cx, |panel, cx| {
                        if panel.root == root && panel.canonical_root != canonical {
                            panel.canonical_root = canonical;
                            panel.rebuild_rows();
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            if self.all_workspaces {
                cx.notify();
            } else {
                self.schedule(Duration::ZERO, cx);
            }
        }
    }

    /// Provide all open folder workspace roots `(name, path)` for the
    /// `All workspaces` scope toggle. Canonicalizes paths off the UI thread.
    pub(crate) fn set_all_roots(&mut self, roots: Vec<(String, PathBuf)>, cx: &mut Context<Self>) {
        if roots == self.all_roots {
            return;
        }
        // Populate immediate un-canonicalized roots so searches can start right
        // away, then refine canonical paths on the background executor.
        let mut immediate = Vec::with_capacity(roots.len());
        let mut seen = HashSet::new();
        for (name, path) in &roots {
            let raw = path.to_string_lossy().into_owned();
            if !raw.is_empty() && seen.insert(raw.clone()) {
                immediate.push(WorkspaceRoot {
                    name: name.clone(),
                    canonical: raw.clone(),
                    raw,
                });
            }
        }
        self.scope_roots = immediate;
        self.all_roots = roots.clone();
        let bg_roots = roots.clone();
        self._canonicalize = Some(cx.spawn(async move |this, cx| {
            let normalized = cx
                .background_executor()
                .spawn(async move {
                    let safe: Vec<(String, PathBuf)> = bg_roots
                        .into_iter()
                        .filter(|(_, p)| !impulse_kit::automount::reached(p))
                        .collect();
                    normalize_workspace_roots(safe)
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.all_roots == roots && panel.scope_roots != normalized {
                    panel.scope_roots = normalized;
                    panel.rebuild_rows();
                    cx.notify();
                }
            });
        }));
        if self.all_workspaces && !self.query_is_empty(cx) {
            self.schedule(Duration::ZERO, cx);
        } else {
            cx.notify();
        }
    }

    /// Update the active workspace's display name shown in the header badge.
    pub(crate) fn set_active_workspace_name(&mut self, name: String, cx: &mut Context<Self>) {
        if self.active_workspace_name.as_deref() != Some(name.as_str()) {
            self.active_workspace_name = Some(name);
            cx.notify();
        }
    }

    fn active_workspace_label(&self) -> String {
        if let Some(name) = self
            .active_workspace_name
            .as_ref()
            .filter(|n| !n.is_empty())
        {
            return name.clone();
        }
        if let Some(found) = self
            .scope_roots
            .iter()
            .find(|r| r.canonical == self.canonical_root || r.raw == self.root)
        {
            return found.name.clone();
        }
        Path::new(&self.root)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Workspace".to_string())
    }

    /// Search for `text` now (the snapshot's `search=` action).
    #[cfg(debug_assertions)]
    pub fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx)
        });
        self.schedule(Duration::ZERO, cx);
    }

    /// Configure search toggles and glob filters (for snapshot verification).
    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    pub fn configure_search(
        &mut self,
        case_sensitive: bool,
        whole_word: bool,
        regex: bool,
        show_filters: bool,
        include: &str,
        exclude: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.case_sensitive = case_sensitive;
        self.whole_word = whole_word;
        self.regex = regex;
        self.filters_visible = show_filters;
        self.include_globs.update(cx, |input, cx| {
            input.set_value(include.to_string(), window, cx)
        });
        self.exclude_globs.update(cx, |input, cx| {
            input.set_value(exclude.to_string(), window, cx)
        });
        self.schedule(Duration::ZERO, cx);
    }

    /// Replace `query` with `replacement`, shown and searched now (the
    /// snapshot's `replace=`).
    #[cfg(debug_assertions)]
    pub fn replace_for(
        &mut self,
        query: &str,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_visible = true;
        self.replacement.update(cx, |input, cx| {
            input.set_value(replacement.to_string(), window, cx)
        });
        self.search_for(query, window, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| q.focus(window, cx));
    }

    /// Any field or the result list in Search has the keyboard.
    pub fn is_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.list_focus.is_focused(window)
            || self
                .query
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self
                .replacement
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self
                .include_globs
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self
                .exclude_globs
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
    }

    fn query_text(&self, cx: &gpui_kit::App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// Nothing typed yet: the sidebar shows the file tree under the field.
    pub fn query_is_empty(&self, cx: &gpui_kit::App) -> bool {
        self.query.read(cx).value().trim().is_empty()
    }

    fn current_search_options(&self, cx: &gpui_kit::App) -> SearchOptions {
        SearchOptions {
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            regex: self.regex,
            include_globs: parse_globs(self.include_globs.read(cx).value().as_ref()),
            exclude_globs: parse_globs(self.exclude_globs.read(cx).value().as_ref()),
        }
    }

    fn is_match_dismissed(&self, r: &SearchResult) -> bool {
        if self.dismissed_files.contains(&r.path) {
            return true;
        }
        if let (Some(line), Some(col)) = (r.line_number, r.column_start) {
            self.dismissed_matches
                .contains(&(r.path.clone(), line, col))
        } else {
            false
        }
    }

    /// Rebuild the flattened file-grouped tree from `self.results`,
    /// `collapsed_files`, and dismissals.
    fn rebuild_rows(&mut self) {
        let (rows, visible_files, visible_matches) = build_tree_rows(
            &self.results,
            &self.collapsed_files,
            &self.dismissed_files,
            &self.dismissed_matches,
            self.all_workspaces,
            &self.root,
            &self.canonical_root,
            &self.scope_roots,
        );
        self.rows = rows;
        self.visible_files = visible_files;
        self.visible_matches = visible_matches;
        if self.rows.is_empty() {
            self.selected = None;
        } else if let Some(sel) = self.selected {
            self.selected = Some(sel.min(self.rows.len() - 1));
        }
    }

    fn toggle_file_collapsed(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.collapsed_files.remove(path) {
            self.collapsed_files.insert(path.to_string());
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn dismiss_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.dismissed_files.insert(path);
        self.rebuild_rows();
        cx.notify();
    }

    fn dismiss_match(&mut self, path: String, line: u32, col: u32, cx: &mut Context<Self>) {
        self.dismissed_matches.insert((path, line, col));
        self.rebuild_rows();
        cx.notify();
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.case_sensitive = false;
        self.whole_word = false;
        self.regex = false;
        self.include_globs
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.exclude_globs
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dismissed_files.clear();
        self.dismissed_matches.clear();
        self.schedule(Duration::ZERO, cx);
    }

    /// Search again after `delay` (typing coalesces).
    pub fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.query_text(cx);
        let targets = resolve_search_targets(self.all_workspaces, &self.root, &self.scope_roots);
        if query.trim().is_empty() || targets.is_empty() {
            self.results.clear();
            self.rows.clear();
            self.visible_files = 0;
            self.visible_matches = 0;
            self.selected = None;
            self.collapsed_files.clear();
            self.dismissed_files.clear();
            self.dismissed_matches.clear();
            self.regex_error = None;
            self.searching = false;
            self.searched.clear();
            self.compiled_query = None;
            self._search = None;
            cx.notify();
            return;
        }
        let options = self.current_search_options(cx);
        if let Err(err) = validate_search(&query, &options) {
            self.regex_error = Some(err);
            self.searching = false;
            self._search = None;
            cx.notify();
            return;
        }
        self.regex_error = None;
        let replace_opts = ReplaceOptions {
            case_sensitive: options.case_sensitive,
            whole_word: options.whole_word,
            regex: options.regex,
        };
        let compiled = CompiledQuery::new(&query, &replace_opts).ok();
        self.searching = true;
        cx.notify();
        self._search = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // The last search's results stay until this one has some. Typing
            // on drops this task, and the search with it.
            let (found, _search) =
                SearchResults::start_multi_with_options(targets, query.clone(), LIMIT, options, cx);
            let mut first = true;
            while let Some(mut results) = found.next().await {
                let updated = this.update(cx, |panel, cx| {
                    if std::mem::take(&mut first) {
                        panel.results.clear();
                        panel.collapsed_files.clear();
                        panel.dismissed_files.clear();
                        panel.dismissed_matches.clear();
                        panel.selected = None;
                        panel.searched = query.clone();
                        panel.searched_options = replace_opts;
                        panel.compiled_query = compiled.clone();
                        panel.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    panel.results.append(&mut results);
                    panel.rebuild_rows();
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |panel, cx| {
                if first {
                    panel.results.clear();
                    panel.collapsed_files.clear();
                    panel.dismissed_files.clear();
                    panel.dismissed_matches.clear();
                    panel.selected = None;
                    panel.rebuild_rows();
                }
                panel.searching = false;
                panel.searched = query;
                panel.searched_options = replace_opts;
                panel.compiled_query = compiled;
                cx.notify();
            });
        }));
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let query = self.query_text(cx);
        if self.searching || self.regex_error.is_some() || query.is_empty() {
            return;
        }
        let mut files: BTreeSet<PathBuf> = BTreeSet::new();
        let mut excluded_matches: HashMap<PathBuf, HashSet<(u32, u32)>> = HashMap::new();
        for r in &self.results {
            if r.match_type != "content" || self.is_match_dismissed(r) {
                continue;
            }
            files.insert(PathBuf::from(&r.path));
        }
        if files.is_empty() {
            return;
        }
        for (path, line, col) in &self.dismissed_matches {
            let pb = PathBuf::from(path);
            if files.contains(&pb) {
                excluded_matches
                    .entry(pb)
                    .or_default()
                    .insert((*line, *col));
            }
        }
        cx.emit(SearchPanelEvent::ReplaceAll {
            query,
            replacement: self.replacement.read(cx).value().to_string(),
            options: self.searched_options,
            files,
            excluded_matches,
        });
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        if !self.list_focus.is_focused(window) {
            let idx = self.selected.unwrap_or(0).min(self.rows.len() - 1);
            self.selected = Some(idx);
            window.focus(&self.list_focus, cx);
            self.scroll.scroll_to_item(idx, ScrollStrategy::Nearest);
            cx.notify();
            return;
        }
        let next = match self.selected {
            Some(i) => (i + 1).min(self.rows.len() - 1),
            None => 0,
        };
        self.selected = Some(next);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            self.focus(window, cx);
            return;
        }
        match self.selected {
            Some(0) | None => {
                self.selected = None;
                self.focus(window, cx);
                cx.notify();
            }
            Some(i) => {
                let prev = i - 1;
                self.selected = Some(prev);
                self.scroll.scroll_to_item(prev, ScrollStrategy::Nearest);
                cx.notify();
            }
        }
    }

    fn on_collapse(&mut self, _: &Collapse, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.selected else { return };
        let Some(row) = self.rows.get(idx).cloned() else {
            return;
        };
        match row {
            TreeRow::File {
                path, collapsed, ..
            } => {
                if !collapsed {
                    self.collapsed_files.insert(path);
                    self.rebuild_rows();
                    cx.notify();
                }
            }
            TreeRow::Match { path, .. } => {
                if let Some(parent) = self
                    .rows
                    .iter()
                    .position(|r| matches!(r, TreeRow::File { path: p, .. } if p == &path))
                {
                    self.selected = Some(parent);
                    self.scroll.scroll_to_item(parent, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
        }
    }

    fn on_expand_or_open(
        &mut self,
        _: &ExpandOrOpen,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.selected else { return };
        let Some(row) = self.rows.get(idx).cloned() else {
            return;
        };
        match row {
            TreeRow::File {
                path, collapsed, ..
            } => {
                if collapsed {
                    self.collapsed_files.remove(&path);
                    self.rebuild_rows();
                    cx.notify();
                } else if idx + 1 < self.rows.len()
                    && matches!(self.rows[idx + 1], TreeRow::Match { .. })
                {
                    self.selected = Some(idx + 1);
                    self.scroll.scroll_to_item(idx + 1, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            TreeRow::Match {
                path, line_number, ..
            } => {
                cx.emit(SearchPanelEvent::Open(PathBuf::from(path), line_number));
            }
        }
    }

    fn on_confirm(&mut self, _: &Confirm, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.selected else { return };
        let Some(row) = self.rows.get(idx).cloned() else {
            return;
        };
        match row {
            TreeRow::File { path, .. } => self.toggle_file_collapsed(&path, cx),
            TreeRow::Match {
                path, line_number, ..
            } => cx.emit(SearchPanelEvent::Open(PathBuf::from(path), line_number)),
        }
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.list_focus.is_focused(window) {
            self.selected = None;
            self.focus(window, cx);
            cx.notify();
        } else if self.query.read(cx).focus_handle(cx).is_focused(window)
            && !self.query.read(cx).value().is_empty()
        {
            self.query.update(cx, |q, cx| q.set_value("", window, cx));
            self.schedule(Duration::ZERO, cx);
        } else {
            cx.emit(SearchPanelEvent::Close);
        }
    }

    /// Highlight matched text spans in `p.accent` when Replace is hidden.
    fn highlighted(&self, line: &str) -> StyledText {
        let p = &self.palette;
        let secondary = p.text_secondary;
        let mut font = gpui_kit::font("JetBrains Mono");
        font.features = gpui_kit::FontFeatures::disable_ligatures();
        let ranges = self
            .compiled_query
            .as_ref()
            .map(|q| q.match_ranges(line))
            .unwrap_or_default();
        if ranges.is_empty() {
            return StyledText::new(line.to_string()).with_runs(vec![TextRun {
                len: line.len(),
                font,
                color: hsla(secondary),
                background_color: None,
                underline: None,
                strikethrough: None,
            }]);
        }
        let mut runs = Vec::new();
        let mut cursor = 0;
        let highlight_bg = hsla(p.accent.opacity(0.20));
        for (start, end) in ranges {
            if start > cursor {
                runs.push(TextRun {
                    len: start - cursor,
                    font: font.clone(),
                    color: hsla(secondary),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            if end > start {
                let mut bold = font.clone();
                bold.weight = FontWeight::MEDIUM;
                runs.push(TextRun {
                    len: end - start,
                    font: bold,
                    color: hsla(p.accent),
                    background_color: Some(highlight_bg),
                    underline: None,
                    strikethrough: None,
                });
            }
            cursor = end;
        }
        if cursor < line.len() {
            runs.push(TextRun {
                len: line.len() - cursor,
                font,
                color: hsla(secondary),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        StyledText::new(line.to_string()).with_runs(runs)
    }

    /// The line with each match struck through and the replacement after it.
    fn preview(&self, line: &str, replacement: &str) -> StyledText {
        let p = &self.palette;
        let secondary = p.text_secondary;
        let segments = self
            .compiled_query
            .as_ref()
            .map(|q| q.preview(line, replacement))
            .unwrap_or_else(|| vec![Segment::Same(line.to_string())]);
        let mut text = String::new();
        let mut runs = Vec::new();
        let mut font = gpui_kit::font("JetBrains Mono");
        // SF Mono in the Swift panel has no ligatures (`===` stays three).
        font.features = gpui_kit::FontFeatures::disable_ligatures();
        for segment in segments {
            let (part, color, strike) = match segment {
                Segment::Same(part) => (part, secondary, false),
                Segment::Removed(part) => (part, p.danger, true),
                Segment::Added(part) => (part, p.success, false),
            };
            text.push_str(&part);
            runs.push(TextRun {
                len: part.len(),
                font: font.clone(),
                color: hsla(color),
                background_color: None,
                underline: None,
                strikethrough: strike.then(|| gpui_kit::StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(hsla(color)),
                }),
            });
        }
        StyledText::new(text).with_runs(runs)
    }
}

impl SearchPanel {
    /// Row `index` of the file-grouped virtualized tree.
    fn row(
        &self,
        index: usize,
        replacement: Option<&str>,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let p = &self.palette;
        let secondary = p.text_secondary;
        let tertiary = p.text_tertiary;
        let is_selected = self.selected == Some(index);
        let row_bg = if is_selected {
            Some(if list_focused { p.selection } else { p.raised })
        } else {
            None
        };
        let row = self.rows.get(index)?;
        let group = SharedString::from(format!("search-row-{index}"));
        match row {
            TreeRow::File {
                path,
                name,
                workspace,
                dir,
                count,
                collapsed,
            } => {
                let toggle_path = path.clone();
                let dismiss_path = path.clone();
                let file_tip = path.clone();
                let el = div().w_full().h(px(ROW_HEIGHT)).px(px(4.)).child(
                    div()
                        .id(("search-file", index))
                        .role(Role::ListItem)
                        .aria_selected(is_selected)
                        .group(group.clone())
                        .w_full()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(6.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .cursor_pointer()
                        .tooltip(tooltip(file_tip))
                        .when_some(row_bg, |d, bg| d.bg(hsla(bg)))
                        .when(!is_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.selected = Some(index);
                            window.focus(&panel.list_focus, cx);
                            panel.toggle_file_collapsed(&toggle_path, cx);
                        }))
                        .child(icon(
                            if *collapsed {
                                "chevron-right"
                            } else {
                                "chevron-down"
                            },
                            metrics::ICON_SMALL,
                            secondary,
                        ))
                        .child(
                            div()
                                .flex_shrink(1.)
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(name.clone()),
                        )
                        .when_some(workspace.clone(), |d, ws_name| {
                            d.child(
                                div()
                                    .flex_none()
                                    .max_w(px(90.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .px(px(4.))
                                    .rounded(px(metrics::RADIUS_SMALL))
                                    .bg(hsla(p.raised))
                                    .border_1()
                                    .border_color(hsla(p.hairline))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(hsla(secondary))
                                    .child(ws_name),
                            )
                        })
                        .when(!dir.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .text_color(hsla(tertiary))
                                    .child(dir.clone()),
                            )
                        })
                        .when(dir.is_empty(), |d| d.child(div().flex_1()))
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(9999.))
                                .bg(hsla(p.raised))
                                .font_features(tabular_figures())
                                .text_size(px(11.))
                                .text_color(hsla(secondary))
                                .child(count.to_string()),
                        )
                        .child(
                            div()
                                .id(("dismiss-file", index))
                                .role(Role::Button)
                                .aria_label("Dismiss file")
                                .flex_none()
                                .p(px(2.))
                                .rounded(px(3.))
                                .cursor_pointer()
                                .tooltip(tooltip("Dismiss file"))
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .hover(|s| s.bg(hsla(p.hover)))
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    cx.stop_propagation();
                                    panel.dismiss_file(dismiss_path.clone(), cx);
                                }))
                                .child(icon("x", 10., secondary)),
                        ),
                );
                Some(el.into_any_element())
            }
            TreeRow::Match {
                path,
                line_number,
                column_start,
                line_content,
            } => {
                let open_path = PathBuf::from(path);
                let line = *line_number;
                let dismiss_key = (
                    path.clone(),
                    line_number.unwrap_or(0),
                    column_start.unwrap_or(0),
                );
                let can_dismiss = line_number.is_some() && column_start.is_some();
                let match_tip = match line {
                    Some(l) if !line_content.is_empty() => format!("Line {l}: {line_content}"),
                    Some(l) => format!("{path}:{l}"),
                    None if !line_content.is_empty() => line_content.clone(),
                    None => path.clone(),
                };
                let el = div().w_full().h(px(ROW_HEIGHT)).px(px(4.)).child(
                    div()
                        .id(("search-match", index))
                        .role(Role::ListItem)
                        .aria_selected(is_selected)
                        .group(group.clone())
                        .w_full()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(18.))
                        .pr(px(6.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .cursor_pointer()
                        .tooltip(tooltip(match_tip))
                        .when_some(row_bg, |d, bg| d.bg(hsla(bg)))
                        .when(!is_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.selected = Some(index);
                            window.focus(&panel.list_focus, cx);
                            cx.emit(SearchPanelEvent::Open(open_path.clone(), line));
                        }))
                        .when_some(line, |d, line| {
                            d.child(
                                div()
                                    .flex_none()
                                    .min_w(px(26.))
                                    .text_right()
                                    .font_family("JetBrains Mono")
                                    .font_features(tabular_figures())
                                    .text_size(px(11.))
                                    .text_color(hsla(if is_selected {
                                        secondary
                                    } else {
                                        tertiary
                                    }))
                                    .child(line.to_string()),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family("JetBrains Mono")
                                .font_features(gpui_kit::FontFeatures::disable_ligatures())
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(hsla(secondary))
                                .child(match replacement {
                                    Some(replacement) => {
                                        self.preview(line_content, replacement).into_any_element()
                                    }
                                    None => self.highlighted(line_content).into_any_element(),
                                }),
                        )
                        .when(can_dismiss, |d| {
                            d.child(
                                div()
                                    .id(("dismiss-match", index))
                                    .role(Role::Button)
                                    .aria_label("Dismiss match")
                                    .flex_none()
                                    .p(px(2.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .tooltip(tooltip("Dismiss match"))
                                    .invisible()
                                    .group_hover(group, |s| s.visible())
                                    .hover(|s| s.bg(hsla(p.hover)))
                                    .on_click(cx.listener(move |panel, _, _, cx| {
                                        cx.stop_propagation();
                                        panel.dismiss_match(
                                            dismiss_key.0.clone(),
                                            dismiss_key.1,
                                            dismiss_key.2,
                                            cx,
                                        );
                                    }))
                                    .child(icon("x", 10., secondary)),
                            )
                        }),
                );
                Some(el.into_any_element())
            }
        }
    }
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let (secondary, tertiary) = (p.text_secondary, p.text_tertiary);
        let replacing = self.replace_visible;
        let has_globs = !self.include_globs.read(cx).value().trim().is_empty()
            || !self.exclude_globs.read(cx).value().trim().is_empty();
        let can_replace = !self.searching && self.regex_error.is_none() && self.visible_matches > 0;
        let query_focused = self
            .query
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let replace_focused = self
            .replacement
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let include_focused = self
            .include_globs
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let exclude_focused = self
            .exclude_globs
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let workspace_label = self.active_workspace_label();
        let all_ws = self.all_workspaces;
        let scope_count = self
            .scope_roots
            .len()
            .max(usize::from(!self.root.is_empty()));
        let header_badge = header_scope_badge(all_ws, &workspace_label, scope_count);
        let list_focused = self.list_focus.is_focused(window);
        let has_filters = has_globs
            || self.case_sensitive
            || self.whole_word
            || self.regex
            || !self.dismissed_files.is_empty()
            || !self.dismissed_matches.is_empty();
        let toggle_pill = |id: &'static str, help: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(help)
                .aria_selected(on)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .px(px(4.))
                .py(px(1.))
                .rounded(px(metrics::RADIUS_SMALL))
                .cursor_pointer()
                .tooltip(tooltip(help))
                .font_family("JetBrains Mono")
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .when(on, |d| d.bg(hsla(p.raised)).text_color(hsla(p.accent)))
                .when(!on, |d| {
                    d.text_color(hsla(tertiary))
                        .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                })
        };
        let empty = self.query_is_empty(cx);
        let at_limit = self.results.len() >= LIMIT;
        let summary_text: Option<String> = if empty || self.regex_error.is_some() {
            None
        } else if !self.rows.is_empty() {
            let count_label = if at_limit {
                format!("{}+ results (limit)", self.visible_matches)
            } else if self.visible_matches == 1 {
                "1 result".to_string()
            } else {
                format!("{} results", self.visible_matches)
            };
            Some(format!(
                "{count_label} in {} {}",
                self.visible_files,
                if self.visible_files == 1 {
                    "file"
                } else {
                    "files"
                }
            ))
        } else {
            None
        };
        let mut list = div().flex_1().min_h_0().into_any_element();
        if self.regex_error.is_some() {
            list = div().flex_1().min_h_0().into_any_element();
        } else if empty {
            list = div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .px(px(16.))
                .child(icon("search", 20., tertiary))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(secondary))
                        .child("Search across files"),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(tertiary))
                        .child("Type to search, or toggle Replace"),
                )
                .into_any_element();
        } else if self.searching && self.rows.is_empty() {
            list = div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .p(px(12.))
                .text_size(px(12.))
                .text_color(hsla(tertiary))
                .child(Spinner::new().with_size(px(13.)).color(hsla(tertiary)))
                .child("Searching…")
                .into_any_element();
        } else if self.rows.is_empty() && !self.searched.is_empty() {
            list = div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(16.))
                .child(icon("search", 20., tertiary))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(secondary))
                        .child("No results"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("search-empty-clear")
                                .role(Role::Button)
                                .aria_label("Clear search")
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
                                    panel.query.update(cx, |q, cx| q.set_value("", window, cx));
                                    panel.schedule(Duration::ZERO, cx);
                                }))
                                .child("Clear search"),
                        )
                        .when(has_filters, |d| {
                            d.child(
                                div()
                                    .id("search-empty-clear-filters")
                                    .role(Role::Button)
                                    .aria_label("Clear filters")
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
                                        panel.clear_filters(window, cx);
                                    }))
                                    .child("Clear filters"),
                            )
                        }),
                )
                .into_any_element();
        } else if !self.rows.is_empty() {
            // Only the rows on screen are built.
            list = div()
                .key_context("SearchPanelList")
                .track_focus(&self.list_focus)
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .py(px(4.))
                .child(
                    uniform_list(
                        "search-results",
                        self.rows.len(),
                        cx.processor(move |panel, range: std::ops::Range<usize>, _, cx| {
                            let replacement = panel
                                .replace_visible
                                .then(|| panel.replacement.read(cx).value().to_string());
                            range
                                .filter_map(|index| {
                                    panel.row(index, replacement.as_deref(), list_focused, cx)
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .flex_1(),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element();
        }
        div()
            .key_context("SearchPanel")
            .on_action(cx.listener(Self::on_move_down))
            .on_action(cx.listener(Self::on_move_up))
            .on_action(cx.listener(Self::on_collapse))
            .on_action(cx.listener(Self::on_expand_or_open))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_escape))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            // 1. Workspace-Scoped Search Header (DRAWER_HEADER_HEIGHT, 1px bottom hairline)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(metrics::DRAWER_HEADER_HEIGHT))
                    .px(px(10.))
                    .border_b_1()
                    .border_color(hsla(p.hairline))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(tertiary))
                            .child(crate::workbench_chrome::tracked("SEARCH")),
                    )
                    .child(
                        div()
                            .max_w(px(100.))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(metrics::RADIUS_SMALL))
                            .bg(hsla(p.raised))
                            .border_1()
                            .border_color(hsla(p.hairline))
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(hsla(secondary))
                            .child(header_badge),
                    )
                    .child(div().flex_1().min_w(px(4.)))
                    .child(
                        div()
                            .id("search-scope-all")
                            .role(Role::Button)
                            .aria_label("Search all open workspaces")
                            .aria_selected(all_ws)
                            .flex()
                            .flex_none()
                            .items_center()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(metrics::RADIUS_SMALL))
                            .cursor_pointer()
                            .tooltip(tooltip("Search across all open workspaces"))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_nowrap()
                            .when(all_ws, |d| {
                                d.bg(hsla(p.raised))
                                    .border_1()
                                    .border_color(hsla(p.accent.opacity(0.45)))
                                    .text_color(hsla(p.accent))
                            })
                            .when(!all_ws, |d| {
                                d.border_1()
                                    .border_color(gpui_kit::transparent_black())
                                    .text_color(hsla(tertiary))
                                    .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                            })
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.all_workspaces = !panel.all_workspaces;
                                if panel.query_is_empty(cx) {
                                    cx.notify();
                                } else {
                                    panel.schedule(Duration::ZERO, cx);
                                }
                            }))
                            .child("All workspaces"),
                    ),
            )
            // 2. Unified Search Input Box + Inline Toggle Pills + Summary Row
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(6.))
                    .p(px(8.))
                    .border_b_1()
                    .border_color(hsla(p.hairline))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(7.))
                            .py(px(3.))
                            .rounded(px(metrics::RADIUS))
                            .bg(hsla(p.chrome))
                            .border_1()
                            .border_color(hsla(if query_focused {
                                p.accent
                            } else {
                                p.hairline_strong
                            }))
                            .child(icon("search", metrics::ICON, tertiary))
                            .child(
                                div()
                                    .key_context("SearchPanelQuery")
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .text_color(hsla(p.text))
                                    .child(
                                        Input::new(&self.query).small().appearance(false).px_0(),
                                    ),
                            )
                            .when(!empty, |d| {
                                d.child(
                                    div()
                                        .id("clear-search")
                                        .role(Role::Button)
                                        .aria_label("Clear search")
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .p(px(2.))
                                        .rounded(px(metrics::RADIUS_SMALL))
                                        .cursor_pointer()
                                        .tooltip(tooltip("Clear search"))
                                        .hover(|s| s.bg(hsla(p.hover)))
                                        .on_click(cx.listener(|panel, _, window, cx| {
                                            panel
                                                .query
                                                .update(cx, |q, cx| q.set_value("", window, cx));
                                            panel.schedule(Duration::ZERO, cx);
                                        }))
                                        .child(icon("x", 11., tertiary)),
                                )
                            })
                            .child(
                                toggle_pill("match-case", "Match Case", self.case_sensitive)
                                    .child("Aa")
                                    .on_click(cx.listener(|panel, _, _, cx| {
                                        panel.case_sensitive = !panel.case_sensitive;
                                        panel.schedule(Duration::ZERO, cx);
                                    })),
                            )
                            .child(
                                toggle_pill("whole-word", "Match Whole Word", self.whole_word)
                                    .child("ab")
                                    .on_click(cx.listener(|panel, _, _, cx| {
                                        panel.whole_word = !panel.whole_word;
                                        panel.schedule(Duration::ZERO, cx);
                                    })),
                            )
                            .child(
                                toggle_pill("use-regex", "Use Regular Expression", self.regex)
                                    .child(".*")
                                    .on_click(cx.listener(|panel, _, _, cx| {
                                        panel.regex = !panel.regex;
                                        panel.schedule(Duration::ZERO, cx);
                                    })),
                            ),
                    )
                    .when(replacing, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(5.))
                                        .px(px(7.))
                                        .py(px(3.))
                                        .rounded(px(metrics::RADIUS))
                                        .bg(hsla(p.chrome))
                                        .border_1()
                                        .border_color(hsla(if replace_focused {
                                            p.accent
                                        } else {
                                            p.hairline_strong
                                        }))
                                        .child(icon("repeat-2", metrics::ICON_SMALL, tertiary))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(12.))
                                                .text_color(hsla(p.text))
                                                .child(
                                                    Input::new(&self.replacement)
                                                        .small()
                                                        .appearance(false)
                                                        .px_0(),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("replace-all")
                                        .role(Role::Button)
                                        .aria_label("Replace All")
                                        .flex_none()
                                        .px(px(7.))
                                        .py(px(3.))
                                        .rounded(px(metrics::RADIUS_SMALL))
                                        .bg(hsla(if can_replace { p.raised } else { p.chrome }))
                                        .border_1()
                                        .border_color(hsla(p.hairline))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(if can_replace {
                                            p.accent
                                        } else {
                                            tertiary
                                        }))
                                        .tooltip(tooltip(if can_replace {
                                            "Replace all matches across shown files"
                                        } else if self.searching {
                                            "Waiting for search to finish"
                                        } else if self.regex_error.is_some() {
                                            "Fix the regular expression error first"
                                        } else {
                                            "No matches to replace"
                                        }))
                                        .when(!can_replace, |d| d.opacity(0.45))
                                        .when(can_replace, |d| {
                                            d.cursor_pointer()
                                                .hover(|s| s.bg(hsla(p.hover)))
                                                .on_click(cx.listener(|panel, _, _, cx| {
                                                    panel.replace_all(cx)
                                                }))
                                        })
                                        .child("Replace All"),
                                ),
                        )
                    })
                    .when(self.filters_visible, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .w(px(46.))
                                                .flex_none()
                                                .text_size(px(11.))
                                                .text_color(hsla(tertiary))
                                                .child("Include"),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(metrics::RADIUS_SMALL))
                                                .bg(hsla(p.chrome))
                                                .border_1()
                                                .border_color(hsla(if include_focused {
                                                    p.accent
                                                } else {
                                                    p.hairline_strong
                                                }))
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.5))
                                                .text_color(hsla(p.text))
                                                .child(
                                                    Input::new(&self.include_globs)
                                                        .small()
                                                        .appearance(false)
                                                        .px_0(),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .w(px(46.))
                                                .flex_none()
                                                .text_size(px(11.))
                                                .text_color(hsla(tertiary))
                                                .child("Exclude"),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(metrics::RADIUS_SMALL))
                                                .bg(hsla(p.chrome))
                                                .border_1()
                                                .border_color(hsla(if exclude_focused {
                                                    p.accent
                                                } else {
                                                    p.hairline_strong
                                                }))
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.5))
                                                .text_color(hsla(p.text))
                                                .child(
                                                    Input::new(&self.exclude_globs)
                                                        .small()
                                                        .appearance(false)
                                                        .px_0(),
                                                ),
                                        ),
                                ),
                        )
                    })
                    .when_some(self.regex_error.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(p.danger))
                                .child(format!("Invalid regex: {err}")),
                        )
                    })
                    // Summary + compact Replace / Globs toggles row
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_features(tabular_figures())
                                    .text_size(px(12.))
                                    .text_color(hsla(tertiary))
                                    .children(summary_text),
                            )
                            .child(
                                div()
                                    .id("toggle-replace")
                                    .role(Role::Button)
                                    .aria_label("Toggle Replace")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(3.))
                                    .px(px(5.))
                                    .py(px(2.))
                                    .rounded(px(metrics::RADIUS_SMALL))
                                    .cursor_pointer()
                                    .tooltip(tooltip("Toggle Replace"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(replacing, |d| {
                                        d.bg(hsla(p.raised)).text_color(hsla(p.accent))
                                    })
                                    .when(!replacing, |d| {
                                        d.text_color(hsla(tertiary))
                                            .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                                    })
                                    .on_click(cx.listener(|panel, _, window, cx| {
                                        panel.replace_visible = !panel.replace_visible;
                                        if panel.replace_visible {
                                            let focus = panel.replacement.read(cx).focus_handle(cx);
                                            window.focus(&focus, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        if replacing {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        10.,
                                        if replacing { p.accent } else { tertiary },
                                    ))
                                    .child("Replace"),
                            )
                            .child(
                                div()
                                    .id("toggle-filters")
                                    .role(Role::Button)
                                    .aria_label("Files to include / exclude")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(3.))
                                    .px(px(5.))
                                    .py(px(2.))
                                    .rounded(px(metrics::RADIUS_SMALL))
                                    .cursor_pointer()
                                    .tooltip(tooltip("Files to include / exclude"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(self.filters_visible || has_globs, |d| {
                                        d.bg(hsla(p.raised)).text_color(hsla(p.accent))
                                    })
                                    .when(!(self.filters_visible || has_globs), |d| {
                                        d.text_color(hsla(tertiary))
                                            .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                                    })
                                    .on_click(cx.listener(|panel, _, _, cx| {
                                        panel.filters_visible = !panel.filters_visible;
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        "sliders-horizontal",
                                        11.,
                                        if self.filters_visible || has_globs {
                                            p.accent
                                        } else {
                                            tertiary
                                        },
                                    )),
                            ),
                    ),
            )
            // 3. Grouped Results List
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_result(path: &str, name: &str, line: u32, col: u32, content: &str) -> SearchResult {
        SearchResult {
            path: path.to_string(),
            name: name.to_string(),
            line_number: Some(line),
            line_content: Some(content.to_string()),
            column_start: Some(col),
            column_end: Some(col + 4),
            match_type: "content".to_string(),
        }
    }

    #[test]
    fn header_scope_badge_switches_between_workspace_name_and_count() {
        assert_eq!(header_scope_badge(false, "impulse", 3), "impulse");
        assert_eq!(header_scope_badge(true, "impulse", 3), "3 workspaces");
        assert_eq!(header_scope_badge(true, "impulse", 1), "1 workspace");
    }

    #[test]
    fn normalize_workspace_roots_deduplicates_and_skips_empty() {
        let roots = vec![
            ("empty".into(), PathBuf::from("")),
            ("alpha".into(), PathBuf::from("/workspaces/alpha")),
            ("beta".into(), PathBuf::from("/workspaces/beta")),
            ("alpha-dup".into(), PathBuf::from("/workspaces/alpha")),
        ];
        let normalized = normalize_workspace_roots(roots);
        assert_eq!(normalized.len(), 2);
        assert_eq!(normalized[0].name, "alpha");
        assert_eq!(normalized[1].name, "beta");
    }

    #[test]
    fn resolve_search_targets_switches_between_single_and_all_workspaces() {
        let scope = vec![
            WorkspaceRoot {
                name: "alpha".into(),
                raw: "/ws/alpha".into(),
                canonical: "/ws/alpha".into(),
            },
            WorkspaceRoot {
                name: "beta".into(),
                raw: "/ws/beta".into(),
                canonical: "/ws/beta".into(),
            },
        ];

        assert_eq!(
            resolve_search_targets(false, "/ws/alpha", &scope),
            vec!["/ws/alpha".to_string()]
        );
        assert_eq!(
            resolve_search_targets(true, "/ws/alpha", &scope),
            vec!["/ws/alpha".to_string(), "/ws/beta".to_string()]
        );
        assert_eq!(
            resolve_search_targets(true, "/ws/only", &[]),
            vec!["/ws/only".to_string()]
        );
        assert!(resolve_search_targets(false, "", &scope).is_empty());
    }

    #[test]
    fn workspace_and_relative_dir_resolves_longest_matching_workspace() {
        let scope = vec![
            WorkspaceRoot {
                name: "mono".into(),
                raw: "/repo".into(),
                canonical: "/repo".into(),
            },
            WorkspaceRoot {
                name: "app".into(),
                raw: "/repo/packages/app".into(),
                canonical: "/repo/packages/app".into(),
            },
        ];

        assert_eq!(
            workspace_and_relative_dir(
                "/repo/packages/app/src/lib.rs",
                true,
                "/repo",
                "/repo",
                &scope
            ),
            (Some("app".into()), "src".into())
        );
        assert_eq!(
            workspace_and_relative_dir("/repo/src/main.rs", true, "/repo", "/repo", &scope),
            (Some("mono".into()), "src".into())
        );
        // Component boundary: `/repo2` must not falsely match `/repo`.
        assert_eq!(
            workspace_and_relative_dir("/repo2/file.rs", true, "/repo", "/repo", &scope),
            (None, "/repo2".into())
        );
        // Single-workspace mode omits workspace prefix.
        assert_eq!(
            workspace_and_relative_dir("/repo/src/main.rs", false, "/repo", "/repo", &scope),
            (None, "src".into())
        );
    }

    #[test]
    fn build_tree_rows_aggregates_multi_workspace_and_filters_dismissals_and_collapse() {
        let scope = vec![
            WorkspaceRoot {
                name: "alpha".into(),
                raw: "/ws/alpha".into(),
                canonical: "/ws/alpha".into(),
            },
            WorkspaceRoot {
                name: "beta".into(),
                raw: "/ws/beta".into(),
                canonical: "/ws/beta".into(),
            },
        ];
        let results = vec![
            make_result("/ws/alpha/src/lib.rs", "lib.rs", 10, 4, "  fn alpha()  "),
            // Exact duplicate from overlapping search root should be deduplicated.
            make_result("/ws/alpha/src/lib.rs", "lib.rs", 10, 4, "  fn alpha()  "),
            make_result("/ws/alpha/src/lib.rs", "lib.rs", 20, 8, "  alpha()  "),
            make_result("/ws/beta/pkg/mod.rs", "mod.rs", 5, 2, "  use alpha;  "),
            make_result("/ws/beta/dismissed.rs", "dismissed.rs", 1, 0, "  alpha  "),
        ];

        let mut collapsed = HashSet::new();
        collapsed.insert("/ws/beta/pkg/mod.rs".to_string());
        let mut dismissed_files = HashSet::new();
        dismissed_files.insert("/ws/beta/dismissed.rs".to_string());
        let mut dismissed_matches = HashSet::new();
        dismissed_matches.insert(("/ws/alpha/src/lib.rs".to_string(), 20, 8));

        let (rows, visible_files, visible_matches) = build_tree_rows(
            &results,
            &collapsed,
            &dismissed_files,
            &dismissed_matches,
            true,
            "/ws/alpha",
            "/ws/alpha",
            &scope,
        );

        assert_eq!(visible_files, 2);
        assert_eq!(visible_matches, 2);
        assert_eq!(
            rows,
            vec![
                TreeRow::File {
                    path: "/ws/alpha/src/lib.rs".into(),
                    name: "lib.rs".into(),
                    workspace: Some("alpha".into()),
                    dir: "src".into(),
                    count: 1,
                    collapsed: false,
                },
                TreeRow::Match {
                    path: "/ws/alpha/src/lib.rs".into(),
                    line_number: Some(10),
                    column_start: Some(4),
                    line_content: "fn alpha()".into(),
                },
                TreeRow::File {
                    path: "/ws/beta/pkg/mod.rs".into(),
                    name: "mod.rs".into(),
                    workspace: Some("beta".into()),
                    dir: "pkg".into(),
                    count: 1,
                    collapsed: true,
                },
            ]
        );
    }

    #[test]
    fn multi_workspace_real_fs_search_aggregates_across_roots() {
        let base =
            std::env::temp_dir().join(format!("impulse-multi-ws-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws_a = base.join("ws-a");
        let ws_b = base.join("ws-b");
        std::fs::create_dir_all(ws_a.join("src")).unwrap();
        std::fs::create_dir_all(ws_b.join("lib")).unwrap();
        std::fs::write(ws_a.join("src/a.rs"), "pub fn needle_token() {}\n").unwrap();
        std::fs::write(ws_b.join("lib/b.rs"), "// calls needle_token()\n").unwrap();

        let scope = normalize_workspace_roots(vec![
            ("ws-a".into(), ws_a.clone()),
            ("ws-b".into(), ws_b.clone()),
        ]);
        let targets = resolve_search_targets(true, &ws_a.to_string_lossy(), &scope);
        let stop = impulse_git::search::Stop::default();
        let options = SearchOptions::default();
        let mut found = Vec::new();
        for root in &targets {
            let _ = impulse_git::search::search_contents_until_with_options(
                root,
                "needle_token",
                LIMIT,
                &options,
                &stop,
                &mut |mut batch| found.append(&mut batch),
            );
        }

        let (rows, files, matches) = build_tree_rows(
            &found,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            true,
            &ws_a.to_string_lossy(),
            &scope[0].canonical,
            &scope,
        );

        let _ = std::fs::remove_dir_all(&base);

        assert_eq!(files, 2);
        assert_eq!(matches, 2);
        let workspaces: Vec<Option<String>> = rows
            .iter()
            .filter_map(|r| match r {
                TreeRow::File { workspace, .. } => Some(workspace.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            workspaces,
            vec![Some("ws-a".to_string()), Some("ws-b".to_string())]
        );
    }
}
