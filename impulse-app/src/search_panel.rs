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
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    actions, div, prelude::*, px, uniform_list, App, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, FontWeight, KeyBinding, ScrollStrategy, SharedString, StyledText, Subscription,
    Task, TextRun, UniformListScrollHandle, Window,
};
use impulse_git::search::{parse_globs, validate_search, SearchOptions, SearchResult, StopOnDrop};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::project_replace::{self, ReplaceOptions, Segment};

use crate::workbench_chrome::{hsla, icon, system_secondary, system_tertiary};

actions!(
    search_panel,
    [MoveDown, MoveUp, ExpandOrOpen, Collapse, Confirm, Escape]
);

/// Key bindings for moving between the search query and the grouped result list.
pub fn bind_keys(cx: &mut App) {
    let query_ctx = Some("SearchPanelQuery > Input");
    cx.bind_keys([
        KeyBinding::new("down", MoveDown, query_ctx),
        KeyBinding::new("escape", Escape, query_ctx),
    ]);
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
const ROW_HEIGHT: f32 = 22.;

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

#[derive(Clone, Debug)]
enum TreeRow {
    File {
        path: String,
        name: String,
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
        let guard = StopOnDrop::default();
        let stop = guard.0.clone();
        let (sender, receiver) = async_channel::unbounded();
        cx.background_executor()
            .spawn(async move {
                let _ = impulse_git::search::search_contents_until_with_options(
                    &root,
                    &query,
                    limit,
                    &options,
                    &stop,
                    &mut |results| {
                        let _ = sender.try_send(results);
                    },
                );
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
    scroll: UniformListScrollHandle,
    palette: ChromePalette,
    _search: Option<Task<()>>,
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
        let subscriptions = vec![
            cx.subscribe(&query, |panel, _, event: &InputEvent, cx| match event {
                InputEvent::Change => panel.schedule(Duration::from_millis(250), cx),
                InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                _ => {}
            }),
            cx.subscribe(
                &replacement,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => panel.replace_all(cx),
                    _ => {}
                },
            ),
            cx.subscribe(
                &include_globs,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => panel.schedule(Duration::from_millis(300), cx),
                    InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                    _ => {}
                },
            ),
            cx.subscribe(
                &exclude_globs,
                |panel, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => panel.schedule(Duration::from_millis(300), cx),
                    InputEvent::PressEnter { .. } => panel.schedule(Duration::ZERO, cx),
                    _ => {}
                },
            ),
        ];
        SearchPanel {
            root: String::new(),
            canonical_root: String::new(),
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
            list_focus: cx.focus_handle(),
            searching: false,
            searched: String::new(),
            searched_options: ReplaceOptions::default(),
            scroll: UniformListScrollHandle::new(),
            palette,
            _search: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_palette(&mut self, palette: ChromePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    /// Search this folder from now on (the active workspace's).
    pub fn set_root(&mut self, root: String, cx: &mut Context<Self>) {
        if root != self.root {
            self.canonical_root = std::fs::canonicalize(&root)
                .ok()
                .and_then(|p| p.to_str().map(ToString::to_string))
                .unwrap_or_else(|| root.clone());
            self.root = root;
            self.schedule(Duration::ZERO, cx);
        }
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

    fn relative_dir(&self, full_path: &str) -> String {
        let rel = full_path
            .strip_prefix(&self.canonical_root)
            .or_else(|| full_path.strip_prefix(&self.root))
            .unwrap_or(full_path)
            .trim_start_matches('/');
        Path::new(rel)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or("")
            .to_string()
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
        let mut groups: Vec<(String, String, Vec<&SearchResult>)> = Vec::new();
        let mut by_path: HashMap<&str, usize> = HashMap::new();
        for result in &self.results {
            if self.is_match_dismissed(result) {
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
            let collapsed = self.collapsed_files.contains(&path);
            let dir = self.relative_dir(&path);
            let count = matches.len();
            visible_matches += count;
            rows.push(TreeRow::File {
                path: path.clone(),
                name,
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

    /// Search again after `delay` (typing coalesces).
    pub fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.query_text(cx);
        if query.trim().is_empty() || self.root.is_empty() {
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
        let root = self.root.clone();
        self.searching = true;
        cx.notify();
        self._search = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // The last search's results stay until this one has some. Typing
            // on drops this task, and the search with it.
            let (found, _search) =
                SearchResults::start_with_options(root, query.clone(), LIMIT, options, cx);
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
        } else {
            self.query.update(cx, |q, cx| q.set_value("", window, cx));
            self.schedule(Duration::ZERO, cx);
            cx.emit(SearchPanelEvent::Close);
        }
    }

    /// Highlight matched text spans in `p.accent` when Replace is hidden.
    fn highlighted(&self, line: &str) -> StyledText {
        let p = &self.palette;
        let secondary = system_secondary(p.is_light);
        let mut font = gpui_kit::font("JetBrains Mono");
        font.features = gpui_kit::FontFeatures::disable_ligatures();
        let ranges = project_replace::match_ranges(line, &self.searched, &self.searched_options)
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
        let highlight_bg = hsla(p.accent.opacity(0.18));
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
        let secondary = system_secondary(p.is_light);
        let segments = project_replace::preview_with_options(
            line,
            &self.searched,
            replacement,
            &self.searched_options,
        );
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
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let p = &self.palette;
        let secondary = system_secondary(p.is_light);
        let tertiary = system_tertiary(p.is_light);
        let is_selected = self.selected == Some(index);
        let row = self.rows.get(index)?;
        let group = SharedString::from(format!("search-row-{index}"));
        match row {
            TreeRow::File {
                path,
                name,
                dir,
                count,
                collapsed,
            } => {
                let toggle_path = path.clone();
                let dismiss_path = path.clone();
                let el = div()
                    .id(("search-file", index))
                    .group(group.clone())
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .when(is_selected, |d| d.bg(hsla(p.accent.opacity(0.16))))
                    .when(!is_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.selected = Some(index);
                        panel.toggle_file_collapsed(&toggle_path, cx);
                    }))
                    .child(icon(
                        if *collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        10.,
                        secondary,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text))
                            .child(name.clone()),
                    )
                    .when(!dir.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(hsla(tertiary))
                                .child(dir.clone()),
                        )
                    })
                    .when(dir.is_empty(), |d| d.child(div().flex_1()))
                    .child(
                        div()
                            .flex_none()
                            .px(px(5.))
                            .rounded(px(8.))
                            .bg(hsla(p.hover))
                            .text_size(px(10.))
                            .text_color(hsla(secondary))
                            .child(count.to_string()),
                    )
                    .child(
                        div()
                            .id(("dismiss-file", index))
                            .flex_none()
                            .p(px(2.))
                            .rounded(px(3.))
                            .invisible()
                            .group_hover(group, |s| s.visible())
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                cx.stop_propagation();
                                panel.dismiss_file(dismiss_path.clone(), cx);
                            }))
                            .child(icon("x", 10., secondary)),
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
                let el = div()
                    .id(("search-match", index))
                    .group(group.clone())
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(22.))
                    .pr(px(8.))
                    .when(is_selected, |d| d.bg(hsla(p.accent.opacity(0.16))))
                    .when(!is_selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.selected = Some(index);
                        cx.emit(SearchPanelEvent::Open(open_path.clone(), line));
                    }))
                    .when_some(line, |d, line| {
                        d.child(
                            div()
                                .flex_none()
                                .min_w(px(24.))
                                .text_right()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(hsla(tertiary))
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
                            .text_size(px(11.))
                            .line_height(px(14.))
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
                                .flex_none()
                                .p(px(2.))
                                .rounded(px(3.))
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
                    });
                Some(el.into_any_element())
            }
        }
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        // The Swift panel's `.secondary` and `.tertiary`: the system's label
        // colors, not the chrome's.
        let (secondary, tertiary) = (system_secondary(p.is_light), system_tertiary(p.is_light));
        let replacing = self.replace_visible;
        let has_globs = !self.include_globs.read(cx).value().trim().is_empty()
            || !self.exclude_globs.read(cx).value().trim().is_empty();
        let can_replace = !self.searching && self.regex_error.is_none() && self.visible_matches > 0;
        let toggle = |id: &'static str, on: bool| {
            div()
                .id(id)
                .px(px(4.))
                .py(px(2.))
                .rounded(px(4.))
                .font_family("JetBrains Mono")
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(if on { p.accent } else { secondary }))
                .when(on, |d| d.bg(hsla(p.accent.opacity(0.15))))
                .hover(|s| s.bg(hsla(p.hover)))
        };
        let empty = self.query_is_empty(cx);
        let mut count = None;
        let mut list = div().into_any_element();
        if self.regex_error.is_some() {
            list = div().into_any_element();
        } else if self.searching && self.rows.is_empty() {
            list = div()
                .p(px(12.))
                .text_size(px(12.))
                .text_color(hsla(tertiary))
                .child("Searching…")
                .into_any_element();
        } else if self.rows.is_empty() && !self.searched.is_empty() {
            list = div()
                .flex()
                .justify_center()
                .p(px(16.))
                .text_size(px(12.))
                .text_color(hsla(secondary))
                .child("No results")
                .into_any_element();
        } else if !self.rows.is_empty() {
            let summary = format!(
                "{} {} in {} {}",
                self.visible_matches,
                if self.visible_matches == 1 {
                    "result"
                } else {
                    "results"
                },
                self.visible_files,
                if self.visible_files == 1 {
                    "file"
                } else {
                    "files"
                }
            );
            count = Some(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(hsla(tertiary))
                    .child(summary),
            );
            // Only the rows on screen are built.
            list = div()
                .key_context("SearchPanelList")
                .track_focus(&self.list_focus)
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "search-results",
                        self.rows.len(),
                        cx.processor(move |panel, range: std::ops::Range<usize>, _, cx| {
                            let replacement = panel
                                .replace_visible
                                .then(|| panel.replacement.read(cx).value().to_string());
                            range
                                .filter_map(|index| panel.row(index, replacement.as_deref(), cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .flex_1(),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element();
        }
        // With nothing typed the panel is its field and hairline, and the
        // sidebar puts the file tree under it.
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
            .when(!empty, |d| d.flex_1().min_h_0())
            .when(empty, |d| d.flex_none())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .py(px(6.))
                    .child(
                        div()
                            .id("toggle-replace")
                            .w(px(10.))
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.replace_visible = !panel.replace_visible;
                                cx.notify();
                            }))
                            .child(icon(
                                if replacing {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                metrics::ICON_SMALL,
                                secondary,
                            )),
                    )
                    .child(icon("search", 11., secondary))
                    // Borderless fields, as Swift's plain text fields.
                    .child(
                        div()
                            .key_context("SearchPanelQuery")
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.query).small().appearance(false).px_0()),
                    )
                    .child(
                        toggle("match-case", self.case_sensitive)
                            .child("Aa")
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.case_sensitive = !panel.case_sensitive;
                                panel.schedule(Duration::ZERO, cx);
                            })),
                    )
                    .child(
                        toggle("whole-word", self.whole_word)
                            .child("ab")
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.whole_word = !panel.whole_word;
                                panel.schedule(Duration::ZERO, cx);
                            })),
                    )
                    .child(
                        toggle("use-regex", self.regex)
                            .child(".*")
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.regex = !panel.regex;
                                panel.schedule(Duration::ZERO, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("toggle-filters")
                            .px(px(4.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .when(self.filters_visible || has_globs, |d| {
                                d.bg(hsla(p.accent.opacity(0.15)))
                            })
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.filters_visible = !panel.filters_visible;
                                cx.notify();
                            }))
                            .child(icon(
                                "ellipsis",
                                11.,
                                if self.filters_visible || has_globs {
                                    p.accent
                                } else {
                                    secondary
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("close-search")
                            .on_click(cx.listener(|panel, _, window, cx| {
                                panel.query.update(cx, |q, cx| q.set_value("", window, cx));
                                panel.schedule(Duration::ZERO, cx);
                                cx.emit(SearchPanelEvent::Close);
                            }))
                            .child(filled_circle_x(12., tertiary)),
                    ),
            )
            .when(replacing, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .pb(px(6.))
                        .child(icon("repeat-2", 10., secondary))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.replacement)
                                    .small()
                                    .appearance(false)
                                    .px_0(),
                            ),
                        )
                        .child(
                            div()
                                .id("replace-all")
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(if can_replace { p.accent } else { tertiary }))
                                .on_click(cx.listener(|panel, _, _, cx| panel.replace_all(cx)))
                                .child("Replace All"),
                        ),
                )
            })
            .when(self.filters_visible, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .px(px(10.))
                        .pb(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .w(px(48.))
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(hsla(tertiary))
                                        .child("Include"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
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
                                        .w(px(48.))
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(hsla(tertiary))
                                        .child("Exclude"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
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
                        .px(px(10.))
                        .pb(px(6.))
                        .text_size(px(11.))
                        .text_color(hsla(p.danger))
                        .child(format!("Invalid regex: {err}")),
                )
            })
            .child(div().flex_none().h(px(1.)).bg(hsla(p.hairline)))
            .when(!empty, |d| d.children(count).child(list))
    }
}

