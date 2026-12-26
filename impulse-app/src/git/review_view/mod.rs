//! Review: a repository's changes as cards of hunks, as the Swift
//! `ReviewSurface` shows them: a header (what's compared, file count and
//! line stats, viewed count, unified or split, whitespace, context), a file
//! navigator, and one list of rows: each file's header, its hunks' headers
//! and lines (added and removed tinted, word-level changes stronger, line
//! numbers in gutters), and the end of its card. Files, hunks and lines can
//! be staged, unstaged or reverted where the scope allows it, with the
//! Swift app's keys: j/k hunks, n/p files, s/u/x stage, unstage, revert the
//! focused hunk, v viewed, c comment, o open, Return or Space fold. Review
//! comments are in `comments`.

mod comments;
mod find;
mod navigator;
mod reads;
mod selection;
mod syntax;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{
    canvas, div, list, prelude::*, px, AnyElement, AnyView, App, Context, FocusHandle, FontWeight,
    Hsla, KeyDownEvent, ListAlignment, ListState, Pixels, SharedString, TextRun, Window,
};
use impulse_git::hunks::{DiffLine, DiffLineKind};
use impulse_git::scoped_diff::{DiffOptions, FileDiff};
use impulse_git::types::{ChangeStatus, DiffScope, FileChange};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};
use impulse_kit::theme::ResolvedTheme;

use crate::ui::context_menu::{DropdownMenuButton as _, MenuSpec, RightClickMenu as _};
use crate::workbench::chrome::{hsla, icon};
use comments::{action_button, ButtonKind};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::scroll::ScrollableElement as _;

/// More context than any file shown has lines: the whole file.
const WHOLE_FILE: i32 = 100_000;
const NAVIGATOR_WIDTH: f32 = 250.0;
const NAVIGATOR_MIN_USER_WIDTH: f32 = 180.0;
const NAVIGATOR_MAX_USER_WIDTH: f32 = 420.0;
const NAVIGATOR_DIVIDER_GRIP: f32 = 7.0;
const CARD_INSET: f32 = 12.0;
/// `ReviewMetrics.fileHeaderHeight`: the floating header's room too.
const FILE_HEADER_HEIGHT: f32 = 34.0;
/// Narrower than this (a split pane, History's lower half), the navigator
/// gives the diff its room (`ReviewSurface.layout`).
const NAVIGATOR_MIN_WIDTH: f32 = 620.0;
/// The hover group of a diff line's column (its comment button shows).
const LINE_GROUP: &str = "review-line";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Unified,
    Split,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stage,
    Unstage,
    Revert,
}

/// A stage, unstage or revert for the workbench to run on the repository's
/// queue, as Swift's `GitActions` does for Review: a whole file goes
/// through the Changes panel's actions (Revert confirms, snapshots and
/// offers Undo), part of one through `operations::apply` (a revert takes a
/// snapshot first and offers Undo), and failures show as a dialog.
#[derive(Clone)]
pub struct ReviewGit {
    pub action: Action,
    pub change: FileChange,
    /// The hunk's lines, or whole hunks, and their ids as shown.
    pub part: Option<(impulse_git::patch::PatchSelection, HashMap<usize, String>)>,
    pub options: DiffOptions,
}

/// One changed file and its view state.
struct ReviewFile {
    change: FileChange,
    diff: Option<Arc<FileDiff>>,
    /// The diff's identity (`content_hash`), for "viewed".
    hash: Option<String>,
    error: Option<String>,
    expanded: bool,
    viewed: bool,
    /// Viewed earlier, but the diff changed since.
    changed_since_viewed: bool,
    /// A stage or revert is running on it.
    busy: bool,
    /// Its review comments, and which no longer match their lines.
    comments: Vec<impulse_kit::review_comments::ReviewComment>,
    outdated: HashSet<String>,
    /// Lines picked in one of its hunks (`selection`).
    selection: Option<selection::LineSelection>,
    /// Its lines' syntax colors (`syntax`), worked out in the background
    /// when it's first drawn; its code is plain until they're there.
    syntax: Option<Arc<syntax::FileSyntax>>,
    /// The theme they're for, once they've been asked for.
    syntax_theme: Option<Arc<HighlightTheme>>,
}

/// A file's diff as a read of the scope found it.
#[derive(Clone)]
struct Loaded {
    diff: Arc<FileDiff>,
    hash: String,
    /// Its colors, when the diff it replaces had them.
    syntax: Option<Arc<syntax::FileSyntax>>,
}

type LoadedDiff = Result<Loaded, String>;

/// What a read starts from: the diffs shown, by path, the files whose code
/// is colored, and the theme for it.
struct Shown {
    diffs: HashMap<String, Loaded>,
    colored: HashSet<String>,
    theme: Arc<HighlightTheme>,
}

impl Shown {
    /// `diff` as it's loaded: the one already shown when it's equal, so
    /// telling what changed takes no comparing. A changed one of a file that
    /// had colors brings its own, or an edit would show its code plain for a
    /// moment.
    fn load(&self, diff: FileDiff) -> Loaded {
        if let Some(shown) = self.diffs.get(&diff.path) {
            if *shown.diff == diff {
                return shown.clone();
            }
        }
        Loaded {
            hash: content_hash(&diff),
            syntax: self
                .colored
                .contains(&diff.path)
                .then(|| Arc::new(syntax::highlight(&diff, &self.theme))),
            diff: Arc::new(diff),
        }
    }
}

/// What a read of the scope found since its last part: the file list (once,
/// with the first part), and the next files' diffs.
#[derive(Default)]
struct ScopePart {
    files: Option<Vec<FileChange>>,
    diffs: Vec<LoadedDiff>,
}

/// While nothing is on screen yet, what's read so far shows this often.
const PART_INTERVAL: Duration = Duration::from_millis(100);

/// Every file and diff in `scope`, read until `ticket` is superseded. With
/// `parts`, what's been read goes there every `PART_INTERVAL`; the rest is
/// returned. Blocking.
fn read_scope(
    root: &str,
    scope: &DiffScope,
    options: &DiffOptions,
    shown: &Shown,
    ticket: &reads::Ticket,
    parts: Option<async_channel::Sender<ScopePart>>,
) -> Result<ScopePart, String> {
    use impulse_git::scoped_diff::ScopeDiff;
    let mut part = ScopePart::default();
    let mut sent = Instant::now();
    impulse_git::scoped_diff::diffs_in_scope(root, scope, options, |found| {
        match found {
            ScopeDiff::Files(files) => part.files = Some(files),
            ScopeDiff::Diff(diff) => part.diffs.push(match *diff {
                Ok(diff) => Ok(shown.load(diff)),
                Err(error) => Err(error.to_string()),
            }),
        }
        if let Some(parts) = &parts {
            if sent.elapsed() >= PART_INTERVAL {
                let _ = parts.try_send(std::mem::take(&mut part));
                sent = Instant::now();
            }
        }
        !ticket.superseded()
    })
    .map_err(|e| e.to_string())?;
    Ok(part)
}

/// One row of the list.
#[derive(Clone, PartialEq)]
enum Row {
    PageTop,
    FileHeader(usize),
    Notice(usize, String),
    /// Above a file's outdated comments.
    OutdatedTitle(usize),
    /// A comment, by id.
    Comment(usize, String),
    /// The comment being written in this file.
    Composer(usize),
    HunkHeader(usize, usize),
    Line(usize, usize, usize),
    /// Split layout: an old-side line beside a new-side line.
    Split(usize, usize, Option<usize>, Option<usize>),
    FileEnd(usize),
}

impl Row {
    /// The file the row belongs to.
    fn file(&self) -> Option<usize> {
        match self {
            Row::PageTop => None,
            Row::FileHeader(f)
            | Row::Notice(f, _)
            | Row::OutdatedTitle(f)
            | Row::Comment(f, _)
            | Row::Composer(f)
            | Row::HunkHeader(f, _)
            | Row::Line(f, _, _)
            | Row::Split(f, _, _, _)
            | Row::FileEnd(f) => Some(*f),
        }
    }
}

/// Diff colors (the Swift `ReviewColors`).
#[derive(Clone)]
struct Colors {
    page: KitRgba,
    header: KitRgba,
    hunk_header: KitRgba,
    border: KitRgba,
    text: KitRgba,
    text2: KitRgba,
    text3: KitRgba,
    accent: KitRgba,
    added: KitRgba,
    removed: KitRgba,
    added_bg: KitRgba,
    removed_bg: KitRgba,
    added_word: KitRgba,
    removed_word: KitRgba,
    hover: KitRgba,
}

impl Colors {
    fn new(theme: &ResolvedTheme, palette: &ChromePalette) -> Self {
        let bg = palette.content;
        let accent = palette.accent;
        let light = theme.is_light;
        let added = palette.git_added;
        let removed = palette.git_deleted;
        Colors {
            page: bg,
            header: palette.panel,
            hunk_header: bg.mix(accent, 0.06),
            border: palette.hairline,
            text: palette.text,
            text2: palette.text_secondary,
            text3: palette.text_tertiary,
            accent,
            added,
            removed,
            added_bg: added.opacity(if light { 0.12 } else { 0.1 }),
            removed_bg: removed.opacity(if light { 0.12 } else { 0.11 }),
            added_word: added.opacity(if light { 0.3 } else { 0.28 }),
            removed_word: removed.opacity(0.3),
            hover: palette.hover,
        }
    }
}

/// Which files were marked viewed, by the diff content they were viewed
/// at, so a file that changes again comes back unviewed.
fn viewed_path() -> PathBuf {
    impulse_kit::paths::data_dir(cfg!(debug_assertions)).join("review-viewed.json")
}

fn load_viewed(key: &str) -> HashMap<String, String> {
    std::fs::read(viewed_path())
        .ok()
        .and_then(|d| serde_json::from_slice::<HashMap<String, HashMap<String, String>>>(&d).ok())
        .and_then(|mut all| all.remove(key))
        .unwrap_or_default()
}

fn save_viewed(key: &str, map: &HashMap<String, String>) {
    let mut all: HashMap<String, HashMap<String, String>> = std::fs::read(viewed_path())
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    all.insert(key.to_string(), map.clone());
    if let Ok(text) = serde_json::to_vec_pretty(&all) {
        let _ = impulse_kit::settings::write_private_file(&viewed_path(), &text);
    }
}

/// Identity of a diff's content, for "viewed" (the Swift `contentHash`).
fn content_hash(diff: &FileDiff) -> String {
    use sha2::{Digest, Sha256};
    let changes = if diff.hunks.is_empty() {
        String::new()
    } else {
        impulse_git::scoped_diff::change_identity(&diff.hunks)
    };
    let mut text = format!(
        "{}|{}|{}|{changes}",
        diff.path, diff.is_binary, diff.too_large
    );
    // What isn't shown (a binary, too large or truncated file) counts by
    // its content's identity, so a change there unmarks it too.
    if !diff.content_id.is_empty() {
        text.push('|');
        text.push_str(&diff.content_id);
    }
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Review's syntax colors in the current theme.
fn highlight_theme(cx: &App) -> Arc<HighlightTheme> {
    match cx.try_global::<crate::settings::kit_theme::ReviewHighlight>() {
        Some(review) => review.0.clone(),
        None => gpui_kit::component::ActiveTheme::theme(cx)
            .highlight_theme
            .clone(),
    }
}

/// A tooltip of `text` (Swift's `.help`).
fn help(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

/// One of Review's own ⌘ shortcuts (Ctrl on Linux, as `key_down` reads
/// them), shown the platform's way: "⇧⌘Y", "Ctrl+Shift+Y".
fn command_key(shift: bool, alt: bool, key: &str) -> String {
    use impulse_kit::keybindings::{Platform, Shortcut};
    let mac = cfg!(target_os = "macos");
    Shortcut {
        ctrl: !mac,
        alt,
        shift,
        cmd: mac,
        key: key.into(),
    }
    .display(Platform::current())
}

/// The Viewed checkbox, in the file header and the navigator alike
/// (`ReviewCheckbox`).
fn viewed_checkbox(on: bool, p: &ChromePalette) -> gpui_kit::Div {
    div()
        .size(px(13.))
        .flex_none()
        .rounded(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .when(on, |d| {
            d.bg(hsla(p.success))
                .border_color(hsla(p.success))
                .child(icon("check", 9., p.success.readable_text()))
        })
        .when(!on, |d| d.border_color(hsla(p.text_tertiary)))
}

/// What a scope is called in the header.
pub fn scope_title(scope: &DiffScope) -> String {
    match scope {
        DiffScope::Uncommitted => "Uncommitted changes".into(),
        DiffScope::Unstaged => "Unstaged".into(),
        DiffScope::Staged => "Staged".into(),
        DiffScope::Branch { base } => format!("vs {base}"),
        DiffScope::Commit { sha } if sha == "HEAD" => "Last commit".into(),
        DiffScope::Commit { sha } => format!("Commit {}", sha.chars().take(7).collect::<String>()),
        DiffScope::Range { from, to } => format!("{from}…{to}"),
        DiffScope::Stash { index } => format!("stash@{{{index}}}"),
        // "Agent turn at 14:05", "Since your review at 09:30".
        DiffScope::Snapshot { from, to } => impulse_kit::git::diff_scope::DiffScope::Snapshot {
            from: from.clone(),
            to: to.clone(),
        }
        .title(),
    }
}

/// "3 Lines of Context", "Whole File" (the Swift header's menu).
fn context_title(lines: i32) -> String {
    match lines {
        WHOLE_FILE.. => "Whole File".into(),
        0 => "Changed Lines Only".into(),
        1 => "1 Line of Context".into(),
        n => format!("{n} Lines of Context"),
    }
}

fn empty_message(scope: &DiffScope) -> String {
    match scope {
        DiffScope::Unstaged => "No unstaged changes.".into(),
        DiffScope::Staged => "Nothing is staged.".into(),
        DiffScope::Uncommitted => "No uncommitted changes.".into(),
        DiffScope::Branch { base } => format!("No changes compared to {base}."),
        _ => "No changes.".into(),
    }
}

/// Context lines on both sides; each run of removed lines paired with the
/// following run of added lines (`ReviewRowBuilder.splitPairs`).
fn split_pairs(lines: &[DiffLine]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut pairs = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == DiffLineKind::Context {
            pairs.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        while i < lines.len() && lines[i].kind == DiffLineKind::Removed {
            removed.push(i);
            i += 1;
        }
        while i < lines.len() && lines[i].kind == DiffLineKind::Added {
            added.push(i);
            i += 1;
        }
        for k in 0..removed.len().max(added.len()) {
            pairs.push((removed.get(k).copied(), added.get(k).copied()));
        }
    }
    pairs
}

/// Unstaged when there is unstaged work, else staged, else everything
/// uncommitted (`ReviewSurface.defaultScope`).
/// The latest snapshot Mark as Reviewed took. Blocking (git).
fn latest_reviewed(root: &str) -> Option<impulse_git::safety::SafetySnapshot> {
    impulse_git::safety::list(root, impulse_git::safety::REVIEW_PREFIX)
        .into_iter()
        .next()
}

pub fn default_scope(root: &str, cx: &gpui_kit::App) -> DiffScope {
    // From the repository's last refresh when there is one, without
    // diffing the working tree on the main thread.
    let state = crate::git::repository_state::RepositoryStore::existing(root, cx);
    if let Some(snapshot) = state.as_ref().and_then(|s| s.read(cx).snapshot.as_ref()) {
        return if !snapshot.unstaged.is_empty()
            || !snapshot.untracked.is_empty()
            || !snapshot.conflicted.is_empty()
        {
            DiffScope::Unstaged
        } else if !snapshot.staged.is_empty() {
            DiffScope::Staged
        } else {
            DiffScope::Uncommitted
        };
    }
    let has = |scope: DiffScope| {
        impulse_git::scoped_diff::changed_files_in_scope(root, &scope)
            .map(|c| !c.is_empty())
            .unwrap_or(false)
    };
    if has(DiffScope::Unstaged) {
        DiffScope::Unstaged
    } else if has(DiffScope::Staged) {
        DiffScope::Staged
    } else {
        DiffScope::Uncommitted
    }
}

pub struct ReviewView {
    pub root: String,
    /// The navigator's filter field (`navigator`), made on first render.
    nav_filter: Option<gpui_kit::Entity<gpui_kit::component::input::InputState>>,
    _nav_filter_events: Option<gpui_kit::Subscription>,
    navigator: navigator::Navigator,
    /// User-resizable navigator width (`180..=420`, default `250`).
    pub(super) navigator_width: f32,
    /// User toggle for showing or collapsing the navigator.
    navigator_open: bool,
    /// True while `NavDivider` is actively being dragged.
    dragging_nav: bool,
    /// The view's width in the last frame (whether the navigator fits).
    width: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    /// In-diff Find bar (`⌘F`), open on demand.
    find: Option<crate::editor::find_bar::FindBar>,
    /// Last Find query & toggles, remembered across closes and F3.
    last_find: impulse_kit::terminal_find::TerminalFindQuery,
    /// All matches in loaded diffs, sorted by `(file, hunk, line, start)`.
    find_matches: Vec<find::DiffMatch>,
    /// Currently focused match index in `find_matches`.
    find_current: Option<usize>,
    pub scope: DiffScope,
    options: DiffOptions,
    default_context: i32,
    layout: Layout,
    files: Vec<ReviewFile>,
    rows: Vec<Row>,
    list: ListState,
    focus: FocusHandle,
    colors: Colors,
    palette: ChromePalette,
    font_family: SharedString,
    font_size: f32,
    /// The focused hunk (file, hunk), for keys.
    focused: Option<(usize, usize)>,
    loading: bool,
    message: Option<String>,
    base_branch: Option<String>,
    reads: reads::Reads,
    pace: crate::git::repository_state::Pace,
    /// A file to show once the list has it (absolute path).
    pending_reveal: Option<std::path::PathBuf>,
    /// The scope changed but its files aren't here yet: the ones shown are
    /// the last scope's (`show_scope`).
    outgoing: bool,
    /// The repository's review comments, and when their file last changed.
    comments: impulse_kit::review_comments::CommentStore,
    comments_stamp: Option<std::time::SystemTime>,
    composer: Option<comments::Composer>,
    editing: Option<comments::Editing>,
    /// The repository changed since the last read.
    stale: bool,
    /// The latest "reviewed" snapshot, read with the diffs (the scope
    /// menu offers it).
    reviewed: Option<impulse_git::safety::SafetySnapshot>,
    _refresh: gpui_kit::Task<()>,
    _watching: gpui_kit::Subscription,
}

/// What the review asks the window to do.
pub enum ReviewEvent {
    OpenFile(PathBuf, Option<u32>),
    /// Edit Diff: the file in Diff View, beside its staged version.
    OpenDiff(PathBuf),
    /// The Changes panel, to commit.
    ShowChanges,
    /// Stage, unstage or revert; `git_done` follows when it's finished.
    Git(ReviewGit),
}

impl gpui_kit::EventEmitter<ReviewEvent> for ReviewView {}

impl ReviewView {
    pub fn new(
        root: String,
        scope: DiffScope,
        theme: &ResolvedTheme,
        palette: &ChromePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = crate::settings::store::SettingsStore::get(cx).clone();
        let context = settings.review_context_lines as i32;
        let base_branch = impulse_git::scoped_diff::default_base_branch(&root);
        // Changes on disk show without a refresh: the repository's watcher
        // marks the review stale, and it reads the working tree again when
        // it's next drawn (so not while it's hidden).
        let repository = crate::git::repository_state::RepositoryStore::state(&root, cx);
        let watching = cx.subscribe(&repository, |view: &mut Self, _, _, cx| {
            view.stale = true;
            cx.notify();
        });
        // Review comments live outside the repository: their file is
        // checked every two seconds.
        let refresh = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            if this
                .update(cx, |view, cx| view.refresh_if_live(cx))
                .is_err()
            {
                break;
            }
        });
        let mut view = ReviewView {
            root,
            scope,
            options: DiffOptions {
                context_lines: context,
                ignore_whitespace: false,
            },
            default_context: context,
            layout: Layout::Unified,
            files: Vec::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(800.)),
            focus: cx.focus_handle(),
            colors: Colors::new(theme, palette),
            palette: palette.clone(),
            font_family: crate::settings::fonts::family(&settings.font_family),
            font_size: (settings.font_size as f32 * 6.0 / 7.0).round().max(8.0),
            focused: None,
            loading: false,
            message: None,
            base_branch,
            reads: reads::Reads::default(),
            pace: Default::default(),
            pending_reveal: None,
            outgoing: false,
            comments: impulse_kit::review_comments::CommentStore::load(PathBuf::new()),
            comments_stamp: None,
            composer: None,
            nav_filter: None,
            _nav_filter_events: None,
            navigator: Default::default(),
            navigator_width: NAVIGATOR_WIDTH,
            navigator_open: true,
            dragging_nav: false,
            width: Default::default(),
            find: None,
            last_find: Default::default(),
            find_matches: Vec::new(),
            find_current: None,
            editing: None,
            stale: false,
            reviewed: None,
            _refresh: refresh,
            _watching: watching,
        };
        view.reload_comments(cx);
        view.refresh(cx);
        view
    }

    pub fn title(&self) -> String {
        let name = std::path::Path::new(&self.root)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.is_empty() {
            "Review".into()
        } else {
            format!("Review · {name}")
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn set_theme(
        &mut self,
        theme: &ResolvedTheme,
        palette: &ChromePalette,
        cx: &mut Context<Self>,
    ) {
        self.colors = Colors::new(theme, palette);
        self.palette = palette.clone();
        let settings = crate::settings::store::SettingsStore::get(cx);
        self.font_family = crate::settings::fonts::family(&settings.font_family);
        self.font_size = (settings.font_size as f32 * 6.0 / 7.0).round().max(8.0);
        // A new `review_context_lines`, unless this review was given its own.
        let context = settings.review_context_lines as i32;
        if context != self.default_context {
            if self.options.context_lines == self.default_context {
                self.options.context_lines = context;
                self.default_context = context;
                self.refresh(cx);
            } else {
                self.default_context = context;
            }
        }
        self.retheme_find(theme, cx);
        cx.notify();
    }

    fn scope_key(&self) -> String {
        format!("{}:{}", self.root, scope_title(&self.scope))
    }

    /// Read the changed files and every diff again. With nothing on screen
    /// to keep (a new review, another scope) they show as they're read, the
    /// file list first; else all at once, so the diff doesn't jump.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let ticket = self.reads.start();
        self.loading = true;
        // This read sees every change so far.
        self.stale = false;
        cx.notify();
        let theme = highlight_theme(cx);
        let (parts, received) = async_channel::unbounded();
        let parts = (self.files.is_empty() || self.outgoing).then_some(parts);
        let task = self.read(&ticket, &theme, parts, cx);
        cx.spawn(async move |this, cx| {
            while let Ok(part) = received.recv().await {
                let _ = this.update(cx, |view, cx| {
                    if !ticket.superseded() {
                        view.show_part(part, &theme, cx);
                        cx.notify();
                    }
                });
            }
            let (result, cost) = task.await;
            let _ = this.update(cx, |view, cx| {
                let Some(again) = view.reads.finish(&ticket) else {
                    return;
                };
                view.pace.finished(cost);
                view.stale |= again;
                view.loading = false;
                match result {
                    Ok(part) => view.show_part(part, &theme, cx),
                    Err(error) => {
                        view.files.clear();
                        view.outgoing = false;
                        view.focused = None;
                        view.message = Some(error);
                        view.rebuild_rows();
                    }
                }
                if let Some(path) = view.pending_reveal.take() {
                    view.reveal_path(&path, cx);
                }
                cx.notify();
            });
        })
        .detach();
        self.read_reviewed(cx);
    }

    /// `read_scope` in the background, and how long it took.
    fn read(
        &self,
        ticket: &reads::Ticket,
        theme: &Arc<HighlightTheme>,
        parts: Option<async_channel::Sender<ScopePart>>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<(Result<ScopePart, String>, Duration)> {
        let (root, scope, options) = (self.root.clone(), self.scope.clone(), self.options);
        let shown = self.shown(theme.clone());
        let ticket = ticket.clone();
        cx.background_spawn(async move {
            let started = Instant::now();
            let result = read_scope(&root, &scope, &options, &shown, &ticket, parts);
            (result, started.elapsed())
        })
    }

    /// What's shown now, for `read_scope`.
    fn shown(&self, theme: Arc<HighlightTheme>) -> Shown {
        let loaded = |file: &ReviewFile| {
            Some(Loaded {
                diff: file.diff.clone()?,
                hash: file.hash.clone()?,
                syntax: None,
            })
        };
        Shown {
            diffs: self
                .files
                .iter()
                .filter_map(|f| Some((f.change.path.clone(), loaded(f)?)))
                .collect(),
            colored: self
                .files
                .iter()
                .filter(|f| f.syntax.is_some())
                .map(|f| f.change.path.clone())
                .collect(),
            theme,
        }
    }

    /// The latest "reviewed" snapshot, for the scope menu.
    fn read_reviewed(&self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let task = cx.background_spawn(async move { latest_reviewed(&root) });
        cx.spawn(async move |this, cx| {
            let reviewed = task.await;
            let _ = this.update(cx, |view, _| view.reviewed = reviewed);
        })
        .detach();
    }

    /// The next of what a read found, its colors (if any) `theme`'s.
    fn show_part(&mut self, part: ScopePart, theme: &Arc<HighlightTheme>, cx: &mut Context<Self>) {
        if let Some(files) = part.files {
            if std::mem::take(&mut self.outgoing) {
                self.files.clear();
                self.focused = None;
                self.list.scroll_to(Default::default());
            }
            self.merge(files, part.diffs, theme);
        } else {
            self.fill(part.diffs, theme);
        }
        self.rebuild_rows();
        if self.find.is_some() {
            self.run_find(false, cx);
        }
        // The file waited for is there.
        if let Some(path) = &self.pending_reveal {
            let relative = path.strip_prefix(&self.root).unwrap_or(path);
            let loaded = self.files.iter().any(|f| {
                (f.diff.is_some() || f.error.is_some())
                    && std::path::Path::new(&f.change.path) == relative
            });
            if loaded {
                let path = path.clone();
                self.pending_reveal = None;
                self.reveal_path(&path, cx);
            }
        }
    }

    /// The review comments' file changed: read it again.
    fn refresh_if_live(&mut self, cx: &mut Context<Self>) {
        self.reload_comments_if_changed(cx);
    }

    /// The live scopes read again in the background once the repository
    /// changed; fixed ones (a commit) never change.
    fn refresh_if_stale(&mut self, cx: &mut Context<Self>) {
        // "Last commit" follows HEAD as it moves.
        let follows_head = matches!(&self.scope, DiffScope::Commit { sha } if sha == "HEAD");
        let live = self.scope.includes_working_tree() || self.scope.supports_staging();
        // While a comment is typed its row isn't rebuilt under it: the read
        // waits until it's done.
        if self.stale && (live || follows_head) && !self.is_composing() {
            self.stale = false;
            self.refresh_quietly(cx);
        }
    }

    /// A refresh that only touches the rows when something changed. One at
    /// a time, and not back to back while files keep changing (`Pace`): a
    /// change during one is read after it.
    fn refresh_quietly(&mut self, cx: &mut Context<Self>) {
        let Some(ticket) = self.reads.start_quiet() else {
            return;
        };
        let wait = self.pace.wait();
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let Ok(Some((theme, task))) = this.update(cx, |view, cx| {
                if ticket.superseded() {
                    return None;
                }
                view.reads.begin(&ticket);
                view.read_reviewed(cx);
                let theme = highlight_theme(cx);
                let task = view.read(&ticket, &theme, None, cx);
                Some((theme, task))
            }) else {
                return;
            };
            let (result, cost) = task.await;
            let _ = this.update(cx, |view, cx| {
                let Some(again) = view.reads.finish(&ticket) else {
                    return;
                };
                view.pace.finished(cost);
                if again {
                    // Read again when it's next drawn.
                    view.stale = true;
                    cx.notify();
                }
                let Ok(ScopePart {
                    files: Some(files),
                    diffs,
                }) = result
                else {
                    return;
                };
                let same =
                    view.files.len() == files.len()
                        && view.files.iter().zip(&diffs).all(|(file, diff)| {
                            match (&file.diff, diff) {
                                (Some(shown), Ok(loaded)) => Arc::ptr_eq(shown, &loaded.diff),
                                _ => false,
                            }
                        });
                if same {
                    return;
                }
                if view.is_composing() {
                    view.stale = true;
                } else {
                    view.merge(files, diffs, &theme);
                    view.rebuild_rows();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A new file list with the first files' diffs (the rest follow with
    /// `fill`), keeping each file's view state.
    fn merge(
        &mut self,
        changes: Vec<FileChange>,
        diffs: Vec<LoadedDiff>,
        theme: &Arc<HighlightTheme>,
    ) {
        let previous: HashMap<String, bool> = self
            .files
            .iter()
            .map(|f| (f.change.path.clone(), f.expanded))
            .collect();
        // A stage or revert still running stays guarded through a refresh.
        let busy: HashSet<String> = self
            .files
            .iter()
            .filter(|f| f.busy)
            .map(|f| f.change.path.clone())
            .collect();
        // A file whose diff didn't change keeps its colors.
        let mut colors: HashMap<String, _> = self
            .files
            .iter_mut()
            .filter_map(|f| {
                let colors = (f.diff.clone()?, f.syntax.take(), f.syntax_theme.take()?);
                Some((f.change.path.clone(), colors))
            })
            .collect();
        let viewed = load_viewed(&self.scope_key());
        self.files = changes
            .into_iter()
            .map(|change| ReviewFile {
                diff: None,
                hash: None,
                error: None,
                viewed: false,
                changed_since_viewed: false,
                // Viewed before: folded until its diff says whether it
                // changed since.
                expanded: previous
                    .get(&change.path)
                    .copied()
                    .unwrap_or(!viewed.contains_key(&change.path)),
                busy: busy.contains(&change.path),
                change,
                comments: Vec::new(),
                outdated: HashSet::new(),
                selection: None,
                syntax: None,
                syntax_theme: None,
            })
            .collect();
        self.set_diffs(0, diffs, &viewed, &previous, theme);
        for file in &mut self.files {
            let Some((diff, syntax, theme)) = colors.remove(&file.change.path) else {
                continue;
            };
            if file.diff.as_ref().is_some_and(|d| Arc::ptr_eq(d, &diff)) {
                file.syntax = syntax;
                file.syntax_theme = Some(theme);
            }
        }
        self.message = self.files.is_empty().then(|| empty_message(&self.scope));
        if let Some((file, hunk)) = self.focused {
            let valid = self
                .files
                .get(file)
                .and_then(|f| f.diff.as_ref())
                .is_some_and(|d| hunk < d.hunks.len());
            if !valid {
                self.focused = None;
            }
        }
        // A composer whose line went away goes with it.
        if let Some(composer) = &self.composer {
            let valid = self
                .files
                .iter()
                .find(|f| f.change.path == composer.path)
                .and_then(|f| f.diff.as_ref())
                .and_then(|d| d.hunks.get(composer.hunk))
                .is_some_and(|h| composer.line_index < h.lines.len());
            if !valid {
                self.composer = None;
            }
        }
    }

    /// The next files' diffs, after those of the parts before.
    fn fill(&mut self, diffs: Vec<LoadedDiff>, theme: &Arc<HighlightTheme>) {
        let start = self
            .files
            .iter()
            .position(|f| f.diff.is_none() && f.error.is_none())
            .unwrap_or(self.files.len());
        let viewed = load_viewed(&self.scope_key());
        self.set_diffs(start, diffs, &viewed, &HashMap::new(), theme);
    }

    /// Gives the files from `start` their diffs. `viewed` is what's marked
    /// viewed in this scope, `expanded` which files were open or folded
    /// before (the others fold when they're viewed).
    fn set_diffs(
        &mut self,
        start: usize,
        diffs: Vec<LoadedDiff>,
        viewed: &HashMap<String, String>,
        expanded: &HashMap<String, bool>,
        theme: &Arc<HighlightTheme>,
    ) {
        let count = diffs.len();
        for (file, diff) in self.files.iter_mut().skip(start).zip(diffs) {
            match diff {
                Ok(Loaded { diff, hash, syntax }) => {
                    let counted = !diff.is_binary && !diff.too_large;
                    file.change.is_binary = diff.is_binary;
                    file.change.added = counted.then_some(diff.added);
                    file.change.removed = counted.then_some(diff.removed);
                    file.diff = Some(diff);
                    file.hash = Some(hash);
                    file.syntax_theme = syntax.is_some().then(|| theme.clone());
                    file.syntax = syntax;
                }
                Err(error) => file.error = Some(error),
            }
            let viewed_at = viewed.get(&file.change.path);
            file.viewed = viewed_at.is_some() && viewed_at == file.hash.as_ref();
            file.changed_since_viewed = viewed_at.is_some() && !file.viewed;
            if file.changed_since_viewed && !expanded.contains_key(&file.change.path) {
                file.expanded = true;
            }
        }
        self.assign_comments_to(start..start + count);
    }

    fn rebuild_rows(&mut self) {
        self.navigator.files_changed();
        let mut rows = vec![Row::PageTop];
        for (index, file) in self.files.iter().enumerate() {
            rows.push(Row::FileHeader(index));
            if file.expanded {
                match &file.diff {
                    None => rows.push(Row::Notice(
                        index,
                        file.error.clone().unwrap_or_else(|| "Loading…".into()),
                    )),
                    Some(diff) if diff.is_binary => {
                        rows.push(Row::Notice(index, "Binary file, no diff shown".into()))
                    }
                    Some(diff) if diff.too_large => rows.push(Row::Notice(
                        index,
                        "File too large to display. Open it in the editor.".into(),
                    )),
                    Some(diff) if diff.hunks.is_empty() => {
                        rows.push(Row::Notice(index, "No textual changes".into()))
                    }
                    Some(diff) => {
                        // Comments whose lines changed float at the top.
                        rows.extend(self.outdated_rows(index));
                        for (h, hunk) in diff.hunks.iter().enumerate() {
                            rows.push(Row::HunkHeader(index, h));
                            let after = |l: usize| self.rows_after(index, h, l, &hunk.lines[l]);
                            match self.layout {
                                Layout::Unified => {
                                    for l in 0..hunk.lines.len() {
                                        rows.push(Row::Line(index, h, l));
                                        rows.extend(after(l));
                                    }
                                }
                                Layout::Split => {
                                    for (old, new) in split_pairs(&hunk.lines) {
                                        rows.push(Row::Split(index, h, old, new));
                                        rows.extend(old.map(after).unwrap_or_default());
                                        if new != old {
                                            rows.extend(new.map(after).unwrap_or_default());
                                        }
                                    }
                                }
                            }
                        }
                        if diff.truncated {
                            rows.push(Row::Notice(
                                index,
                                "Diff truncated: the file has more changes than shown. Stage or revert it as a whole file.".into(),
                            ));
                        }
                    }
                }
            }
            rows.push(Row::FileEnd(index));
        }
        if rows != self.rows {
            // Only the rows that changed, so the list stays where it was
            // scrolled (a comment added, a hunk staged).
            let prefix = rows
                .iter()
                .zip(&self.rows)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = rows[prefix..]
                .iter()
                .rev()
                .zip(self.rows[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            self.list.splice(
                prefix..self.rows.len() - suffix,
                rows.len() - prefix - suffix,
            );
            self.rows = rows;
        }
    }

    fn capabilities(&self) -> (bool, bool, bool) {
        match self.scope {
            DiffScope::Unstaged => (true, false, true),
            DiffScope::Staged => (false, true, false),
            _ => (false, false, false),
        }
    }

    pub fn set_scope(&mut self, scope: DiffScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.outgoing = false;
        self.files.clear();
        self.focused = None;
        self.rebuild_rows();
        self.refresh(cx);
    }

    /// `set_scope`, with the diffs shown staying until the new ones are
    /// there: History going from commit to commit doesn't flash.
    pub fn show_scope(&mut self, scope: DiffScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.outgoing = true;
        self.composer = None;
        self.editing = None;
        self.rebuild_rows();
        self.refresh(cx);
    }

    fn set_viewed(&mut self, index: usize, viewed: bool, cx: &mut Context<Self>) {
        let key = self.scope_key();
        let was_complete = !self.files.is_empty() && self.files.iter().all(|f| f.viewed);
        // Not the last scope's files still showing, nor one whose diff isn't
        // here yet: what's marked is the diff.
        let Some(file) = self
            .files
            .get_mut(index)
            .filter(|f| !self.outgoing && (f.diff.is_some() || f.error.is_some()))
        else {
            return;
        };
        file.viewed = viewed;
        file.changed_since_viewed = false;
        // Viewed files fold, as on GitHub.
        file.expanded = !viewed;
        let mut map = load_viewed(&key);
        match (viewed, file.hash.clone()) {
            (true, Some(hash)) => {
                map.insert(file.change.path.clone(), hash);
            }
            _ => {
                map.remove(&file.change.path);
            }
        }
        save_viewed(&key, &map);
        // The last file seen: remember "reviewed up to here" for the
        // scope menu's "Since my last review", as Swift does.
        if viewed && !was_complete && self.files.iter().all(|f| f.viewed) {
            crate::agents::send::mark_reviewed(&self.root);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn toggle_expanded(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(file) = self.files.get_mut(index) {
            file.expanded = !file.expanded;
            self.rebuild_rows();
            cx.notify();
        }
    }

    /// Stage, unstage or revert a whole file, or one hunk of it.
    fn act(&mut self, action: Action, index: usize, hunk: Option<usize>, cx: &mut Context<Self>) {
        let (stage, unstage, revert) = self.capabilities();
        let allowed = match action {
            Action::Stage => stage,
            Action::Unstage => unstage,
            Action::Revert => revert,
        };
        // The hunk's selected lines only, when it holds the selection.
        let lines = hunk.and_then(|h| self.selected_lines(index, h));
        let Some(file) = self.files.get_mut(index).filter(|f| allowed && !f.busy) else {
            return;
        };
        let whole_only = file.diff.as_ref().and_then(|d| d.whole_file_only());
        if let (Some(reason), Some(_)) = (whole_only, hunk) {
            self.message = Some(reason.to_string());
            cx.notify();
            return;
        }
        file.selection = None;
        let part = hunk.map(|h| {
            let selection = match &lines {
                Some(lines) => impulse_git::patch::PatchSelection::lines(lines, h),
                None => impulse_git::patch::PatchSelection::whole_hunks(&[h]),
            };
            let expected = file
                .diff
                .as_ref()
                .and_then(|d| d.hunk_ids.get(h))
                .map(|id| (h, id.clone()))
                .into_iter()
                .collect();
            (selection, expected)
        });
        // A file's own actions ask first or finish at once; a hunk's run.
        if part.is_some() {
            file.busy = true;
        }
        let request = ReviewGit {
            action,
            change: file.change.clone(),
            part,
            options: self.options,
        };
        cx.emit(ReviewEvent::Git(request));
        cx.notify();
    }

    /// A stage, unstage or revert the workbench ran has finished.
    pub fn git_done(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(file) = self.files.iter_mut().find(|f| f.change.path == path) {
            file.busy = false;
        }
        self.refresh(cx);
    }

    // MARK: Keys

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let m = &k.modifiers;
        // F3 / Shift+F3 step matches whether focus is in the Find bar or the diff list.
        if k.key == "f3" && !m.control && !m.alt && !m.platform {
            if self.find.is_some() {
                self.step_find(!m.shift, cx);
            } else if !self.last_find.text.is_empty() {
                self.open_find(window, cx);
                if m.shift {
                    self.step_find(false, cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        // Keys typed into a comment or find field belong to that field.
        if !self.focus.is_focused(window) {
            return;
        }
        // ⌘C copies the selected lines; ⌘Y stages, ⇧⌘Y unstages, ⌥⌘Z
        // reverts the focused hunk (Ctrl on Linux).
        let command = if cfg!(target_os = "macos") {
            m.platform && !m.control
        } else {
            m.control && !m.platform
        };
        if command {
            let handled = match (k.key.as_str(), m.shift, m.alt) {
                ("c", false, false) => self.copy_selection(cx),
                ("y", shift, false) => {
                    if let Some((file, hunk)) = self.focused {
                        let action = if shift {
                            Action::Unstage
                        } else {
                            Action::Stage
                        };
                        self.act(action, file, Some(hunk), cx);
                    }
                    true
                }
                ("z", false, true) => {
                    if let Some((file, hunk)) = self.focused {
                        self.act(Action::Revert, file, Some(hunk), cx);
                    }
                    true
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
            }
            return;
        }
        if m.control || m.alt || m.platform {
            return;
        }
        if k.key == "escape" {
            if self.find.is_some() {
                self.close_find(window, cx);
                cx.stop_propagation();
            } else if self.clear_selections(cx) {
                cx.stop_propagation();
            }
            return;
        }
        let key = k.key_char.clone().unwrap_or_else(|| k.key.clone());
        if self.press(&key, window, cx) {
            cx.stop_propagation();
        }
    }

    /// One of Review's letter keys; false when `key` isn't one.
    fn press(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let focused = self.focused;
        match key {
            "j" => self.move_hunk(1, cx),
            "k" => self.move_hunk(-1, cx),
            "n" => self.move_file(1, false, cx),
            "p" => self.move_file(-1, false, cx),
            "N" => self.move_file(1, true, cx),
            "s" | "u" | "x" => {
                if let Some((file, hunk)) = focused {
                    let action = match key {
                        "s" => Action::Stage,
                        "u" => Action::Unstage,
                        _ => Action::Revert,
                    };
                    self.act(action, file, Some(hunk), cx);
                }
            }
            "v" => {
                if let Some(viewed) = focused
                    .and_then(|(f, _)| self.files.get(f))
                    .map(|f| !f.viewed)
                {
                    let file = focused.map_or(0, |(f, _)| f);
                    self.set_viewed(file, viewed, cx);
                }
            }
            "o" => {
                if let Some((file, hunk)) = focused {
                    self.open(file, Some(hunk), cx);
                }
            }
            "c" => {
                if let Some((file, hunk)) = focused {
                    self.open_composer(file, hunk, None, window, cx);
                }
            }
            "t" | "T" | "/" => self.focus_filter(window, cx),
            "enter" | " " | "space" => {
                if let Some((file, _)) = focused {
                    self.toggle_expanded(file, cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The snapshot's `review-…` actions (the Swift `debugAction`): `split`,
    /// `keys=` letters, `select=path:hunk:from-to`, `comment=` text on the
    /// focused hunk, `reveal=` a path, `edit` the first comment,
    /// `composer`, `scope=uncommitted` or `scope=branch:<base>`.
    #[cfg(debug_assertions)]
    pub fn debug_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let index_of = |view: &Self, path: &str| {
            view.files
                .iter()
                .position(|f| f.change.path == path)
                .ok_or_else(|| format!("review: no file {path}"))
        };
        if action == "split" {
            self.layout = Layout::Split;
            self.rebuild_rows();
        } else if let Some(keys) = action.strip_prefix("keys=") {
            for key in keys.chars() {
                self.press(&key.to_string(), window, cx);
            }
        } else if let Some(spec) = action.strip_prefix("select=") {
            let parts: Vec<&str> = spec.split(':').collect();
            let [path, hunk, range] = parts.as_slice() else {
                return Err(format!("review: select={spec}"));
            };
            let f = index_of(self, path)?;
            let hunk: usize = hunk.parse().map_err(|_| format!("review: select={spec}"))?;
            let (from, to) = range.split_once('-').unwrap_or((range, range));
            let (from, to): (usize, usize) = (
                from.parse().map_err(|_| format!("review: select={spec}"))?,
                to.parse().map_err(|_| format!("review: select={spec}"))?,
            );
            self.toggle_line(f, hunk, from, false, cx);
            self.toggle_line(f, hunk, to, true, cx);
        } else if let Some(text) = action.strip_prefix("comment=") {
            let (f, h) = self
                .focused
                .ok_or("review: comment= needs a focused hunk")?;
            self.open_composer(f, h, None, window, cx);
            let input = self.composer.as_ref().map(|c| c.input.clone());
            if let Some(input) = input {
                input.update(cx, |input, cx| {
                    input.set_value(text.to_string(), window, cx)
                });
            }
            self.save_composer(window, cx);
        } else if let Some(path) = action.strip_prefix("reveal=") {
            let f = index_of(self, path)?;
            self.reveal_file(f, cx);
            let hunks = self.files[f].diff.as_ref().map_or(0, |d| d.hunks.len());
            if hunks > 0 {
                self.focused = Some((f, 0));
            }
        } else if action == "edit" {
            let id = self
                .files
                .iter()
                .flat_map(|f| &f.comments)
                .next()
                .map(|c| c.id.clone());
            let id = id.ok_or("review: no comment to edit")?;
            self.edit_comment(id, window, cx);
        } else if action == "composer" {
            let (f, h) = self
                .focused
                .ok_or("review: composer needs a focused hunk")?;
            self.open_composer(f, h, None, window, cx);
        } else if let Some(query) = action.strip_prefix("find=") {
            self.debug_find(query, window, cx);
        } else if action == "nav-toggle" {
            self.navigator_open = !self.navigator_open;
        } else if let Some(w) = action.strip_prefix("nav-width=") {
            let px_val: f32 = w.parse().map_err(|_| format!("review: nav-width={w}"))?;
            self.navigator_width = px_val.clamp(NAVIGATOR_MIN_USER_WIDTH, NAVIGATOR_MAX_USER_WIDTH);
        } else if action == "scope=uncommitted" {
            self.set_scope(DiffScope::Uncommitted, cx);
        } else if let Some(base) = action.strip_prefix("scope=branch:") {
            self.set_scope(
                DiffScope::Branch {
                    base: base.to_string(),
                },
                cx,
            );
        } else {
            return Err(format!("review: unknown action {action}"));
        }
        cx.notify();
        Ok(())
    }

    fn open(&mut self, index: usize, hunk: Option<usize>, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        let line = hunk.and_then(|h| {
            let hunk = file.diff.as_ref()?.hunks.get(h)?;
            let line = hunk
                .lines
                .iter()
                .find(|l| l.kind != DiffLineKind::Context)
                .or(hunk.lines.first())?;
            line.new_lineno.or(line.old_lineno)
        });
        let path = PathBuf::from(&self.root).join(&file.change.path);
        cx.emit(ReviewEvent::OpenFile(path, line));
    }

    fn move_hunk(&mut self, delta: i32, cx: &mut Context<Self>) {
        let mut stops: Vec<(usize, usize)> = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            if let (true, Some(diff)) = (file.expanded, &file.diff) {
                stops.extend((0..diff.hunks.len()).map(|h| (f, h)));
            }
        }
        if stops.is_empty() {
            return;
        }
        let next = match self
            .focused
            .and_then(|f| stops.iter().position(|s| *s == f))
        {
            Some(i) => (i as i32 + delta).clamp(0, stops.len() as i32 - 1) as usize,
            None if delta > 0 => 0,
            None => stops.len() - 1,
        };
        self.focused = Some(stops[next]);
        if let Some(row) = self
            .rows
            .iter()
            .position(|r| *r == Row::HunkHeader(stops[next].0, stops[next].1))
        {
            // A hunk above, or under the floating file header, goes just
            // below that header (Swift's `reveal` leaves it the room).
            let room = self.list.viewport_bounds().top() + px(FILE_HEADER_HEIGHT);
            let hidden = row < self.list.logical_scroll_top().item_ix
                || self
                    .list
                    .bounds_for_item(row)
                    .is_some_and(|b| b.top() < room);
            if hidden {
                self.list.scroll_to(gpui_kit::ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
                self.list.scroll_by(-px(FILE_HEADER_HEIGHT));
            } else {
                self.list.scroll_to_reveal_item(row);
            }
        }
        cx.notify();
    }

    fn move_file(&mut self, delta: i32, unviewed_only: bool, cx: &mut Context<Self>) {
        let count = self.files.len() as i32;
        let mut index =
            self.focused
                .map(|(f, _)| f as i32)
                .unwrap_or(if delta > 0 { -1 } else { count });
        for _ in 0..count {
            index += delta;
            if index < 0 || index >= count {
                return;
            }
            if !unviewed_only || !self.files[index as usize].viewed {
                self.reveal_file(index as usize, cx);
                return;
            }
        }
    }

    /// Scroll to the file at `path` (absolute), now or once it's loaded.
    pub fn reveal_path(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let relative = path
            .strip_prefix(&self.root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self.files.iter().position(|f| f.change.path == relative) {
            Some(index) if !self.loading => self.reveal_file(index, cx),
            _ => self.pending_reveal = Some(path.to_path_buf()),
        }
    }

    fn reveal_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let has_hunks = self.files[index]
            .diff
            .as_ref()
            .is_some_and(|d| !d.hunks.is_empty());
        self.focused = has_hunks.then_some((index, 0));
        if let Some(row) = self.rows.iter().position(|r| *r == Row::FileHeader(index)) {
            self.list.scroll_to(gpui_kit::ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    // MARK: Drawing

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let (added, removed) = self.files.iter().fold((0, 0), |(a, r), f| {
            let (fa, fr) = f
                .diff
                .as_ref()
                .map(|d| (d.added, d.removed))
                .unwrap_or((f.change.added.unwrap_or(0), f.change.removed.unwrap_or(0)));
            (a + fa, r + fr)
        });
        let viewed = self.files.iter().filter(|f| f.viewed).count();
        let count = self.files.len();
        let view = cx.entity().downgrade();
        let scope_menu = {
            let view = view.clone();
            let (root, base) = (self.root.clone(), self.base_branch.clone());
            let reviewed = self.reviewed.clone();
            move |_: &mut Window, _: &mut App| {
                let item = |menu: MenuSpec, label: String, scope: DiffScope| {
                    let view = view.clone();
                    menu.item(label, move |_, cx| {
                        let _ = view.update(cx, |v, cx| v.set_scope(scope.clone(), cx));
                    })
                };
                let mut menu = MenuSpec::new();
                menu = item(menu, "Unstaged changes".into(), DiffScope::Unstaged);
                menu = item(menu, "Staged changes".into(), DiffScope::Staged);
                menu = item(
                    menu,
                    "All uncommitted changes".into(),
                    DiffScope::Uncommitted,
                );
                if let Some(base) = &base {
                    menu = item(
                        menu.separator(),
                        format!("Compare with {base}"),
                        DiffScope::Branch { base: base.clone() },
                    );
                }
                menu = item(
                    menu.separator(),
                    "Last commit".into(),
                    DiffScope::Commit { sha: "HEAD".into() },
                );
                if let Some(turn) = crate::agents::checkpoints::last_turn_in_repo(&root) {
                    menu = item(
                        menu,
                        format!("Last agent turn ({})", turn.agent_name),
                        turn.scope(),
                    );
                }
                if let Some(review) = &reviewed {
                    let scope = DiffScope::Snapshot {
                        from: review.ref_name.clone(),
                        to: None,
                    };
                    menu = item(menu, scope_title(&scope), scope);
                }
                menu
            }
        };
        // Swift's: the current choice disabled, not checked.
        let context_menu = {
            let view = view.clone();
            let (current, default) = (self.options.context_lines, self.default_context);
            move |_: &mut Window, _: &mut App| {
                let mut steps = vec![default, 3, 10, 25, WHOLE_FILE];
                steps.sort();
                steps.dedup();
                steps.into_iter().fold(MenuSpec::new(), |menu, lines| {
                    let view = view.clone();
                    menu.item_enabled(context_title(lines), lines != current, move |_, cx| {
                        let _ = view.update(cx, |v, cx| {
                            v.options.context_lines = lines;
                            v.refresh(cx);
                        });
                    })
                })
            }
        };
        let segment = |id: &'static str, label: &'static str, selected: bool| {
            crate::workbench::chrome::segment(id, label, selected, p)
        };
        let title = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .min_w_0()
            .text_color(hsla(p.text))
            .child(icon("file-diff", 13., p.text))
            .child(
                div()
                    .max_w(px(180.))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .child(scope_title(&self.scope)),
            );
        // Swift's `ChromeMenuButton`s here: 4 either side, at least 22 square.
        let title = gpui_kit::component::button::Button::new("review-scope")
            .ghost()
            .compact()
            .px(px(4.))
            .h(px(22.))
            .min_w(px(22.))
            .tooltip("Choose what to compare")
            .child(title.child(icon("chevron-down", 10., p.text)))
            .dropdown(scope_menu);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(36.))
            .px(px(10.))
            .overflow_hidden()
            .bg(hsla(p.panel))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                crate::workbench::chrome::icon_button(
                    "toggle-navigator",
                    "panel-left",
                    if self.navigator_open {
                        "Hide file list"
                    } else {
                        "Show file list"
                    },
                    24.,
                    metrics::ICON,
                    self.navigator_open,
                    p,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.navigator_open = !view.navigator_open;
                    cx.notify();
                })),
            )
            .child(title)
            .when(count > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_secondary))
                        .child(format!("{count} file{}", if count == 1 { "" } else { "s" })),
                )
                .child(diff_stat(added, removed, p))
            })
            .when(self.loading, |d| {
                d.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child("Loading…"),
                )
            })
            .child(div().flex_1().min_w_0())
            .when(count > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(hsla(if viewed == count {
                            p.success
                        } else {
                            p.text_secondary
                        }))
                        .child(format!("{viewed}/{count} viewed")),
                )
            })
            .child(
                crate::workbench::chrome::segmented(p)
                    .child(
                        segment("unified", "Unified", self.layout == Layout::Unified).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.layout = Layout::Unified;
                                view.rebuild_rows();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        segment("split", "Split", self.layout == Layout::Split).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.layout = Layout::Split;
                                view.rebuild_rows();
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                crate::workbench::chrome::icon_button(
                    "whitespace",
                    "space",
                    if self.options.ignore_whitespace {
                        "Show whitespace changes"
                    } else {
                        "Hide whitespace changes"
                    },
                    24.,
                    metrics::ICON,
                    self.options.ignore_whitespace,
                    p,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.options.ignore_whitespace = !view.options.ignore_whitespace;
                    view.refresh(cx);
                })),
            )
            .child(
                gpui_kit::component::button::Button::new("context")
                    .ghost()
                    .compact()
                    .px(px(4.))
                    .h(px(22.))
                    .min_w(px(22.))
                    .tooltip(format!(
                        "Context: {}",
                        context_title(self.options.context_lines)
                    ))
                    .child(icon(
                        "chevrons-up-down",
                        13.,
                        if self.options.context_lines > self.default_context {
                            p.accent
                        } else {
                            p.text_secondary
                        },
                    ))
                    .dropdown(context_menu),
            )
            .child(self.comments_menu(window, cx))
            .child(
                crate::workbench::chrome::icon_button(
                    "show-changes",
                    "git-branch",
                    match impulse_kit::keybindings::display_for(
                        "show_changes",
                        &crate::settings::store::SettingsStore::get(cx).keybinding_overrides,
                        impulse_kit::keybindings::Platform::current(),
                    ) {
                        Some(key) => format!("Show Changes panel to commit ({key})"),
                        None => "Show Changes panel to commit".into(),
                    },
                    24.,
                    metrics::ICON,
                    false,
                    p,
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ReviewEvent::ShowChanges))),
            )
            .child(
                crate::workbench::chrome::icon_button(
                    "refresh",
                    "refresh-cw",
                    "Refresh",
                    24.,
                    metrics::ICON,
                    false,
                    p,
                )
                .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
            )
    }

    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Every row spans the list, its card inset from the edges.
        div()
            .w_full()
            .px(px(CARD_INSET))
            .child(self.row_content(index, window, cx))
            .into_any_element()
    }

    fn row_content(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let colors = self.colors.clone();
        let card = |d: gpui_kit::Div| {
            d.w_full()
                .border_l_1()
                .border_r_1()
                .border_color(hsla(colors.border))
                .bg(hsla(colors.page))
        };
        match row {
            Row::PageTop => div().h(px(10.)).into_any_element(),
            Row::FileHeader(f) => self.file_header(f, cx),
            // An open card ends in a 6 high rounded bottom; a folded one
            // is all header (`ReviewRowView.drawBackground`).
            Row::FileEnd(f) => div()
                .h(px(12.))
                .when(self.files.get(f).is_some_and(|f| f.expanded), |d| {
                    d.child(
                        div()
                            .h(px(6.))
                            .border_l_1()
                            .border_r_1()
                            .border_b_1()
                            .border_color(hsla(colors.border))
                            .rounded_b(px(6.))
                            .bg(hsla(colors.page)),
                    )
                })
                .into_any_element(),
            Row::Notice(_, text) => card(div())
                .h(px(42.))
                .flex()
                .items_center()
                // Swift's 16 from the card's edge, its border included.
                .px(px(15.))
                .text_size(px(12.))
                .text_color(hsla(colors.text2))
                .child(text)
                .into_any_element(),
            Row::HunkHeader(f, h) => {
                let header = self.files[f]
                    .diff
                    .as_ref()
                    .and_then(|d| d.hunks.get(h))
                    // Its function context is the file's own text: written
                    // out where it hides or reorders characters.
                    .map(|h| impulse_kit::hidden_text::revealed(&h.header))
                    .unwrap_or_default();
                let focused = self.focused == Some((f, h));
                let diff = self.files[f].diff.as_ref();
                let whole_only = diff.is_some_and(|d| d.whole_file_only().is_some());
                let (can_stage, can_unstage, can_revert) = self.capabilities();
                let (stage, unstage, revert) = if whole_only {
                    (false, false, false)
                } else {
                    (can_stage, can_unstage, can_revert)
                };
                let busy = self.files[f].busy;
                let selected = self.selected_lines(f, h).map_or(0, |l| l.len());
                let what = match selected {
                    0 => "hunk".to_string(),
                    1 => "1 line".to_string(),
                    n => format!("{n} lines"),
                };
                let mut actions = div().flex().items_center().gap(px(6.));
                let p = &self.palette;
                if whole_only && (can_stage || can_unstage || can_revert) {
                    actions = actions.child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child("Whole file only"),
                    );
                }
                let button = |id: &'static str, label: String, kind: ButtonKind| {
                    action_button(id, label, kind, p)
                };
                if !busy {
                    if stage {
                        actions = actions.child(
                            button("stage-hunk", format!("Stage {what}"), ButtonKind::Primary)
                                .tooltip(help(format!(
                                    "Stage (s / {})",
                                    command_key(false, false, "y")
                                )))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.act(Action::Stage, f, Some(h), cx)
                                })),
                        );
                    }
                    if unstage {
                        actions = actions.child(
                            button(
                                "unstage-hunk",
                                format!("Unstage {what}"),
                                ButtonKind::Primary,
                            )
                            .tooltip(help(format!(
                                "Unstage (u / {})",
                                command_key(true, false, "y")
                            )))
                            .on_click(cx.listener(
                                move |v, _, _, cx| v.act(Action::Unstage, f, Some(h), cx),
                            )),
                        );
                    }
                    if revert {
                        actions = actions.child(
                            button("revert-hunk", format!("Revert {what}"), ButtonKind::Danger)
                                .tooltip(help(format!(
                                    "Revert in the working tree (x / {})",
                                    command_key(false, true, "z")
                                )))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.act(Action::Revert, f, Some(h), cx)
                                })),
                        );
                    }
                }
                actions = actions.child(self.hunk_comment_button(f, h, cx));
                card(div())
                    .id(("hunk", index))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    // `ReviewHunkHeaderRow`: 10 and 8 from the card's edges,
                    // whose 1 pt borders are counted in.
                    .pl(px(9.))
                    .pr(px(7.))
                    .relative()
                    // No line above a later hunk: Swift's row draws one, but
                    // the header's own background covers it.
                    .bg(hsla(colors.hunk_header))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.focused = Some((f, h));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family(self.font_family.clone())
                            .text_size(px(self.font_size - 1.))
                            .text_color(hsla(colors.text3))
                            .child(header),
                    )
                    .child(actions)
                    // The focused hunk's bar, inside the card's border, as
                    // its lines draw theirs.
                    .when(focused, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .w(px(2.))
                                .h_full()
                                .bg(hsla(colors.accent)),
                        )
                    })
                    .into_any_element()
            }
            Row::Line(f, h, l) => {
                self.ensure_syntax(f, cx);
                // The next file's too, so its colors are there when it's
                // scrolled to.
                self.ensure_syntax(f + 1, cx);
                self.line_row(f, h, &[(Some(l), Side::Single)], cx)
            }
            Row::Split(f, h, old, new) => {
                self.ensure_syntax(f, cx);
                self.ensure_syntax(f + 1, cx);
                self.line_row(f, h, &[(old, Side::Old), (new, Side::New)], cx)
            }
            Row::OutdatedTitle(_) => self.outdated_title_row(),
            Row::Comment(f, id) => self.comment_row(f, &id, cx),
            Row::Composer(_) => self.composer_row(cx),
        }
    }

    /// Has file `f`'s syntax colors worked out in the background, the first
    /// time it's drawn and after the theme changed (the old ones stay until
    /// the new are there).
    fn ensure_syntax(&mut self, f: usize, cx: &mut Context<Self>) {
        let theme = highlight_theme(cx);
        let Some(file) = self.files.get_mut(f) else {
            return;
        };
        let asked = file.syntax_theme.as_ref();
        if asked.is_some_and(|asked| Arc::ptr_eq(asked, &theme)) {
            return;
        }
        let Some(diff) = file.diff.clone() else {
            return;
        };
        file.syntax_theme = Some(theme.clone());
        let task = {
            let (diff, theme) = (diff.clone(), theme.clone());
            cx.background_spawn(async move { Arc::new(syntax::highlight(&diff, &theme)) })
        };
        cx.spawn(async move |this, cx| {
            let colors = task.await;
            let _ = this.update(cx, |view, cx| {
                let same =
                    |a: &Option<Arc<FileDiff>>| a.as_ref().is_some_and(|a| Arc::ptr_eq(a, &diff));
                // The diff may have moved in the list, or changed since.
                for file in view.files.iter_mut().filter(|f| same(&f.diff)) {
                    let asked = file.syntax_theme.as_ref();
                    if asked.is_some_and(|asked| Arc::ptr_eq(asked, &theme)) {
                        file.syntax = Some(colors.clone());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn file_header(&self, f: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let file = &self.files[f];
        // Written out where a name hides or reorders characters.
        let path = &impulse_kit::hidden_text::revealed(&file.change.path);
        let (dir, name) = match path.rfind('/') {
            Some(i) => (format!("{}/", &path[..i]), path[i + 1..].to_string()),
            None => (String::new(), path.clone()),
        };
        let (added, removed) = file.diff.as_ref().map(|d| (d.added, d.removed)).unwrap_or((
            file.change.added.unwrap_or(0),
            file.change.removed.unwrap_or(0),
        ));
        let (stage, unstage, revert) = self.capabilities();
        let viewed = file.viewed;
        let expanded = file.expanded;
        let can_edit_diff = stage && file.change.status != ChangeStatus::Deleted;
        let relative_path = file.change.path.clone();
        let view = cx.entity().downgrade();
        let plain = |id: &'static str, label: &'static str, tip: &'static str| {
            action_button(id, label, ButtonKind::Plain, p).tooltip(help(tip))
        };
        let action =
            |id: &'static str, label: &'static str, kind: ButtonKind, tip: &'static str| {
                action_button(id, label, kind, p).tooltip(help(tip))
            };
        let header_hover = self.colors.header.mix(self.colors.text, 0.04);
        div()
            .id(("file-header", f))
            .w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(8.))
            // `ReviewFileHeaderRow`: 10 and 8 from the card's edges, its
            // border counted in.
            .pl(px(9.))
            .pr(px(7.))
            .bg(hsla(self.colors.header))
            .cursor_pointer()
            .hover(move |s| s.bg(hsla(header_hover)))
            .border_1()
            .border_color(hsla(self.colors.border))
            // A folded file's header is its whole card.
            .when(expanded, |d| d.rounded_t(px(8.)))
            .when(!expanded, |d| d.rounded(px(8.)))
            .on_click(cx.listener(move |v, _, _, cx| v.toggle_expanded(f, cx)))
            .child(icon(
                if file.expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.,
                p.text_tertiary,
            ))
            .child(status_letter(file.change.status, p))
            // A long path gives up its start, never the file's name (Swift
            // truncates the head).
            .child(
                div()
                    .id(("file-path", f))
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .tooltip(help(path.clone()))
                    .when_some(
                        file.change
                            .old_path
                            .as_deref()
                            .map(impulse_kit::hidden_text::revealed),
                        |d, old| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis_start()
                                    .text_color(hsla(p.text_tertiary))
                                    .line_through()
                                    .child(old),
                            )
                            .child(
                                div().flex_none().px(px(4.)).child(icon(
                                    "chevron-right",
                                    10.,
                                    p.text_tertiary,
                                )),
                            )
                        },
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .text_color(hsla(p.text_tertiary))
                            .child(dir),
                    )
                    .child(div().flex_none().text_color(hsla(p.text)).child(name)),
            )
            .when(file.changed_since_viewed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(10.))
                        .text_color(hsla(p.warning))
                        .child("changed since viewed"),
                )
            })
            .child(div().flex_1())
            .child(if file.diff.as_ref().is_some_and(|d| d.is_binary) {
                div()
                    .flex_none()
                    .font_family("JetBrains Mono")
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .child("binary")
                    .into_any_element()
            } else {
                stat(added, removed, p).into_any_element()
            })
            .child(
                div()
                    .id(("viewed", f))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .px(px(6.))
                    .h(px(22.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.hover)))
                    .tooltip(help("Mark as viewed (v)"))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.set_viewed(f, !viewed, cx)
                    }))
                    .child(viewed_checkbox(viewed, p))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_secondary))
                            .child("Viewed"),
                    ),
            )
            .when(stage && !file.busy, |d| {
                d.child(
                    action("stage-file", "Stage", ButtonKind::Primary, "Stage file").on_click(
                        cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.act(Action::Stage, f, None, cx)
                        }),
                    ),
                )
            })
            .when(unstage && !file.busy, |d| {
                d.child(
                    action(
                        "unstage-file",
                        "Unstage",
                        ButtonKind::Primary,
                        "Unstage file",
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.act(Action::Unstage, f, None, cx)
                    })),
                )
            })
            .when(revert && !file.busy, |d| {
                d.child(
                    action(
                        "revert-file",
                        "Revert",
                        ButtonKind::Danger,
                        "Discard changes to this file",
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.act(Action::Revert, f, None, cx)
                    })),
                )
            })
            .when(can_edit_diff, |d| {
                d.child(
                    plain(
                        "edit-diff",
                        "Edit Diff",
                        "Edit the file beside its staged version",
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.open_diff(f, cx)
                    })),
                )
            })
            .child(
                plain("open-file", "Open", "Open file (o)").on_click(cx.listener(
                    move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.open(f, Some(0), cx)
                    },
                )),
            )
            // Swift's `ReviewFileHeaderRow.contextMenu`.
            .right_click_menu(move |_, _| {
                let item = |act: fn(&mut ReviewView, usize, &mut Context<ReviewView>)| {
                    let view = view.clone();
                    move |_: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |v, cx| act(v, f, cx));
                    }
                };
                // The repository-relative path, as Swift's review copies it.
                let copied = relative_path.clone();
                let mut menu = MenuSpec::new()
                    .item("Copy Path", move |_, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()))
                    })
                    .item("Open File", item(|v, f, cx| v.open(f, Some(0), cx)));
                if can_edit_diff {
                    menu = menu.item("Open in Diff Editor", item(|v, f, cx| v.open_diff(f, cx)));
                }
                menu.separator().item(
                    if expanded { "Collapse" } else { "Expand" },
                    item(|v, f, cx| v.toggle_expanded(f, cx)),
                )
            })
            .into_any_element()
    }

    /// Edit Diff: the file in the editor's Diff View.
    fn open_diff(&mut self, f: usize, cx: &mut Context<Self>) {
        if let Some(file) = self.files.get(f) {
            let path = PathBuf::from(&self.root).join(&file.change.path);
            cx.emit(ReviewEvent::OpenDiff(path));
        }
    }

    /// A diff line (unified), or an old and a new one side by side (split).
    fn line_row(
        &self,
        f: usize,
        h: usize,
        sides: &[(Option<usize>, Side)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = &self.colors;
        let Some(hunk) = self.files[f].diff.as_ref().and_then(|d| d.hunks.get(h)) else {
            return div().into_any_element();
        };
        let line_height = (self.font_size * 1.6).max(19.).ceil();
        // Five of the gutter font's digits and a margin, and the +/− column
        // (`ReviewMetrics`; a monospace digit is 0.6 em).
        let gutter_width = ((self.font_size - 1.) * 0.6 * 5.0 + 12.0).ceil().max(46.);
        let marker_width = (self.font_size * 0.6 + 8.0).ceil().max(18.);
        let focused = self.focused == Some((f, h));
        let busy = self.files[f].busy;
        // Long lines wrap (Swift's character-wrapped rows): a row is as tall
        // as its longest side.
        let mut row = div()
            .w_full()
            .min_h(px(line_height))
            .line_height(px(line_height))
            .flex()
            .border_l_1()
            .border_r_1()
            .border_color(hsla(colors.border))
            .bg(hsla(colors.page))
            .relative()
            .font_family(self.font_family.clone())
            .text_size(px(self.font_size));
        for (i, (index, side)) in sides.iter().enumerate() {
            let line = index
                .and_then(|l| hunk.lines.get(l))
                .filter(|line| match side {
                    Side::Old => line.kind != DiffLineKind::Added,
                    Side::New => line.kind != DiffLineKind::Removed,
                    Side::Single => true,
                });
            // Split's halves meet with no line between them (Swift's
            // `DiffLineCellView` draws none).
            let mut column = div().flex().flex_1().min_w_0().overflow_hidden();
            let Some(line) = line else {
                // Nothing on this side of a split row: hatched, as Swift's
                // `drawHatch`, the old side's 1 pt short of the middle.
                let (hatch, inset) = (hsla(colors.hover), if i == 0 { 1. } else { 0. });
                row = row.child(
                    column.relative().child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| paint_hatch(bounds, inset, hatch, window),
                        )
                        .absolute()
                        .inset_0(),
                    ),
                );
                continue;
            };
            let (tint, word, marker, marker_color) = match line.kind {
                DiffLineKind::Added => {
                    (Some(colors.added_bg), colors.added_word, "+", colors.added)
                }
                DiffLineKind::Removed => (
                    Some(colors.removed_bg),
                    colors.removed_word,
                    "−",
                    colors.removed,
                ),
                DiffLineKind::Context => (None, colors.hover, " ", colors.text3),
            };
            if let Some(tint) = tint {
                column = column.bg(hsla(tint));
            }
            let numbers: Vec<Option<u32>> = match side {
                Side::Single => vec![line.old_lineno, line.new_lineno],
                Side::Old => vec![line.old_lineno],
                Side::New => vec![line.new_lineno],
            };
            // The gutter: numbers and marker. A click there selects a
            // changed line (Shift: extends); elsewhere it focuses the hunk.
            let selectable = line.kind != DiffLineKind::Context && !busy;
            let mut gutter = div().id(("gutter", i)).flex_none().flex();
            for (g, number) in numbers.into_iter().enumerate() {
                // Swift's first gutter starts at the card's edge, under its
                // border; here the border takes the room, so it's 1 narrower
                // and the numbers and code sit where Swift's do.
                let width = if i == 0 && g == 0 {
                    gutter_width - 1.
                } else {
                    gutter_width
                };
                gutter = gutter.child(
                    div()
                        .flex_none()
                        .w(px(width))
                        .h(px(line_height))
                        .pr(px(8.))
                        .flex()
                        .justify_end()
                        .items_center()
                        .text_size(px(self.font_size - 1.))
                        .text_color(hsla(colors.text3))
                        .child(number.map(|n| n.to_string()).unwrap_or_default()),
                );
            }
            gutter = gutter.child(
                div()
                    .flex_none()
                    .w(px(marker_width))
                    .h(px(line_height))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_color(hsla(marker_color))
                    .child(marker),
            );
            if let (Some(l), true) = (*index, selectable) {
                gutter = gutter
                    .cursor_pointer()
                    .hover(|d| d.bg(hsla(colors.hover)))
                    .on_click(cx.listener(move |v, event: &gpui_kit::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        v.toggle_line(f, h, l, event.modifiers().shift, cx);
                    }));
            }
            if index.is_some_and(|l| self.is_selected(f, h, l)) {
                column = column.relative().child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(colors.accent).opacity(0.22))
                        .child(div().w(px(3.)).h_full().bg(hsla(colors.accent))),
                );
            }
            // `ReviewMetrics.codeTrailing`: 12 after the code on each side.
            let find_spans = index
                .map(|l| self.find_spans_for(f, h, l))
                .unwrap_or_default();
            column = column.child(gutter).child(
                div().flex_1().min_w_0().pr(px(12.)).child(code_text(
                    line,
                    &self.font_family,
                    px(self.font_size),
                    px(line_height),
                    colors.text,
                    word,
                    colors.accent,
                    &find_spans,
                    index
                        .and_then(|l| self.files[f].syntax.as_ref()?.hunks.get(h)?.get(l))
                        .map_or(&[][..], |colors| colors.as_slice()),
                )),
            );
            if let (Some(l), false) = (index, busy) {
                column = column
                    .relative()
                    .group(LINE_GROUP)
                    .child(self.gutter_comment_button(f, h, *l, i, cx));
            }
            let column = match index {
                Some(l) => {
                    let (l, view) = (*l, cx.entity().downgrade());
                    column
                        .id(("line", i))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.focused = Some((f, h));
                            cx.notify();
                        }))
                        .right_click_menu(move |_, cx| {
                            let Some(entity) = view.upgrade() else {
                                return MenuSpec::new();
                            };
                            entity.read(cx).line_menu(f, h, l, view.clone())
                        })
                        .into_any_element()
                }
                None => column.into_any_element(),
            };
            row = row.child(column);
        }
        if focused {
            row = row.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(2.))
                    .h_full()
                    .bg(hsla(colors.accent)),
            );
        }
        row.into_any_element()
    }
}