/// SF Symbols' xmark.circle.fill (Lucide has no filled icons): a disc with
/// the cross cut out, so whatever is behind shows through it.
fn filled_circle_x(size: f32, color: impulse_kit::chrome::Rgba) -> impl IntoElement {
    use gpui_kit::{point, FillOptions, PathBuilder, PathStyle, Pixels};
    gpui_kit::canvas(
        |_, _, _| {},
        move |bounds: gpui_kit::Bounds<Pixels>, _, window, _| {
            let center = bounds.center();
            let radius = f32::from(bounds.size.width) / 2.;
            let at = |x: f32, y: f32| point(center.x + px(x), center.y + px(y));
            let mut path = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions::even_odd()));
            let steps = 48;
            let disc: Vec<_> = (0..steps)
                .map(|i| {
                    let angle = i as f32 / steps as f32 * std::f32::consts::TAU;
                    at(radius * angle.cos(), radius * angle.sin())
                })
                .collect();
            path.add_polygon(&disc, true);
            // A plus turned 45 degrees: arms 0.21 of the size from the
            // center, 1.3pt thick at 12 points.
            let (half, arm) = (size * 0.054, size * 0.21);
            let plus = [
                (-half, -arm),
                (half, -arm),
                (half, -half),
                (arm, -half),
                (arm, half),
                (half, half),
                (half, arm),
                (-half, arm),
                (-half, half),
                (-arm, half),
                (-arm, -half),
                (-half, -half),
            ];
            let turn = std::f32::consts::FRAC_1_SQRT_2;
            let cross: Vec<_> = plus
                .iter()
                .map(|&(x, y)| at((x - y) * turn, (x + y) * turn))
                .collect();
            path.add_polygon(&cross, true);
            if let Ok(path) = path.build() {
                window.paint_path(path, hsla(color));
            }
        },
    )
    .size(px(size))
    .flex_none()
}