/// Swift's `drawHatch`: 1 pt lines at 45°, rising to the right, 5 apart,
/// each starting a row's height left of the last, clipped to the side (less
/// `inset` at its right end).
fn paint_hatch(bounds: gpui_kit::Bounds<Pixels>, inset: f32, color: Hsla, window: &mut Window) {
    let mut area = bounds;
    area.size.width -= px(inset);
    let (top, bottom) = (area.origin.y, area.origin.y + area.size.height);
    let height = area.size.height;
    let mask = gpui_kit::ContentMask { bounds: area };
    window.with_content_mask(Some(mask), |window| {
        let mut path = gpui_kit::PathBuilder::stroke(px(1.));
        let mut x = area.origin.x - height;
        while x < area.origin.x + area.size.width {
            path.move_to(gpui_kit::point(x, bottom));
            path.line_to(gpui_kit::point(x + height, top));
            x += px(5.);
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    });
}

#[derive(Clone, Copy)]
enum Side {
    Single,
    Old,
    New,
}

/// A line's code in the editor font: syntax colors (byte ranges of its
/// content), its word-level changes highlighted (spans are UTF-16 offsets)
/// unless they cover most of it, tabs as four spaces, wrapped at any
/// character (`CodeText`).
#[allow(clippy::too_many_arguments)]
fn code_text(
    line: &DiffLine,
    family: &SharedString,
    font_size: Pixels,
    line_height: Pixels,
    text: KitRgba,
    word: KitRgba,
    accent: KitRgba,
    find_spans: &[(std::ops::Range<usize>, bool)],
    syntax: &[(std::ops::Range<usize>, Hsla)],
) -> CodeText {
    let font = gpui_kit::font(family.clone());
    // A line changed through most of its length shows no word changes
    // (they'd only repeat the line's tint), as in the Swift app.
    let length: u32 = line.content.encode_utf16().count() as u32;
    let covered: u32 = line
        .spans
        .iter()
        .map(|s| s.end.saturating_sub(s.start))
        .sum();
    let spans = if length > 0 && covered as f32 / length as f32 > 0.6 {
        &[][..]
    } else {
        &line.spans[..]
    };
    let mut shown = String::with_capacity(line.content.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut units = 0u32;
    // The colors are in order and don't overlap, so one walks along them.
    let mut colors = syntax.iter().peekable();
    let plain = hsla(text);
    for (byte, ch) in line.content.char_indices() {
        while colors.next_if(|(r, _)| r.end <= byte).is_some() {}
        let color = colors
            .peek()
            .filter(|(r, _)| r.start <= byte)
            .map_or(plain, |(_, c)| *c);
        let find_hit = find_spans
            .iter()
            .find(|(r, _)| r.start <= byte && byte < r.end)
            .map(|(_, current)| *current);
        let changed = spans.iter().any(|s| s.start <= units && units < s.end);
        let background = match find_hit {
            Some(true) => Some(hsla(accent.opacity(0.48))),
            Some(false) => Some(hsla(accent.opacity(0.22))),
            None => changed.then(|| hsla(word)),
        };
        units += ch.len_utf16() as u32;
        let before = shown.len();
        if ch == '\t' {
            shown.push_str("    ");
        } else {
            // Bidirectional overrides and invisible characters written out:
            // drawn as they are, they'd show code other than what it is.
            impulse_kit::hidden_text::push_revealed(&mut shown, ch);
        }
        let len = shown.len() - before;
        match runs.last_mut() {
            Some(run) if run.color == color && run.background_color == background => run.len += len,
            _ => runs.push(TextRun {
                len,
                font: font.clone(),
                color,
                background_color: background,
                underline: None,
                strikethrough: None,
            }),
        }
    }
    CodeText {
        text: shown.into(),
        runs,
        font_size,
        line_height,
    }
}

/// A diff line's code wrapped at any character, as Swift's
/// `DiffLineCellView` wraps (GPUI's own wrapping breaks only between
/// words, and a zero-width space between characters doesn't help: CoreText
/// gives it no glyph, and GPUI looks for breaks among the glyphs). The line
/// is shaped once and cut where a glyph would cross the width, each row
/// starting flush at the code column.
struct CodeText {
    text: SharedString,
    runs: Vec<TextRun>,
    font_size: Pixels,
    line_height: Pixels,
}

/// Where each row after the first starts (byte offsets into the line), for
/// `width`: before the first glyph that would end past it.
fn char_breaks(line: &gpui_kit::ShapedLine, width: Pixels) -> Vec<usize> {
    let glyphs: Vec<(usize, Pixels)> = line
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|g| (g.index, g.position.x)))
        .collect();
    let mut breaks = Vec::new();
    let mut row_start = (0usize, px(0.));
    for (n, &(index, x)) in glyphs.iter().enumerate() {
        let right = glyphs.get(n + 1).map_or(line.width, |&(_, x)| x);
        if right - row_start.1 > width && index > row_start.0 {
            breaks.push(index);
            row_start = (index, x);
        }
    }
    breaks
}

impl IntoElement for CodeText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui_kit::Element for CodeText {
    type RequestLayoutState = gpui_kit::ShapedLine;
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (gpui_kit::LayoutId, gpui_kit::ShapedLine) {
        let line =
            window
                .text_system()
                .shape_line(self.text.clone(), self.font_size, &self.runs, None);
        let line_height = self.line_height;
        let measured = line.clone();
        let layout = window.request_measured_layout(
            gpui_kit::Style::default(),
            move |known, available, _, _| {
                let width = known.width.or(match available.width {
                    gpui_kit::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let rows = width.map_or(1, |width| char_breaks(&measured, width).len() + 1);
                gpui_kit::Size {
                    width: width.map_or(measured.width, |w| w.min(measured.width)),
                    height: line_height * rows as f32,
                }
            },
        );
        (layout, line)
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut gpui_kit::ShapedLine,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: gpui_kit::Bounds<Pixels>,
        line: &mut gpui_kit::ShapedLine,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // By the width the line was given: its own when it fits, so
        // only a line wider than its column breaks.
        let width = if line.width <= bounds.size.width {
            line.width
        } else {
            bounds.size.width
        };
        let mut rows = Vec::new();
        let mut rest = line.clone();
        let mut taken = 0;
        for at in char_breaks(line, width) {
            let (row, after) = rest.split_at(at - taken);
            rows.push(row);
            rest = after;
            taken = at;
        }
        rows.push(rest);
        let origin =
            |n: usize| bounds.origin + gpui_kit::point(px(0.), self.line_height * n as f32);
        for (n, row) in rows.iter().enumerate() {
            row.paint_background(
                origin(n),
                self.line_height,
                gpui_kit::TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
        }
        for (n, row) in rows.iter().enumerate() {
            row.paint(
                origin(n),
                self.line_height,
                gpui_kit::TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
        }
    }
}

fn status_letter(status: ChangeStatus, p: &ChromePalette) -> impl IntoElement {
    let color = match status {
        ChangeStatus::Added | ChangeStatus::Untracked => p.git_added,
        ChangeStatus::Deleted => p.git_deleted,
        ChangeStatus::Renamed => p.git_renamed,
        ChangeStatus::Conflicted => p.git_conflict,
        _ => p.git_modified,
    };
    // `ReviewStatusLetter`: bold 10.5 centred in 12.
    div()
        .w(px(12.))
        .flex_none()
        .flex()
        .justify_center()
        .font_family("JetBrains Mono")
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(hsla(color))
        .child(status.letter())
}

/// The header's `DiffStat`: mono 11, 4 apart, no "+0" beside a removal.
fn diff_stat(added: usize, removed: usize, p: &ChromePalette) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .whitespace_nowrap()
        .gap(px(4.))
        .font_family("JetBrains Mono")
        .text_size(px(11.))
        .when(added > 0 || removed == 0, |d| {
            d.child(
                div()
                    .text_color(hsla(p.git_added))
                    .child(format!("+{added}")),
            )
        })
        .when(removed > 0, |d| {
            d.child(
                div()
                    .text_color(hsla(p.git_deleted))
                    .child(format!("−{removed}")),
            )
        })
}

/// `ReviewStat`: mono 10.5, 4 apart.
fn stat(added: usize, removed: usize, p: &ChromePalette) -> impl IntoElement {
    div()
        .flex()
        .gap(px(4.))
        .font_family("JetBrains Mono")
        .text_size(px(10.5))
        .child(
            div()
                .text_color(hsla(p.git_added))
                .child(format!("+{added}")),
        )
        .when(removed > 0, |d| {
            d.child(
                div()
                    .text_color(hsla(p.git_deleted))
                    .child(format!("−{removed}")),
            )
        })
}

impl ReviewView {
    /// The file at the top of the diff, just under where its floating
    /// header sits (Swift's `reviewTopFileChanged`).
    fn top_file(&self) -> Option<usize> {
        let below = self.list.viewport_bounds().top() + px(FILE_HEADER_HEIGHT + 2.);
        let mut ix = self.list.logical_scroll_top().item_ix;
        while ix + 1 < self.rows.len()
            && self
                .list
                .bounds_for_item(ix)
                .is_some_and(|b| b.bottom() <= below)
        {
            ix += 1;
        }
        match self.rows.get(ix) {
            Some(Row::PageTop) | None => self.rows.get(1).and_then(Row::file),
            Some(row) => row.file(),
        }
    }

    /// How far the next file's header has pushed the floating one up.
    fn floating_shift(&self) -> Pixels {
        let after = self.list.logical_scroll_top().item_ix + 1;
        let viewport = self.list.viewport_bounds();
        self.rows
            .get(after..)
            .unwrap_or_default()
            .iter()
            .position(|r| matches!(r, Row::FileHeader(_)))
            .and_then(|n| self.list.bounds_for_item(after + n))
            .map_or(px(0.), |next| {
                (next.top() - viewport.top() - px(FILE_HEADER_HEIGHT)).min(px(0.))
            })
    }

    /// Put after the list: the view is drawn once more when laying the list
    /// out moved what's drawn from its scrolling (the floating header, the
    /// navigator's file), which went by the frame before. The pane keeps the
    /// view as drawn, so no later frame would put it right.
    fn settle_scroll(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scrolled = |view: &Self| {
            let top = view.list.logical_scroll_top();
            let at = (top.item_ix, top.offset_in_item);
            (at, view.top_file(), view.floating_shift())
        };
        let (drawn, view) = (scrolled(self), cx.entity());
        canvas(
            move |_, _, cx| {
                if scrolled(view.read(cx)) != drawn {
                    // A notify while drawing asks for no frame.
                    App::defer(cx, move |cx| view.update(cx, |_, cx| cx.notify()));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// A copy of the header of the file scrolled into, pinned over the
    /// list's top, as Swift's table floats its group rows; the next file's
    /// header pushes it up as it arrives.
    fn floating_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let top = self.list.logical_scroll_top();
        let f = match self.rows.get(top.item_ix)? {
            Row::FileHeader(_) if top.offset_in_item <= px(0.) => return None,
            row => row.file()?,
        };
        let shift = self.floating_shift();
        Some(
            div()
                .id("review-floating-header")
                .absolute()
                .left_0()
                .right_0()
                .top(shift)
                .px(px(CARD_INSET))
                .bg(hsla(self.colors.page))
                .child(self.file_header(f, cx))
                .into_any_element(),
        )
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_if_stale(cx);
        if self.dragging_nav && !cx.has_active_drag() {
            self.dragging_nav = false;
        }
        let p = self.palette.clone();
        // By the view's own width (the window's until it's been laid out).
        let width = self.width.get().unwrap_or(window.viewport_size().width);
        let wide = width >= px(NAVIGATOR_MIN_WIDTH);
        let measure = {
            let (cell, view) = (self.width.clone(), cx.entity_id());
            canvas(
                move |bounds, _, cx| {
                    cell.set(Some(bounds.size.width));
                    if (bounds.size.width >= px(NAVIGATOR_MIN_WIDTH)) != wide {
                        cx.notify(view);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let body: AnyElement = match &self.message {
            Some(message) if self.files.is_empty() => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(p.text_secondary))
                .child(message.clone())
                .into_any_element(),
            _ => div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(list(self.list.clone(), cx.processor(Self::render_row)).size_full())
                .children(self.floating_header(cx))
                .child(self.settle_scroll(cx))
                .vertical_scrollbar(&self.list)
                .into_any_element(),
        };
        let show_nav = self.navigator_open && wide && !self.files.is_empty();
        div()
            .id("review")
            .key_context("Review")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(self.colors.page))
            .child(measure)
            .child(self.header(window, cx))
            .when_some(self.find.as_ref(), |d, find| d.child(find.render(&p, cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .on_drag_move(cx.listener(Self::drag_navigator))
                    .when(show_nav, |d| {
                        d.child(self.navigator(window, cx))
                            .child(self.navigator_divider(cx))
                    })
                    .child(body),
            )
            .when_some(
                self.message.clone().filter(|_| !self.files.is_empty()),
                |d, message| {
                    d.child(
                        div()
                            .px(px(12.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(hsla(p.danger))
                            .child(message),
                    )
                },
            )
    }
}

struct NavDivider;

struct NoNavPreview;

impl Render for NoNavPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl ReviewView {
    /// Resizable 1pt hairline with a deferred 7px drag grip between the file
    /// navigator and the diff body. Double-click resets width to
    /// `NAVIGATOR_WIDTH`; the 2px accent indicator stays visible on hover and
    /// while dragging.
    fn navigator_divider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let dragging = self.dragging_nav;
        let view = cx.entity().downgrade();
        let line = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(NAVIGATOR_DIVIDER_GRIP / 2. - 1.))
            .w(px(2.))
            .bg(hsla(p.accent.opacity(0.8)))
            .when(!dragging, |d| {
                d.invisible()
                    .group_hover("review-nav-divider", |s| s.visible())
            });
        div()
            .relative()
            .flex_none()
            .w(px(1.))
            .h_full()
            .bg(hsla(p.hairline))
            .child(
                gpui_kit::deferred(
                    div()
                        .id("review-nav-divider")
                        .group("review-nav-divider")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(-(NAVIGATOR_DIVIDER_GRIP - 1.) / 2.))
                        .w(px(NAVIGATOR_DIVIDER_GRIP))
                        .cursor_col_resize()
                        .on_drag(NavDivider, move |_, _, _, cx| {
                            let _ = view.update(cx, |v, cx| {
                                v.dragging_nav = true;
                                cx.notify();
                            });
                            let release_view = view.clone();
                            cx.new(move |cx| {
                                cx.on_release(move |_: &mut NoNavPreview, cx| {
                                    let _ = release_view.update(cx, |v, cx| {
                                        v.dragging_nav = false;
                                        cx.notify();
                                    });
                                })
                                .detach();
                                NoNavPreview
                            })
                        })
                        .on_click(cx.listener(|view, event: &gpui_kit::ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                view.navigator_width = NAVIGATOR_WIDTH;
                                cx.notify();
                            }
                        }))
                        .child(line),
                )
                .with_priority(1),
            )
    }

    fn drag_navigator(
        &mut self,
        event: &gpui_kit::DragMoveEvent<NavDivider>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted = f32::from(event.event.position.x - event.bounds.left());
        let width = wanted
            .clamp(NAVIGATOR_MIN_USER_WIDTH, NAVIGATOR_MAX_USER_WIDTH)
            .round();
        if (self.navigator_width - width).abs() >= 1.0 {
            self.navigator_width = width;
            cx.notify();
        }
    }
}

impl gpui_kit::Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use impulse_git::hunks::DiffHunk;

    fn diff(path: &str, line: &str) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: ChangeStatus::Modified,
            language: "rust".into(),
            is_binary: false,
            too_large: false,
            truncated: false,
            added: 1,
            removed: 0,
            hunks: vec![DiffHunk {
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 1,
                header: String::new(),
                lines: vec![DiffLine {
                    kind: DiffLineKind::Added,
                    old_lineno: None,
                    new_lineno: Some(1),
                    content: line.into(),
                    spans: Vec::new(),
                }],
            }],
            hunk_ids: vec![String::new()],
            old_missing_newline_at_end: false,
            new_missing_newline_at_end: false,
            content_id: String::new(),
        }
    }

    /// An unchanged file's diff stays the one shown (and so keeps its
    /// colors); a changed one brings its colors only when it had some.
    #[test]
    fn a_read_keeps_the_diffs_that_did_not_change() {
        let nothing = Shown {
            diffs: HashMap::new(),
            colored: HashSet::new(),
            theme: HighlightTheme::default_dark(),
        };
        let a = nothing.load(diff("a.rs", "let a = 1;"));
        let b = nothing.load(diff("b.rs", "let b = 1;"));
        assert!(a.syntax.is_none());
        let shown = Shown {
            diffs: [("a.rs".into(), a.clone()), ("b.rs".into(), b.clone())].into(),
            colored: ["a.rs".to_string()].into(),
            theme: HighlightTheme::default_dark(),
        };
        let same = shown.load(diff("a.rs", "let a = 1;"));
        assert!(Arc::ptr_eq(&same.diff, &a.diff));
        assert_eq!(same.hash, a.hash);
        let changed = shown.load(diff("a.rs", "let a = 2;"));
        assert!(!Arc::ptr_eq(&changed.diff, &a.diff));
        assert_ne!(changed.hash, a.hash);
        assert!(changed.syntax.is_some());
        assert!(shown.load(diff("b.rs", "let b = 2;")).syntax.is_none());
    }
}
