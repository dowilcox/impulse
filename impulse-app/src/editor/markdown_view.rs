//! The Markdown preview, drawn natively from `impulse_kit::markdown_page`
//! with the Swift preview page's styles (`markdown_preview::PAGE`): 15 pt
//! text at 1.6 lines, headings in the theme's heading color (h1 and h2
//! ruled), code in its own background with tree-sitter colors, tables with
//! a shaded header, quotes with a left rule, task lists, images from beside
//! the file. Shell blocks get a Run button, as the Swift page's
//! `run_button_script` adds. Web and mail links open in the browser,
//! links to files open in the editor and `#anchors` scroll to the heading.
//! Inline code is set at 0.9em of its text, as the page's `code` is
//! (`markdown_text.rs`).
//!
//! [`MarkdownPreview`] is a view of its own, which the pane draws cached
//! beside the editor's (`workbench_panes.rs`), not inside it: GPUI redraws
//! every view in one that changed, so a blinking caret would redraw the
//! page. It holds the document as rows and draws those on screen (GPUI's
//! `list`). An edit is parsed in the background once typing pauses, and
//! code is highlighted there too, plain until its colors arrive.
//!
//! Its text selects as a page's does: a drag across blocks (and past the
//! edge, which scrolls), a double click on a word, ⌘A once a click in the
//! preview has given it the keyboard, and ⌘C copies the selection as plain
//! text. The selection is two places in the document (`markdown_page::At`),
//! so it takes in rows that aren't drawn; to the window's text selection
//! (GPUI Kit's `TextSelection`) the preview is one participant.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::{
    line_range_at, word_range_at, AutoScroll, GlobalState, TextSelection, TextSelectionHandle,
    TextSelectionRegistration,
};
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::{Copy, EditorState, InputEvent, Rope, SelectAll};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    canvas, div, list, prelude::*, px, relative, size, AnyElement, App, Bounds, ClipboardItem,
    Context, CursorStyle, Entity, ExternalPaths, FocusHandle, FontStyle, FontWeight, Hitbox,
    HitboxBehavior, Hsla, Image, ImgResourceLoader, KeyBinding, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    RenderImage, Resource, ScrollHandle, SharedString, Size, StrikethroughStyle, Subscription,
    SvgRenderer, Task, TextRun, WeakEntity, Window,
};
use impulse_kit::markdown_blocks::{self, Align};
use impulse_kit::markdown_page::{
    heading_size, At, Content, Marker, Page, PageSpan, Row, WrapKind, BODY, LINE_HEIGHT,
    PAGE_PADDING,
};
use impulse_kit::mermaid::MermaidTheme;

use crate::editor::git::EditorGitAction;
use crate::editor::image_files;
use crate::editor::markdown_text::{MixedRun, MixedText, PageText, Screen, CELL_PADDING};
use crate::editor::tab::{EditorTab, EditorTabChanged};
use crate::workbench::chrome::hsla;

/// The preview page's colors (`markdown_theme::theme_to_markdown_colors`).
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct MarkdownColors {
    pub bg: Hsla,
    pub fg: Hsla,
    pub heading: Hsla,
    pub link: Hsla,
    pub link_text: impulse_kit::chrome::Rgba,
    pub code_bg: Hsla,
    pub border: Hsla,
    pub quote: Hsla,
}

impl gpui_kit::Global for MarkdownColors {}

/// The active theme's Mermaid diagram palette, updated alongside
/// [`MarkdownColors`] whenever the theme changes.
#[derive(Clone)]
pub(crate) struct MermaidColors(pub Arc<MermaidTheme>);

impl gpui_kit::Global for MermaidColors {}

impl MermaidColors {
    pub(crate) fn new(theme: &impulse_kit::theme::ResolvedTheme) -> Self {
        MermaidColors(Arc::new(MermaidTheme::from_theme(theme)))
    }
}

impl MarkdownColors {
    pub(crate) fn new(theme: &impulse_kit::theme::ResolvedTheme) -> Self {
        let c = impulse_kit::markdown_theme::theme_to_markdown_colors(theme);
        let color = |hex: &str| hsla(impulse_kit::chrome::Rgba::from_hex(hex));
        let link = impulse_kit::chrome::Rgba::from_hex(&c.link);
        MarkdownColors {
            bg: color(&c.bg),
            fg: color(&c.fg),
            heading: color(&c.heading),
            link: hsla(link),
            link_text: link.readable_text(),
            code_bg: color(&c.code_bg),
            border: color(&c.border),
            quote: color(&c.blockquote_fg),
        }
    }
}

pub(crate) const MONO: &str = "JetBrains Mono";
/// A code block's text size.
const CODE: f32 = BODY * 0.88;
/// Rows are measured this far past the edges of the page, so scrolling
/// finds their heights known.
const OVERDRAW: f32 = 400.;
/// An edit is parsed once typing has paused this long.
const PARSE_DELAY: Duration = Duration::from_millis(60);
/// While typing goes on, edits are parsed this often.
const PARSE_EVERY: Duration = Duration::from_millis(250);
/// A document up to this long is parsed as the preview opens (about 10 ms
/// for this much); a longer one appears when the background has parsed it.
const PARSE_AT_ONCE: usize = 1024 * 1024;
/// How long an edit's parse may go on highlighting the code it changed, so
/// code typed into keeps its colors rather than losing them for a moment.
const HIGHLIGHT_WITH_PARSE: Duration = Duration::from_millis(40);
/// Highlighted blocks are shown this often while there are more to do.
const HIGHLIGHT_BATCH: Duration = Duration::from_millis(16);
/// Code longer than this isn't highlighted.
const MAX_HIGHLIGHTED: usize = 200_000;
/// Where an image's link leads is looked up again after this long.
const IMAGE_CHECK: Duration = Duration::from_secs(2);

/// The key context ⌘A and ⌘C reach the preview in, once a click has given
/// it the keyboard.
const CONTEXT: &str = "MarkdownPreview";

/// The file an image's `url` names, when it's a regular file in the
/// Markdown file's repository (or its folder, outside one), reached through
/// no link. Anything else isn't looked at: an absolute path or a link out
/// would let a file make Impulse read anywhere, and under an automounter's
/// folder (`/net/<host>/…`) merely looking contacts that host.
fn local_image(folder: &Path, url: &str) -> Option<PathBuf> {
    if url.contains("://") || url.starts_with("data:") {
        return None;
    }
    let relative = Path::new(url);
    if relative.has_root() {
        return None;
    }
    let root = preview_root(folder);
    // `..` and `.` worked out by name; one that climbs out of the root is
    // refused.
    let mut within = PathBuf::new();
    for part in folder.strip_prefix(root).ok()?.join(relative).components() {
        match part {
            std::path::Component::Normal(name) => within.push(name),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !within.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let path = impulse_kit::safe_fs::inside(root, &within).ok()?;
    std::fs::symlink_metadata(&path)
        .ok()
        .filter(|meta| meta.file_type().is_file())?;
    Some(path)
}

/// What a Markdown file in `folder` may reach from its preview: its
/// repository, or its folder outside one.
fn preview_root(folder: &Path) -> &Path {
    folder
        .ancestors()
        .find(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok())
        .unwrap_or(folder)
}

/// The file or folder a link's `path` (absolute, `..` already worked out
/// by `markdown_blocks::resolve_link`) names, when it's in the Markdown
/// file's repository (or its folder, outside one) and reached through no
/// link, as images are (`local_image`). Anything else isn't opened: a file
/// could otherwise open any path, one under an automounter's folder
/// (`/net/<host>/…`) contacting that host.
fn local_link(folder: &Path, path: &Path) -> Option<PathBuf> {
    let root = preview_root(folder);
    let relative = path.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty() {
        return None;
    }
    let found = impulse_kit::safe_fs::inside(root, relative).ok()?;
    std::fs::symlink_metadata(&found)
        .ok()
        .filter(|meta| !meta.file_type().is_symlink())?;
    Some(found)
}

/// A preview's theme: the page's colors, Mermaid palette, and code's.
#[derive(Clone)]
struct Look {
    colors: MarkdownColors,
    mermaid: Arc<MermaidTheme>,
    /// highlight.js's colors: function names colored, except a shell's
    /// commands, which it leaves plain (the editor's colors).
    shell: Arc<HighlightTheme>,
    code: Option<Arc<HighlightTheme>>,
}

impl Look {
    fn now(cx: &App) -> Self {
        Look {
            colors: cx
                .try_global::<MarkdownColors>()
                .copied()
                .unwrap_or_else(|| MarkdownColors::new(&impulse_kit::theme::get_theme(""))),
            mermaid: cx
                .try_global::<MermaidColors>()
                .map(|m| m.0.clone())
                .unwrap_or_else(|| Arc::new(MermaidTheme::default())),
            shell: gpui_kit::component::ActiveTheme::theme(cx)
                .highlight_theme
                .clone(),
            code: cx
                .try_global::<crate::settings::kit_theme::ReviewHighlight>()
                .map(|h| h.0.clone()),
        }
    }

    /// Whether code is colored the same: the very same themes, both held,
    /// so neither can be another at a freed one's address.
    fn colors_code_as(&self, other: &Look) -> bool {
        let same = match (&self.code, &other.code) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same && Arc::ptr_eq(&self.shell, &other.shell)
    }
}

/// The tree-sitter grammar for a fence's language.
fn grammar(language: &str) -> &str {
    match language {
        "sh" | "shell" | "zsh" | "bash" | "console" | "shell-session" | "terminal" => "bash",
        "ts" => "typescript",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" | "tsx" => "tsx",
        "golang" => "go",
        "c#" => "csharp",
        "html" | "htm" | "xhtml" => "html",
        "py" => "python",
        "rs" => "rust",
        "yml" => "yaml",
        "jsonc" => "json",
        "md" => "markdown",
        other => other,
    }
}

/// A code block's colored stretches, in order: their color, and whether
/// they're italic.
type CodeColors = Arc<Vec<(Range<usize>, Option<Hsla>, bool)>>;

/// A code block's colors: none when it's too long or its language has no
/// grammar.
fn highlight(language: &str, text: &str, look: &Look) -> CodeColors {
    let theme = if markdown_blocks::is_shell(language) {
        Some(&look.shell)
    } else {
        look.code.as_ref()
    };
    let grammar = grammar(language);
    let (Some(theme), false) = (theme, grammar.is_empty() || text.len() > MAX_HIGHLIGHTED) else {
        return CodeColors::default();
    };
    let mut highlighter = SyntaxHighlighter::new(grammar);
    highlighter.update(None, &Rope::from(text), None);
    let mut at = 0;
    let mut colors = Vec::new();
    for (range, style) in highlighter.styles(&(0..text.len()), theme.as_ref()) {
        // Each byte once, in order.
        let range = range.start.max(at)..range.end.min(text.len());
        if range.is_empty() {
            continue;
        }
        at = range.end;
        let italic = style.font_style == Some(FontStyle::Italic);
        if style.color.is_some() || italic {
            colors.push((range, style.color, italic));
        }
    }
    Arc::new(colors)
}

/// Colors already worked out, by language and code.
type KnownColors = HashMap<(String, Arc<str>), CodeColors>;

/// A document parsed, with the colors of the code it shares with the one
/// before.
struct Parsed {
    page: Page,
    colors: Vec<Option<CodeColors>>,
    /// The theme those are of.
    look: Look,
}

/// How long to wait before parsing edits, the `first` and `last` of which
/// came that long ago: until a pause, or until they've waited long enough.
fn parse_wait(first: Duration, last: Duration) -> Duration {
    PARSE_DELAY
        .saturating_sub(last)
        .min(PARSE_EVERY.saturating_sub(first))
}

/// An image of the page: its file, as it was last looked at, and the size
/// it's drawn at, which its row has the room for before it's loaded.
#[derive(Clone, PartialEq)]
struct ImageFile {
    path: PathBuf,
    version: image_files::Version,
    size: Option<Size<Pixels>>,
}

/// The size an image file is drawn at, in points, as GPUI loads it; from its
/// header, without decoding it.
fn image_size(path: &Path) -> Option<Size<Pixels>> {
    use image::ImageDecoder as _;
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let (width, height) = if reader.format().is_some() {
        let mut decoder = reader.into_decoder().ok()?;
        let (width, height) = decoder.dimensions();
        use image::metadata::Orientation;
        match decoder.orientation().ok()? {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => (height as f64, width as f64),
            _ => (width as f64, height as f64),
        }
    } else {
        // GPUI takes any other file for an SVG.
        let most = impulse_kit::svg_preview::MAX_SVG_SIZE as u64;
        std::fs::metadata(path).ok().filter(|m| m.len() <= most)?;
        impulse_kit::svg_preview::declared_size(&std::fs::read_to_string(path).ok()?)?
    };
    let known = |side: f64| side.is_finite() && side > 0.;
    (known(width) && known(height)).then(|| size(px(width as f32), px(height as f32)))
}

/// `text` parsed, its code colored from `known` and, until `budget` is
/// spent, by highlighting it.
fn parse(text: &str, known: &KnownColors, look: &Look, budget: Duration) -> Parsed {
    let page = Page::parse(text);
    let started = Instant::now();
    let colors = page
        .codes
        .iter()
        .map(|code| {
            let text = &page.texts[code.text].text;
            known
                .get(&(code.language.clone(), text.clone()))
                .cloned()
                .or_else(|| {
                    (started.elapsed() < budget).then(|| highlight(&code.language, text, look))
                })
        })
        .collect();
    Parsed {
        page,
        colors,
        look: look.clone(),
    }
}

/// What an SVG file's preview shows: the sanitized image, or `None` when
/// it's too large or its size can't be read.
type SvgImage = Option<Arc<Image>>;

/// The SVG without its scripts, `foreignObject` and event handlers
/// (`svg_preview::sanitize_svg`).
fn svg_image(source: &str) -> SvgImage {
    // Drawn at its declared size (at a Retina display's scale) before
    // it's scaled down: a file can declare any size.
    if source.len() > impulse_kit::svg_preview::MAX_SVG_SIZE
        || !impulse_kit::svg_preview::fits_preview(source, 2.0)
    {
        return None;
    }
    let svg = impulse_kit::svg_preview::sanitize_svg(source);
    Some(Arc::new(Image::from_bytes(
        gpui_kit::ImageFormat::Svg,
        svg.into_bytes(),
    )))
}

/// How a paragraph with inline code is drawn: its size, whether it's bold,
/// and a table cell's alignment. An edit can change these and not its text
/// (`#` to `##`).
type MixedStyle = (f32, bool, Option<Align>);

/// The most paragraphs with inline code whose lines are kept.
const MAX_MIXED: usize = 2000;
/// Maximum cached rendered Mermaid diagrams per preview.
const MAX_MERMAID_CACHE: usize = 64;

type MermaidCacheKey = (Arc<str>, MermaidTheme);

/// Cached outcome of rendering and rasterizing a Mermaid block off the main
/// thread directly into a GPUI [`RenderImage`].
#[derive(Clone)]
pub(crate) enum MermaidEntry {
    Ready {
        image: Arc<RenderImage>,
        width: f32,
        height: f32,
    },
    Failed(String),
}

/// Renders and rasterizes one Mermaid diagram source for `theme` on a
/// background thread via GPUI's [`SvgRenderer`]. Rasterization errors fall
/// back cleanly to [`MermaidEntry::Failed`] rather than showing a blank box.
pub(crate) fn render_mermaid_entry(
    source: &str,
    theme: &MermaidTheme,
    svg_renderer: &SvgRenderer,
) -> MermaidEntry {
    match impulse_kit::mermaid::render(source, theme) {
        Ok(rendered) => {
            if !impulse_kit::svg_preview::fits_preview(&rendered.svg, 2.0) {
                return MermaidEntry::Failed("diagram exceeds render size limit".into());
            }
            match svg_renderer.render_single_frame(rendered.svg.as_bytes(), 1.0) {
                Ok(image) => MermaidEntry::Ready {
                    image,
                    width: rendered.width,
                    height: rendered.height,
                },
                Err(err) => MermaidEntry::Failed(format!("SVG render failed: {err}")),
            }
        }
        Err(err) => MermaidEntry::Failed(err.to_string()),
    }
}

/// Bounded cache of rasterized Mermaid diagrams keyed by `(source, theme)`.
#[derive(Default)]
pub(crate) struct MermaidCache {
    entries: HashMap<MermaidCacheKey, MermaidEntry>,
    order: std::collections::VecDeque<MermaidCacheKey>,
}

impl MermaidCache {
    pub(crate) fn get(&self, source: &Arc<str>, theme: &MermaidTheme) -> Option<&MermaidEntry> {
        self.entries.get(&(source.clone(), theme.clone()))
    }

    pub(crate) fn contains(&self, source: &Arc<str>, theme: &MermaidTheme) -> bool {
        self.entries.contains_key(&(source.clone(), theme.clone()))
    }

    /// Inserts `entry` for `(source, theme)`, returning any evicted GPUI
    /// [`RenderImage`] textures so the caller can drop them from every
    /// window's sprite atlas via `cx.drop_image`.
    pub(crate) fn insert(
        &mut self,
        source: Arc<str>,
        theme: MermaidTheme,
        entry: MermaidEntry,
    ) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        let key = (source, theme);
        if let Some(old) = self.entries.insert(key.clone(), entry) {
            if let MermaidEntry::Ready { image, .. } = old {
                evicted.push(image);
            }
            return evicted;
        }
        self.order.push_back(key);
        while self.entries.len() > MAX_MERMAID_CACHE {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(MermaidEntry::Ready { image, .. }) = self.entries.remove(&oldest) {
                    evicted.push(image);
                }
            } else {
                break;
            }
        }
        evicted
    }

    /// Drains all cached entries and returns their [`RenderImage`] textures
    /// for release when the preview is closed.
    pub(crate) fn drain_images(&mut self) -> Vec<Arc<RenderImage>> {
        self.order.clear();
        self.entries
            .drain()
            .filter_map(|(_, entry)| match entry {
                MermaidEntry::Ready { image, .. } => Some(image),
                MermaidEntry::Failed(_) => None,
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The rendered preview of a Markdown or SVG file, kept by its
/// [`EditorTab`] and drawn in its place or beside it.
pub(crate) struct MarkdownPreview {
    /// Where files a link names are opened from, and commands run.
    editor: WeakEntity<EditorTab>,
    state: Entity<EditorState>,
    path: PathBuf,
    /// On screen (or in a tab behind): edits are followed.
    shown: bool,
    /// The text changed since it was last read, first and last then.
    stale: bool,
    first_edit: Instant,
    last_edit: Instant,
    /// Reads the text until it's no longer stale.
    parsing: Option<Task<()>>,
    look: Look,
    page: Arc<Page>,
    /// Each code block's colors, once they're worked out.
    colors: Vec<Option<CodeColors>>,
    /// The SVG, once it's sanitized.
    svg: Option<SvgImage>,
    list: ListState,
    /// The width the rows not drawn yet had their heights guessed for.
    guessed_at: Option<Pixels>,
    /// The paragraphs with inline code drawn so far, by text, with how
    /// they were drawn.
    mixed: HashMap<usize, (MixedStyle, Rc<MixedText>)>,
    /// The code blocks' sideways scrolls and widest lines, by code block.
    code_scrolls: HashMap<usize, ScrollHandle>,
    code_widths: HashMap<usize, Pixels>,
    /// Cached Mermaid SVG renders keyed by `(source, theme)`.
    mermaid_cache: MermaidCache,
    /// Mermaid blocks toggled to show raw source instead of the rendered SVG,
    /// keyed by `Page::texts` index.
    mermaid_source_open: HashSet<usize>,
    /// Sideways scroll handles and measured widest lines for Mermaid
    /// source/fallback blocks, by text index.
    mermaid_scrolls: HashMap<usize, ScrollHandle>,
    mermaid_widths: HashMap<usize, Pixels>,
    /// The images drawn, by link: the file each leads to, and when that was
    /// looked up.
    images: HashMap<String, (Instant, Option<PathBuf>)>,
    /// The file each image in the page is in, by link.
    image_files: HashMap<String, ImageFile>,
    /// The images, by link, whose files are to be looked at again.
    images_changed: HashSet<String>,
    /// The images drawn that were still loading.
    loading: HashMap<String, PathBuf>,
    screen: Rc<Screen>,
    focus: FocusHandle,
    /// The preview among the window's selectable text.
    participant: TextSelectionHandle,
    /// Where the selection was started, and where it was taken to.
    selection: Option<(At, At)>,
    /// Where the selection a press cleared had started, for a ⇧-click.
    cleared_anchor: Option<At>,
    /// A drag is selecting.
    selecting: bool,
    auto_scroll: AutoScroll,
    /// The link pressed, and where.
    pressed: Option<(String, Point<Pixels>)>,
    _sizes: Option<Task<()>>,
    _highlight: Option<Task<()>>,
    _mermaid: Option<Task<()>>,
    _changes: Subscription,
    #[cfg(debug_assertions)]
    renders: usize,
}

impl MarkdownPreview {
    /// The preview of the file at `path` that `state` edits.
    pub fn new(
        editor: WeakEntity<EditorTab>,
        state: &Entity<EditorState>,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Self {
        static BOUND: std::sync::Once = std::sync::Once::new();
        BOUND.call_once(|| {
            let c = Some(CONTEXT);
            cx.bind_keys([
                KeyBinding::new("secondary-a", SelectAll, c),
                KeyBinding::new("secondary-c", Copy, c),
            ]);
        });
        let participant = TextSelectionHandle::new("", cx);
        let preview = cx.weak_entity();
        participant.copy_with(
            {
                let preview = preview.clone();
                move |cx| {
                    preview
                        .upgrade()
                        .map(|preview| preview.read(cx).selected_text())
                        .unwrap_or_default()
                }
            },
            cx,
        );
        // A press anywhere in the window clears its selections.
        participant.clear_with(
            move |cx| {
                let _ = preview.update(cx, |preview, cx| {
                    preview.cleared_anchor = preview.selection.map(|(anchor, _)| anchor);
                    preview.stop_selecting();
                    preview.select(None, cx);
                });
            },
            cx,
        );
        let changes = cx.subscribe(state, |preview, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                preview.last_edit = Instant::now();
                if !preview.stale {
                    preview.first_edit = preview.last_edit;
                }
                preview.stale = true;
                if preview.shown && preview.parsing.is_none() {
                    preview.follow_edits(cx);
                }
            }
        });
        cx.on_release(|preview: &mut Self, cx| {
            for img in preview.mermaid_cache.drain_images() {
                cx.drop_image(img, None);
            }
        })
        .detach();
        MarkdownPreview {
            editor,
            state: state.clone(),
            path: path.to_path_buf(),
            shown: false,
            stale: true,
            look: Look::now(cx),
            page: Arc::default(),
            colors: Vec::new(),
            svg: None,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            guessed_at: None,
            mixed: HashMap::new(),
            code_scrolls: HashMap::new(),
            code_widths: HashMap::new(),
            mermaid_cache: MermaidCache::default(),
            mermaid_source_open: HashSet::new(),
            mermaid_scrolls: HashMap::new(),
            mermaid_widths: HashMap::new(),
            images: HashMap::new(),
            image_files: HashMap::new(),
            images_changed: HashSet::new(),
            loading: HashMap::new(),
            screen: Rc::default(),
            focus: cx.focus_handle(),
            participant,
            selection: None,
            cleared_anchor: None,
            selecting: false,
            auto_scroll: AutoScroll::default(),
            pressed: None,
            parsing: None,
            first_edit: Instant::now(),
            last_edit: Instant::now(),
            _sizes: None,
            _highlight: None,
            _mermaid: None,
            _changes: changes,
            #[cfg(debug_assertions)]
            renders: 0,
        }
    }

    /// The preview is opened, or closed: edits made meanwhile are read as
    /// it opens.
    pub fn set_shown(&mut self, shown: bool, path: &Path, cx: &mut Context<Self>) {
        self.shown = shown;
        if self.path != path {
            self.path = path.to_path_buf();
            self.images.clear();
            self.image_files.clear();
            self.stale = true;
        }
        if shown && self.stale {
            self.read_text(cx);
        }
        if shown {
            // Nothing followed them while it was closed.
            self.look_at_images(|_| true, cx);
        }
    }

    /// The files of the page's images, to watch while it's shown.
    pub fn images(&self) -> impl Iterator<Item = &Path> {
        self.image_files
            .values()
            .filter(|_| self.shown)
            .map(|file| file.path.as_path())
    }

    /// The images in the files that `changed` picks may have been written:
    /// those that were are shown as they are now.
    pub fn look_at_images(&mut self, changed: impl Fn(&Path) -> bool, cx: &mut Context<Self>) {
        let links = self.image_files.iter();
        let links = links.filter(|(_, file)| changed(&file.path));
        let links: Vec<String> = links.map(|(link, _)| link.clone()).collect();
        if !links.is_empty() {
            self.images_changed.extend(links);
            self.measure_images(cx);
        }
    }

    fn is_svg(&self) -> bool {
        impulse_kit::svg_preview::is_svg_file(&self.path.to_string_lossy())
    }

    /// The file's folder, which its links and images are relative to.
    fn folder(&self) -> PathBuf {
        self.path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    // MARK: Parsing and highlighting

    /// Reads the editor's text as the preview opens: at once, or in the
    /// background when it's long.
    fn read_text(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).text().len() > PARSE_AT_ONCE {
            // Long enough ago to be read now.
            if let Some(before) = Instant::now().checked_sub(PARSE_EVERY) {
                self.first_edit = before;
            }
            return self.follow_edits(cx);
        }
        self.stale = false;
        self.parsing = None;
        let text = self.state.read(cx).text().to_string();
        if self.is_svg() {
            self.set_svg(svg_image(&text), cx);
        } else {
            let parsed = parse(&text, &self.known_colors(), &self.look, Duration::ZERO);
            self.set_parsed(parsed, cx);
        }
    }

    /// Parses the editor's text in the background until it has all the
    /// edits. One more doesn't stop a parse under way: while a key repeats,
    /// none would ever finish.
    fn follow_edits(&mut self, cx: &mut Context<Self>) {
        self.parsing = Some(cx.spawn(async move |preview, cx| loop {
            let Ok(wait) = preview.update(cx, |preview, _| {
                parse_wait(preview.first_edit.elapsed(), preview.last_edit.elapsed())
            }) else {
                return;
            };
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
                continue;
            }
            let Ok((svg, text, known, look)) = preview.update(cx, |preview, cx| {
                preview.stale = false;
                (
                    preview.is_svg(),
                    preview.state.read(cx).text().clone(),
                    preview.known_colors(),
                    preview.look.clone(),
                )
            }) else {
                return;
            };
            let done = if svg {
                let image = cx
                    .background_spawn(async move { svg_image(&text.to_string()) })
                    .await;
                preview.update(cx, |preview, cx| {
                    preview.set_svg(image, cx);
                    preview.caught_up()
                })
            } else {
                let parsed = cx
                    .background_spawn(async move {
                        parse(&text.to_string(), &known, &look, HIGHLIGHT_WITH_PARSE)
                    })
                    .await;
                preview.update(cx, |preview, cx| {
                    preview.set_parsed(parsed, cx);
                    preview.caught_up()
                })
            };
            if done.unwrap_or(true) {
                return;
            }
        }));
    }

    /// Whether every edit has been read, or will be as the preview opens:
    /// the next one starts `follow_edits` again.
    fn caught_up(&mut self) -> bool {
        let done = !self.stale || !self.shown;
        if done {
            if let Some(task) = self.parsing.take() {
                // It's what is running: left to return.
                task.detach();
            }
        }
        done
    }

    fn set_svg(&mut self, image: SvgImage, cx: &mut Context<Self>) {
        if let Some(Some(old)) = self.svg.take() {
            if image.as_ref().is_none_or(|new| new.id() != old.id()) {
                old.remove_asset(cx);
            }
        }
        self.svg = Some(image);
        cx.notify();
    }

    fn known_colors(&self) -> KnownColors {
        self.page
            .codes
            .iter()
            .zip(&self.colors)
            .filter_map(|(code, colors)| {
                let text = self.page.texts[code.text].text.clone();
                Some(((code.language.clone(), text), colors.clone()?))
            })
            .collect()
    }

    /// Shows a newly parsed document where the one before was: what's on
    /// screen stays there, and a selection stays with its text.
    fn set_parsed(&mut self, parsed: Parsed, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.page, Arc::new(parsed.page));
        self.colors = parsed.colors;
        if !parsed.look.colors_code_as(&self.look) {
            // The theme changed while it was parsed.
            self.colors.iter_mut().for_each(|colors| *colors = None);
        }
        // What's painted is the old document until the next frame.
        self.screen.clear();
        let rows = self.page.rows_changed(&old);
        let replaced = rows.same_above..rows.before - rows.same_below;
        let top = self.list.logical_scroll_top();
        self.list.splice(
            replaced.clone(),
            rows.after - rows.same_below - rows.same_above,
        );
        if top.item_ix == 0 && top.offset_in_item <= px(0.) {
            // At the top it stays there, whatever comes in above.
            self.list.scroll_to(ListOffset::default());
        } else if replaced.contains(&top.item_ix) {
            // The row at the top is one that changed, most likely the one
            // being typed in.
            let last = rows.after.saturating_sub(1);
            self.list.scroll_to(ListOffset {
                item_ix: top.item_ix.min(last),
                offset_in_item: top.offset_in_item,
            });
        }
        // The new rows' heights are guessed again.
        self.guessed_at = None;
        let texts = self.page.texts_changed(&old);
        self.mixed = std::mem::take(&mut self.mixed)
            .into_iter()
            .filter_map(|(text, mixed)| Some((texts.moved(text)?, mixed)))
            .collect();
        self.mermaid_source_open = std::mem::take(&mut self.mermaid_source_open)
            .into_iter()
            .filter_map(|text| texts.moved(text))
            .collect();
        self.mermaid_scrolls = std::mem::take(&mut self.mermaid_scrolls)
            .into_iter()
            .filter_map(|(text, scroll)| Some((texts.moved(text)?, scroll)))
            .collect();
        self.code_widths.clear();
        self.mermaid_widths.clear();
        let code_of = |text: usize| {
            let codes = &self.page.codes;
            codes.binary_search_by_key(&text, |code| code.text).ok()
        };
        self.code_scrolls = std::mem::take(&mut self.code_scrolls)
            .into_iter()
            .filter_map(|(code, scroll)| {
                let moved = texts.moved(old.codes.get(code)?.text);
                // One being edited stays where it was.
                let same = (old.codes.len() == self.page.codes.len()).then_some(code);
                Some((moved.and_then(code_of).or(same)?, scroll))
            })
            .collect();
        let kept = |at: At| {
            Some(At {
                text: texts.moved(at.text)?,
                ..at
            })
        };
        self.cleared_anchor = self.cleared_anchor.and_then(kept);
        let selection = self
            .selection
            .and_then(|(anchor, cursor)| Some((kept(anchor)?, kept(cursor)?)));
        if selection.is_none() {
            self.stop_selecting();
        }
        self.select(selection, cx);
        self.highlight_rest(cx);
        self.measure_images(cx);
        self.render_mermaid(cx);
        cx.notify();
    }

    /// Reads the sizes of the page's images in the background, so their
    /// rows have the room for them before they're drawn.
    fn measure_images(&mut self, cx: &mut Context<Self>) {
        let links: HashSet<String> = self
            .page
            .rows
            .iter()
            .filter_map(|row| match &row.content {
                Content::Image { url, .. } => Some(url.clone()),
                _ => None,
            })
            .collect();
        self.image_files.retain(|url, _| links.contains(url));
        self.images_changed.retain(|url| links.contains(url));
        // With what's known of each already.
        let wanted: Vec<(String, Option<ImageFile>)> = links
            .into_iter()
            .filter(|url| !self.image_files.contains_key(url) || self.images_changed.contains(url))
            .map(|url| {
                let known = self.image_files.get(&url).cloned();
                (url, known)
            })
            .collect();
        if wanted.is_empty() {
            self._sizes = None;
            return;
        }
        let folder = self.folder();
        self._sizes = Some(cx.spawn(async move |preview, cx| {
            let files: Vec<(String, ImageFile)> = cx
                .background_spawn(async move {
                    let files = wanted.into_iter().filter_map(|(url, known)| {
                        let path = local_image(&folder, &url)?;
                        let version = image_files::version(&path)?;
                        let same = known.filter(|k| k.path == path && k.version == version);
                        let file = same.unwrap_or_else(|| ImageFile {
                            size: image_size(&path),
                            path,
                            version,
                        });
                        Some((url, file))
                    });
                    files.collect()
                })
                .await;
            let _ = preview.update(cx, |preview, cx| {
                preview.images_changed.clear();
                let folders = |preview: &Self| -> HashSet<PathBuf> {
                    let folders = preview.images().filter_map(Path::parent);
                    folders.map(Path::to_path_buf).collect()
                };
                let before = folders(preview);
                let mut changed = false;
                for (url, file) in files {
                    // Also when it's the one known here: another preview
                    // may have shown it since.
                    image_files::show(&file.path, file.version, cx);
                    if preview.image_files.get(&url) != Some(&file) {
                        preview.remeasure_image(&url);
                        preview.image_files.insert(url, file);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
                // The window watches them.
                if folders(preview) != before {
                    let _ = preview.editor.update(cx, |_, cx| cx.emit(EditorTabChanged));
                }
            });
        }));
    }

    /// Has the rows of an image measured again; what's on screen stays
    /// where it is when they're above it.
    fn remeasure_image(&self, link: &str) {
        for (index, row) in self.page.rows.iter().enumerate() {
            if matches!(&row.content, Content::Image { url, .. } if url == link) {
                self.list.remeasure_items(index..index + 1);
            }
        }
    }

    /// Measures the rows again of images that have loaded since they were
    /// drawn: the size read from a file's header can be missing, or wrong.
    fn check_loading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (url, path) in std::mem::take(&mut self.loading) {
            let resource = Resource::Path(path.clone().into());
            if window
                .use_asset::<ImgResourceLoader>(&resource, cx)
                .is_some()
            {
                self.remeasure_image(&url);
            } else {
                self.loading.insert(url, path);
            }
        }
    }

    /// Highlights the code that has no colors yet in the background, the
    /// code on screen and below it first.
    fn highlight_rest(&mut self, cx: &mut Context<Self>) {
        let from = self.list.logical_scroll_top().item_ix;
        let first = self.page.rows[from.min(self.page.rows.len())..]
            .iter()
            .find_map(|row| match row.content {
                Content::Code { code, .. } => Some(code),
                _ => None,
            })
            .unwrap_or(0);
        let count = self.page.codes.len();
        let missing: Vec<usize> = (first..count)
            .chain(0..first)
            .filter(|code| self.colors[*code].is_none())
            .collect();
        if missing.is_empty() {
            self._highlight = None;
            return;
        }
        let (page, look) = (self.page.clone(), self.look.clone());
        let (sender, receiver) = async_channel::unbounded();
        let work = cx.background_spawn(async move {
            let mut done = Vec::new();
            let mut shown = Instant::now();
            for code in missing {
                let block = &page.codes[code];
                let text = &page.texts[block.text].text;
                done.push((code, highlight(&block.language, text, &look)));
                if shown.elapsed() >= HIGHLIGHT_BATCH {
                    if sender.send(std::mem::take(&mut done)).await.is_err() {
                        return;
                    }
                    shown = Instant::now();
                }
            }
            let _ = sender.send(done).await;
        });
        // Replaced with the page: what arrives is always this one's.
        self._highlight = Some(cx.spawn(async move |preview, cx| {
            while let Ok(done) = receiver.recv().await {
                let updated = preview.update(cx, |preview, cx| {
                    for (code, colors) in done {
                        preview.colors[code] = Some(colors);
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
            drop(work);
        }));
    }

    /// Renders any Mermaid blocks not yet cached for the current theme on a
    /// background thread, prioritizing diagrams on screen and below first.
    fn render_mermaid(&mut self, cx: &mut Context<Self>) {
        let from = self.list.logical_scroll_top().item_ix;
        let theme = (*self.look.mermaid).clone();
        let rows_len = self.page.rows.len();
        let split = from.min(rows_len);
        let mut seen = HashSet::new();
        let wanted: Vec<Arc<str>> = self.page.rows[split..]
            .iter()
            .chain(&self.page.rows[..split])
            .filter_map(|row| match row.content {
                Content::Mermaid { text } => Some(self.page.texts[text].text.clone()),
                _ => None,
            })
            .filter(|source| {
                seen.insert(source.clone()) && !self.mermaid_cache.contains(source, &theme)
            })
            .collect();
        if wanted.is_empty() {
            self._mermaid = None;
            return;
        }
        let (sender, receiver) = async_channel::unbounded();
        let theme_for_bg = theme.clone();
        let svg_renderer = cx.svg_renderer();
        let work = cx.background_spawn(async move {
            let mut batch = Vec::new();
            let mut shown = Instant::now();
            for source in wanted {
                let entry = render_mermaid_entry(&source, &theme_for_bg, &svg_renderer);
                batch.push((source, entry));
                if shown.elapsed() >= HIGHLIGHT_BATCH {
                    if sender.send(std::mem::take(&mut batch)).await.is_err() {
                        return;
                    }
                    shown = Instant::now();
                }
            }
            if !batch.is_empty() {
                let _ = sender.send(batch).await;
            }
        });
        self._mermaid = Some(cx.spawn(async move |preview, cx| {
            while let Ok(done) = receiver.recv().await {
                let theme = theme.clone();
                let updated = preview.update(cx, |preview, cx| {
                    for (source, entry) in done {
                        let evicted =
                            preview
                                .mermaid_cache
                                .insert(source.clone(), theme.clone(), entry);
                        for img in evicted {
                            cx.drop_image(img, None);
                        }
                        preview.remeasure_mermaid(&source);
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
            drop(work);
        }));
    }

    fn remeasure_mermaid(&self, source: &str) {
        for (index, row) in self.page.rows.iter().enumerate() {
            if let Content::Mermaid { text } = row.content {
                if &*self.page.texts[text].text == source {
                    self.list.remeasure_items(index..index + 1);
                }
            }
        }
    }

    fn remeasure_all_mermaid(&self) {
        for (index, row) in self.page.rows.iter().enumerate() {
            if matches!(row.content, Content::Mermaid { .. }) {
                self.list.remeasure_items(index..index + 1);
            }
        }
    }

    /// Follows the theme: everything's drawn anew when it changes.
    fn refresh_look(&mut self, cx: &mut Context<Self>) {
        let look = Look::now(cx);
        let same_code = look.colors_code_as(&self.look);
        let same_mermaid = look.mermaid == self.look.mermaid;
        if look.colors != self.look.colors {
            self.mixed.clear();
        }
        self.look = look;
        if !same_code {
            self.colors.iter_mut().for_each(|colors| *colors = None);
            self.highlight_rest(cx);
        }
        if !same_mermaid {
            self.remeasure_all_mermaid();
            self.render_mermaid(cx);
        }
    }

    // MARK: Selecting

    /// The selection's ends in order, when there's anything between them.
    fn selected(&self) -> Option<(At, At)> {
        let (anchor, cursor) = self.selection?;
        (anchor != cursor).then(|| (anchor.min(cursor), anchor.max(cursor)))
    }

    /// The selection as plain text.
    pub fn selected_text(&self) -> String {
        self.selected()
            .map(|(start, end)| self.page.copy(start, end))
            .unwrap_or_default()
    }

    fn select(&mut self, selection: Option<(At, At)>, cx: &mut Context<Self>) {
        if self.selection == selection {
            return;
        }
        self.selection = selection;
        let active = self.selected().is_some();
        if self.participant.has_local_selection(cx) != active {
            self.participant.set_local_selection(active, cx);
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let everything = self.page.everything();
        self.select(everything, cx);
    }

    fn stop_selecting(&mut self) {
        self.selecting = false;
        self.auto_scroll.stop();
    }

    /// The link at `position`.
    fn link_at(&self, position: Point<Pixels>) -> Option<&str> {
        let (text, offset) = self.screen.exactly(position)?;
        let span = self.page.texts.get(text)?.span_at(offset)?;
        span.link.as_deref()
    }

    /// A press in the page: it starts a selection (⇧ takes the one before
    /// on to here), or selects a word or line.
    fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let position = event.position;
        // A double click selects a word; the first click followed the link
        // already.
        self.pressed = (event.click_count == 1)
            .then(|| self.link_at(position))
            .flatten()
            .map(|link| (link.to_string(), position));
        if event.click_count == 1 {
            let Some((text, offset)) = self.screen.nearest(position) else {
                return;
            };
            let at = At { text, offset };
            let anchor = self
                .cleared_anchor
                .take()
                .filter(|_| event.modifiers.shift)
                .unwrap_or(at);
            self.selecting = true;
            self.select(Some((anchor, at)), cx);
            return;
        }
        let Some((text, offset)) = self.screen.exactly(position) else {
            return;
        };
        let Some(source) = self.page.texts.get(text).map(|text| &text.text) else {
            return;
        };
        let range = if event.click_count == 2 {
            word_range_at(source, offset)
        } else {
            Some(line_range_at(source, offset))
        };
        if let Some(range) = range {
            let at = |offset| At { text, offset };
            self.select(Some((at(range.start), at(range.end))), cx);
        }
    }

    /// Takes the selection on to `position`.
    fn extend(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (Some((anchor, _)), Some((text, offset))) =
            (self.selection, self.screen.nearest(position))
        else {
            return;
        };
        self.select(Some((anchor, At { text, offset })), cx);
    }

    /// The pointer moved with the button down: the selection follows it,
    /// and past the page's edge (or close to it) the page scrolls.
    fn drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.extend(position, cx);
        let delta = AutoScroll::compute_delta(position.y, self.list.viewport_bounds());
        self.auto_scroll.last_drag_position = Some(position);
        self.auto_scroll.set(delta, cx, |delta, preview, cx| {
            // What the last scroll brought on screen, then the next one.
            if let Some(position) = preview.auto_scroll.last_drag_position {
                preview.extend(position, cx);
            }
            preview.list.scroll_by(delta);
            cx.notify();
        });
    }

    /// The button went up: a press on a link that didn't drag follows it.
    fn release(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.stop_selecting();
        let Some((link, at)) = self.pressed.take() else {
            return;
        };
        const SLOP: f32 = 4.;
        let moved = position - at;
        if f32::from(moved.x).abs() > SLOP
            || f32::from(moved.y).abs() > SLOP
            || self.link_at(position) != Some(&link)
        {
            return;
        }
        // A click that moved a pixel leaves a sliver of selection.
        self.select(None, cx);
        self.open_link(&link, cx);
    }

    /// What a click on a link does: web and mail links open in the browser,
    /// files in the editor, `#anchors` scroll to their heading.
    fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let folder = self.folder();
        match markdown_blocks::resolve_link(url, &folder) {
            markdown_blocks::LinkTarget::Web(url) => cx.open_url(&url),
            markdown_blocks::LinkTarget::Anchor(anchor) => {
                if let Some(row) = self.page.anchor(&anchor) {
                    self.list.scroll_to(ListOffset {
                        item_ix: row,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                }
            }
            markdown_blocks::LinkTarget::File(path) => {
                if let Some(path) = local_link(&folder, &path) {
                    self.act(format!("open:{}", path.display()), cx);
                }
            }
            // A page is never navigated elsewhere, as the Swift preview
            // keeps it.
            markdown_blocks::LinkTarget::Other => {}
        }
    }

    /// Asks the workbench, as the editor does, to open a file or run a
    /// command.
    fn act(&self, action: String, cx: &mut App) {
        let _ = self
            .editor
            .update(cx, |_, cx| cx.emit(EditorGitAction { action, line: 0 }));
    }

    /// Takes the window's mouse events while the page is painted, and puts
    /// it among the window's selectable text.
    fn follow_pointer(
        preview: &Entity<Self>,
        hitbox: Hitbox,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (participant, screen) = {
            let preview = preview.read(cx);
            (preview.participant.clone(), preview.screen.clone())
        };
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_rendered_element(&participant, window, cx);
        participant.register(registration, window, cx);
        window.on_mouse_event({
            let (preview, hitbox, screen) = (preview.downgrade(), hitbox.clone(), screen.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if event.button != MouseButton::Left {
                    return;
                }
                let on_button = || {
                    let buttons = screen.buttons.borrow();
                    buttons.iter().any(|b| b.contains(&event.position))
                };
                let ours = hitbox.is_hovered(window) && !on_button();
                if phase.capture() {
                    // The press has cleared the selection; only a ⇧-click
                    // here takes it up again.
                    if !(ours && event.modifiers.shift) {
                        let _ = preview.update(cx, |preview, _| preview.cleared_anchor = None);
                    }
                } else if ours {
                    // Not for the window's own text selection.
                    GlobalState::suppress_text_selection(cx);
                    let _ = preview.update(cx, |preview, cx| preview.press(event, cx));
                }
            }
        });
        window.on_mouse_event({
            let (preview, screen) = (preview.downgrade(), screen.clone());
            move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.capture() {
                    return;
                }
                let Some(preview) = preview.upgrade() else {
                    return;
                };
                if preview.read(cx).selecting {
                    preview.update(cx, |preview, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            preview.drag(event.position, cx)
                        } else {
                            preview.stop_selecting()
                        }
                    });
                    return;
                }
                let over =
                    hitbox.is_hovered(window) && preview.read(cx).link_at(event.position).is_some();
                // The cursor is set as the page paints: paint again.
                if screen.over_link.replace(over) != over {
                    preview.update(cx, |_, cx| cx.notify());
                }
            }
        });
        window.on_mouse_event({
            let preview = preview.downgrade();
            move |event: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && event.button == MouseButton::Left {
                    let _ = preview.update(cx, |preview, cx| {
                        if preview.selecting || preview.pressed.is_some() {
                            preview.release(event.position, cx)
                        }
                    });
                }
            }
        });
    }

    /// The pointing hand over a link: set once the rows are painted, as a
    /// scroll or an edit can bring one under a pointer that hasn't moved.
    fn show_cursor(preview: &Entity<Self>, hitbox: &Hitbox, window: &mut Window, cx: &App) {
        let preview = preview.read(cx);
        let over = hitbox.is_hovered(window) && preview.link_at(window.mouse_position()).is_some();
        preview.screen.over_link.set(over);
        if over {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
    }

    /// Guesses the heights of the rows not measured at this width, so the
    /// scrollbar is about right before they've been drawn.
    fn guess_heights(preview: &Entity<Self>, cx: &mut App) {
        let (width, guessed) = {
            let preview = preview.read(cx);
            (
                preview.list.viewport_bounds().size.width,
                preview.guessed_at,
            )
        };
        if width <= px(0.) || guessed == Some(width) {
            return;
        }
        // Not while it's being drawn.
        let preview = preview.downgrade();
        cx.defer(move |cx| {
            let _ = preview.update(cx, |preview, cx| {
                preview.guessed_at = Some(width);
                let height = preview.page.average_height(f32::from(width) * 0.94);
                let list = preview.list.clone();
                let _ = list.with_uniform_item_height(px(height));
                cx.notify();
            });
        });
    }

    // MARK: Drawing

    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = self.page.clone();
        let Some(row) = page.rows.get(index) else {
            return div().into_any_element();
        };
        let c = self.look.colors;
        let content = self.content(&page, index, row, window, cx);
        let spaced = |d: gpui_kit::Div, top: f32, bottom: f32| {
            d.when(top > 0., |d| d.pt(px(top)))
                .when(bottom > 0., |d| d.pb(px(bottom)))
        };
        let mut element = spaced(div(), row.top, row.bottom).child(content);
        for wrap in row.wraps.iter().rev() {
            let inside = match &wrap.kind {
                WrapKind::Quote => div()
                    .pl(px(16.))
                    .border_l(px(3.))
                    .border_color(c.border)
                    .text_color(c.quote)
                    .child(element),
                WrapKind::Item(marker) => div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(BODY * 2. - 8.))
                            .flex()
                            .justify_end()
                            .children(marker.as_ref().map(|marker| self.marker(marker))),
                    )
                    .child(div().flex_1().min_w_0().flex().flex_col().child(element)),
            };
            element = spaced(div(), wrap.top, wrap.bottom).child(inside);
        }
        // Swift's page CSS: `padding: 24px clamp(16px, 3vw, 40px)`.
        let side = || {
            div()
                .flex_none()
                .w(relative(0.03))
                .min_w(px(16.))
                .max_w(px(40.))
        };
        div()
            .w_full()
            .flex()
            .when(index == 0, |d| d.pt(px(PAGE_PADDING)))
            .when(index + 1 == page.rows.len(), |d| d.pb(px(PAGE_PADDING)))
            .child(side())
            .child(div().flex_1().min_w_0().child(element))
            .child(side())
            .into_any_element()
    }

    /// A list item's bullet, number or checkbox.
    fn marker(&self, marker: &Marker) -> AnyElement {
        let c = self.look.colors;
        match marker {
            Marker::Task(done) => div()
                .mt(px(5.))
                .size(px(13.))
                .rounded(px(3.))
                .border_1()
                .border_color(c.border)
                .when(*done, |d| {
                    d.bg(c.link)
                        .child(crate::workbench::chrome::icon("check", 11., c.link_text))
                })
                .into_any_element(),
            Marker::Number(n) => div().child(format!("{n}.")).into_any_element(),
            Marker::Bullet => div().child("\u{2022}").into_any_element(),
        }
    }

    fn content(
        &mut self,
        page: &Arc<Page>,
        index: usize,
        row: &Row,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = self.look.colors;
        match &row.content {
            Content::Empty => div().into_any_element(),
            Content::Paragraph { text } => self
                .text(page, *text, c.fg, false, BODY, None, cx)
                .into_any_element(),
            Content::Heading { level, text } => {
                let size = heading_size(*level);
                div()
                    .text_size(px(size))
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.heading)
                    .when(*level <= 2, |d| {
                        d.pb(px(size * 0.3)).border_b_1().border_color(c.border)
                    })
                    .child(self.text(page, *text, c.heading, true, size, None, cx))
                    .into_any_element()
            }
            Content::Code {
                code,
                range,
                first,
                last,
            } => self.code(
                page,
                index,
                *code,
                range.clone(),
                (*first, *last),
                window,
                cx,
            ),
            Content::Mermaid { text } => self.mermaid_block(page, index, *text, window, cx),
            Content::TableRow {
                aligns,
                cells,
                head,
                first,
            } => {
                let mut line = div()
                    .flex()
                    .border_l_1()
                    .border_b_1()
                    .when(*first, |d| d.border_t_1())
                    .border_color(c.border);
                for (i, text) in cells.clone().enumerate() {
                    let align = aligns.get(i).copied().unwrap_or(Align::None);
                    line = line.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .py(px(CELL_PADDING))
                            .border_r_1()
                            .border_color(c.border)
                            .when(*head, |d| d.bg(c.code_bg).font_weight(FontWeight::SEMIBOLD))
                            .when(align == Align::Center, |d| d.text_center())
                            .when(align == Align::Right, |d| d.text_right())
                            .child(
                                self.text(page, text, c.fg, *head, BODY, Some(align), cx)
                                    .in_table_row(index),
                            ),
                    );
                }
                line.into_any_element()
            }
            Content::Image { url, alt } => match self.image(url) {
                Some(path) => {
                    let resource = Resource::Path(path.clone().into());
                    let loaded = window.use_asset::<ImgResourceLoader>(&resource, cx);
                    let mut room = None;
                    if loaded.is_none() {
                        room = self.image_files.get(url).and_then(|file| file.size);
                        self.loading.insert(url.clone(), path.clone());
                    }
                    div()
                        .child(
                            gpui_kit::img(path)
                                .max_w_full()
                                // As it sizes itself once it's loaded.
                                .when_some(room, |img, size| {
                                    img.w(size.width)
                                        .h(size.height)
                                        .aspect_ratio(size.width / size.height)
                                })
                                .rounded(px(4.))
                                .object_fit(gpui_kit::ObjectFit::ScaleDown),
                        )
                        .into_any_element()
                }
                // Remote images aren't loaded (the Swift page's CSP allows
                // only file: and data:).
                None => div()
                    .text_color(c.quote)
                    .child(if alt.is_empty() {
                        url.clone()
                    } else {
                        alt.clone()
                    })
                    .into_any_element(),
            },
            Content::Rule => div().h(px(1.)).bg(c.border).into_any_element(),
        }
    }

    /// The file an image is drawn from (`local_image`), looked up as it's
    /// drawn and again every so often.
    fn image(&mut self, url: &str) -> Option<PathBuf> {
        if let Some((checked, path)) = self.images.get(url) {
            if checked.elapsed() < IMAGE_CHECK {
                return path.clone();
            }
        }
        let path = local_image(&self.folder(), url);
        self.images
            .insert(url.to_string(), (Instant::now(), path.clone()));
        path
    }

    /// One of the page's texts at `size`: bold, italic, struck-through and
    /// code runs, and links. `align` is a table cell's.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        page: &Arc<Page>,
        index: usize,
        color: Hsla,
        bold: bool,
        size: f32,
        align: Option<Align>,
        cx: &mut Context<Self>,
    ) -> PageText {
        let c = self.look.colors;
        let text = &page.texts[index];
        let run = |span: &PageSpan| span_run(span, c, color, bold);
        // GPUI lays a text out at one size, and takes its lines to start at
        // the left: the rest are laid out here.
        let plain = !text.has_code() && !matches!(align, Some(Align::Center | Align::Right));
        let element = if plain {
            let runs = text.spans.iter().map(run).collect();
            PageText::plain(index, 0, text.text.clone().into(), runs, &self.screen)
        } else {
            let style = (size, bold, align);
            let kept = self.mixed.get(&index).filter(|(s, _)| *s == style);
            let mixed = match kept {
                Some((_, mixed)) => mixed.clone(),
                None => {
                    let runs = text
                        .spans
                        .iter()
                        .map(|span| MixedRun {
                            run: run(span),
                            code: span.code,
                        })
                        .collect();
                    // Padded 0.4em at its ends, 0.3em in a table.
                    let pad = if align.is_some() { 0.3 } else { 0.4 };
                    let mixed = Rc::new(MixedText::new(
                        text.text.clone().into(),
                        runs,
                        size,
                        pad,
                        c.code_bg,
                    ));
                    if self.mixed.len() >= MAX_MIXED {
                        self.mixed.clear();
                    }
                    self.mixed.insert(index, (style, mixed.clone()));
                    mixed
                }
            };
            PageText::mixed(index, mixed, &self.screen)
        };
        element.selected(self.selected_in(page, index), selection_color(cx))
    }

    fn selected_in(&self, page: &Page, text: usize) -> Option<Range<usize>> {
        let (start, end) = self.selected()?;
        page.selected(text, start, end)
    }

    /// Some lines of a code block, `edges` saying whether they're its first
    /// and its last.
    #[allow(clippy::too_many_arguments)]
    fn code(
        &mut self,
        page: &Arc<Page>,
        row: usize,
        index: usize,
        range: Range<usize>,
        (first, last): (bool, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = self.look.colors;
        let block = &page.codes[index];
        let source = &page.texts[block.text].text;
        let shell = markdown_blocks::is_shell(&block.language);
        let colors = self.colors.get(index).cloned().flatten();
        let runs = code_runs(range.clone(), colors.as_deref().map(|c| &**c), c.fg);
        let lines = PageText::plain(
            block.text,
            range.start,
            SharedString::new(&source[range]),
            runs,
            &self.screen,
        )
        .selected(self.selected_in(page, block.text), selection_color(cx));
        // Long lines scroll sideways rather than being cut off (Swift's
        // `pre { overflow-x: auto }`); shell blocks wrap beside their Run
        // button.
        let body = if shell {
            div().child(lines)
        } else {
            let scroll = self.code_scrolls.entry(index).or_default().clone();
            let width = *self.code_widths.entry(index).or_insert_with(|| {
                let line = SharedString::new(&source[block.widest.clone()]);
                let runs = code_runs(0..line.len(), None, c.fg);
                let shaped = window.text_system().shape_line(line, px(CODE), &runs, None);
                shaped.width().ceil()
            });
            div()
                .relative()
                .child(
                    div()
                        .id(("md-code", row))
                        .whitespace_nowrap()
                        .overflow_x_scroll()
                        // A vertical swipe stays the page's (GPUI turns it
                        // sideways otherwise).
                        .restrict_scroll_to_axis()
                        // The block's rows scroll as one: each is as wide
                        // as its widest line.
                        .track_scroll(&scroll)
                        .child(div().w(width).min_w_full().child(lines)),
                )
                .when(last, |d| d.horizontal_scrollbar(&scroll))
        };
        div()
            .relative()
            .px(px(16.))
            .when(shell, |d| d.pr(px(72.)))
            .border_l_1()
            .border_r_1()
            .when(first, |d| d.pt(px(14.)).border_t_1().rounded_t(px(6.)))
            .when(last, |d| d.pb(px(14.)).border_b_1().rounded_b(px(6.)))
            .border_color(c.border)
            .bg(c.code_bg)
            .font_family(MONO)
            .text_size(px(CODE))
            // The pre's own 1.6 lines at the body size hold the code's
            // lines.
            .line_height(px(BODY * LINE_HEIGHT))
            .child(body)
            .when(shell && first, |d| {
                d.child(self.run_button(row, page.clone(), block.text, cx))
            })
            .into_any_element()
    }

    /// A shell block's Run button.
    fn run_button(
        &self,
        row: usize,
        page: Arc<Page>,
        text: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = self.look.colors;
        let screen = self.screen.clone();
        div()
            .id(("md-run", row))
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(c.fg.opacity(0.4))
            .bg(c.fg.opacity(0.15))
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(12.))
            .line_height(relative(1.3))
            .opacity(0.75)
            .hover(|s| s.opacity(1.))
            .cursor_pointer()
            .on_click(cx.listener(move |preview, _, _, cx| {
                let command = markdown_blocks::shell_command(&page.texts[text].text);
                preview.act(format!("run:{command}"), cx);
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, _| screen.buttons.borrow_mut().push(bounds),
                )
                .absolute()
                .size_full(),
            )
            .child("\u{25b6} Run")
    }

    /// A fenced `mermaid` block: draws the cached theme-aware SVG with a
    /// subtle Source toggle, or falls back cleanly to the fenced source code
    /// while rendering, when toggled, or if parsing fails.
    fn mermaid_block(
        &mut self,
        page: &Arc<Page>,
        row: usize,
        text: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = self.look.colors;
        let source = &page.texts[text].text;
        let show_source = self.mermaid_source_open.contains(&text);
        let cached = self.mermaid_cache.get(source, &self.look.mermaid).cloned();

        if let (
            false,
            Some(MermaidEntry::Ready {
                image,
                width,
                height,
            }),
        ) = (show_source, &cached)
        {
            let width = *width;
            let height = *height;
            return div()
                .relative()
                .p(px(14.))
                .rounded(px(6.))
                .border_1()
                .border_color(c.border)
                .bg(c.bg)
                .flex()
                .justify_center()
                .child(
                    gpui_kit::img(image.clone())
                        .max_w_full()
                        .w(px(width))
                        .h(px(height))
                        .aspect_ratio(width / height.max(1.0))
                        .object_fit(gpui_kit::ObjectFit::ScaleDown),
                )
                .child(self.mermaid_toggle_button(row, text, "Source", cx))
                .into_any_element();
        }

        // Fallback or Source view: selectable monospace code block.
        let runs = code_runs(0..source.len(), None, c.fg);
        let lines = PageText::plain(
            text,
            0,
            SharedString::new(source.as_ref()),
            runs,
            &self.screen,
        )
        .selected(self.selected_in(page, text), selection_color(cx));

        let width = *self.mermaid_widths.entry(text).or_insert_with(|| {
            let widest_line = source
                .split('\n')
                .max_by_key(|line| line.len())
                .unwrap_or("");
            let line = SharedString::new(widest_line);
            let runs = code_runs(0..line.len(), None, c.fg);
            let shaped = window.text_system().shape_line(line, px(CODE), &runs, None);
            shaped.width().ceil()
        });
        let scroll = self.mermaid_scrolls.entry(text).or_default().clone();

        let toggle_ready = matches!(cached, Some(MermaidEntry::Ready { .. }));
        let failure_note = match &cached {
            Some(MermaidEntry::Failed(reason)) => Some(reason.clone()),
            _ => None,
        };

        div()
            .relative()
            .px(px(16.))
            .py(px(14.))
            .when(toggle_ready, |d| d.pr(px(82.)))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.code_bg)
            .font_family(MONO)
            .text_size(px(CODE))
            .line_height(px(BODY * LINE_HEIGHT))
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id(("md-mermaid-code", row))
                            .whitespace_nowrap()
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&scroll)
                            .child(div().w(width).min_w_full().child(lines)),
                    )
                    .horizontal_scrollbar(&scroll),
            )
            .when(toggle_ready, |d| {
                d.child(self.mermaid_toggle_button(row, text, "Diagram", cx))
            })
            .when_some(failure_note, |d, note| {
                d.child(
                    div()
                        .mt(px(8.))
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(c.border)
                        .font_family(crate::workbench::UI_FONT)
                        .text_size(px(11.5))
                        .line_height(relative(1.3))
                        .text_color(c.quote)
                        .child(format!("Mermaid preview unavailable ({note})")),
                )
            })
            .into_any_element()
    }

    /// Subtle toggle button on a rendered Mermaid diagram (or its Source view).
    fn mermaid_toggle_button(
        &self,
        row: usize,
        text: usize,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = self.look.colors;
        let screen = self.screen.clone();
        div()
            .id(("md-mermaid-toggle", row))
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(c.fg.opacity(0.35))
            .bg(c.bg.opacity(0.85))
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(11.5))
            .line_height(relative(1.3))
            .text_color(c.fg)
            .opacity(0.65)
            .hover(|s| s.opacity(1.))
            .cursor_pointer()
            .on_click(cx.listener(move |preview, _, _, cx| {
                if !preview.mermaid_source_open.remove(&text) {
                    preview.mermaid_source_open.insert(text);
                }
                preview.list.remeasure_items(row..row + 1);
                cx.notify();
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, _| screen.buttons.borrow_mut().push(bounds),
                )
                .absolute()
                .size_full(),
            )
            .child(label)
    }

    /// The SVG drawn centered and scaled down to fit.
    fn svg_element(&self) -> AnyElement {
        let body = match &self.svg {
            None => div().into_any_element(),
            Some(None) => div()
                .child("This SVG is too large to preview, or its size can't be read.")
                .into_any_element(),
            Some(Some(image)) => gpui_kit::img(image.clone())
                .max_w_full()
                .max_h_full()
                .object_fit(gpui_kit::ObjectFit::Contain)
                .into_any_element(),
        };
        div()
            .id("svg-preview")
            .size_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .child(body)
            .into_any_element()
    }

    /// The rows, under the page's keys and pointer.
    fn page_element(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = self.look.colors;
        let (preview, focus) = (cx.entity(), self.focus.clone());
        let painted = preview.clone();
        div()
            .id("markdown-preview")
            .relative()
            .size_full()
            // A click takes the keyboard, as the Swift preview's web view
            // does, so ⌘A selects the page and ⌘C copies from it.
            .key_context(CONTEXT)
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .on_action({
                let preview = preview.clone();
                move |_: &SelectAll, window, cx| {
                    // Any other selection in the window goes.
                    TextSelection::clear(window, cx);
                    preview.update(cx, |preview, cx| preview.select_all(cx));
                }
            })
            .on_action(cx.listener(|preview, _: &Copy, _, cx| {
                let text = preview.selected_text();
                if text.is_empty() {
                    cx.propagate();
                } else {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }))
            .bg(c.bg)
            .text_color(c.fg)
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(BODY))
            .line_height(relative(LINE_HEIGHT))
            // Under the rows, so a scrollbar or button over them has a
            // press first.
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        Self::follow_pointer(&preview, hitbox, bounds, window, cx);
                        Self::guess_heights(&preview, cx);
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(list(self.list.clone(), cx.processor(Self::render_row)).size_full())
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, cx| Self::show_cursor(&painted, &hitbox, window, cx),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .vertical_scrollbar(&self.list)
            .into_any_element()
    }
}

impl Render for MarkdownPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        if !crate::debug_snapshot::drawing_afresh() {
            self.renders += 1;
        }
        self.refresh_look(cx);
        self.check_loading(window, cx);
        self.screen.clear();
        let body = if self.is_svg() {
            self.svg_element()
        } else {
            self.page_element(cx)
        };
        let find = |next: Option<bool>| {
            let editor = self.editor.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = editor.update(cx, |editor, cx| match next {
                    Some(forward) => editor.find_next(forward, window, cx),
                    None => editor.toggle_replace(window, cx),
                });
            }
        };
        let (next, previous, replace) = (find(Some(true)), find(Some(false)), find(None));
        div()
            .size_full()
            // Find works from the preview as from the editor it's beside.
            .key_context(crate::editor::keys::CONTEXT)
            .on_action(move |_: &crate::editor::keys::FindNext, w, cx| next(w, cx))
            .on_action(move |_: &crate::editor::keys::FindPrevious, w, cx| previous(w, cx))
            .on_action(move |_: &crate::editor::keys::FindReplace, w, cx| replace(w, cx))
            .on_action({
                let editor = self.editor.clone();
                move |_: &gpui_kit::component::input::Escape, window, cx| {
                    let closed = editor.update(cx, |editor, cx| editor.find_escape(window, cx));
                    if !closed.unwrap_or(false) {
                        cx.propagate();
                    }
                }
            })
            // Files dropped on it open, as on the editor.
            .on_drop(cx.listener(|preview, paths: &ExternalPaths, _, cx| {
                for path in paths.paths().iter().filter(|p| p.is_file()) {
                    preview.act(format!("open:{}", path.display()), cx);
                }
            }))
            .on_drop(cx.listener(
                |preview, dragged: &crate::workbench::file_tree_actions::DraggedPath, _, cx| {
                    if dragged.0.is_file() {
                        preview.act(format!("open:{}", dragged.0.display()), cx);
                    }
                },
            ))
            .child(body)
    }
}

/// One command of the headless snapshots' `preview-do=` on a preview: mouse
/// events given to its window only, at texts it has on screen. Commands:
///
///     click TEXT, double TEXT, triple TEXT    at TEXT's first character
///     shift-click TEXT
///     drag TEXT => TEXT       from one's start to the other's
///     cover TEXT              a drag from the left part of its first
///                             character to the right part of its last
///     inside TEXT             the same, from the right part of its first
///                             to the left part of its last
///     press TEXT              the button held there
///     move-to TEXT            the pointer moved, the button down
///     move-above, move-below  past the preview's top or bottom edge
///     hover TEXT              the pointer there, no button down
///     release                 the button let go where the pointer is
///     select-all              as ⌘A does in the preview
///     button                  a click on the first Run button on screen
///     scroll POINTS           a wheel step (negative scrolls down)
///     end                     to the last row
#[cfg(debug_assertions)]
pub(crate) fn debug_preview(
    preview: &Entity<MarkdownPreview>,
    command: &str,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    use gpui_kit::{point, Modifiers, PlatformInput, ScrollDelta, ScrollWheelEvent};
    thread_local! {
        static POINTER: std::cell::Cell<Point<Pixels>> = std::cell::Cell::default();
    }
    let (command, argument) = command.split_once(' ').unwrap_or((command, ""));
    window.draw(cx).clear(cx);
    let find = |wanted: &str, cx: &App| {
        let preview = preview.read(cx);
        preview
            .page
            .texts
            .iter()
            .enumerate()
            .find_map(|(i, text)| {
                let place = preview.screen.place(i, text.text.find(wanted)?, 0.);
                Some(place? + point(px(2.), px(0.)))
            })
            .ok_or_else(|| format!("preview-do={command}: “{wanted}” isn't on screen"))
    };
    let press = |position, click_count, shift, window: &mut Window, cx: &mut App| {
        POINTER.set(position);
        let event = MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers {
                shift,
                ..Default::default()
            },
            click_count,
            first_mouse: false,
        };
        window.dispatch_event(PlatformInput::MouseDown(event), cx);
    };
    let move_to = |position, window: &mut Window, cx: &mut App| {
        POINTER.set(position);
        let event = MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        };
        window.dispatch_event(PlatformInput::MouseMove(event), cx);
    };
    let release = |click_count, window: &mut Window, cx: &mut App| {
        let event = MouseUpEvent {
            button: MouseButton::Left,
            position: POINTER.get(),
            modifiers: Modifiers::default(),
            click_count,
        };
        window.dispatch_event(PlatformInput::MouseUp(event), cx);
    };
    let page = preview.read(cx).list.viewport_bounds();
    match command {
        "click" | "shift-click" | "double" | "triple" => {
            let at = find(argument, cx)?;
            let clicks = match command {
                "double" => 2,
                "triple" => 3,
                _ => 1,
            };
            for click in 1..=clicks {
                press(at, click, command == "shift-click", window, cx);
                window.draw(cx).clear(cx);
                release(click, window, cx);
            }
        }
        "drag" => {
            let (from, to) = argument.split_once(" => ").unwrap_or((argument, argument));
            let (from, to) = (find(from, cx)?, find(to, cx)?);
            press(from, 1, false, window, cx);
            window.draw(cx).clear(cx);
            move_to(to - point(px(2.), px(0.)), window, cx);
            release(1, window, cx);
        }
        "cover" | "inside" => {
            let last = argument.char_indices().next_back().map_or(0, |(i, _)| i);
            let (left, right) = if command == "cover" {
                (0.25, 0.75)
            } else {
                (0.75, 0.25)
            };
            let ends = {
                let preview = preview.read(cx);
                let mut texts = preview.page.texts.iter().enumerate();
                texts.find_map(|(i, text)| {
                    let at = text.text.find(argument)?;
                    let place = |at, across| preview.screen.place(i, at, across);
                    Some((place(at, left)?, place(at + last, right)?))
                })
            };
            let (from, to) =
                ends.ok_or_else(|| format!("preview-do={command}: “{argument}” isn't on screen"))?;
            press(from, 1, false, window, cx);
            window.draw(cx).clear(cx);
            move_to(to, window, cx);
            release(1, window, cx);
        }
        "hover" => {
            let event = MouseMoveEvent {
                position: find(argument, cx)?,
                pressed_button: None,
                modifiers: Modifiers::default(),
            };
            window.dispatch_event(PlatformInput::MouseMove(event), cx);
        }
        "press" => press(find(argument, cx)?, 1, false, window, cx),
        "move-to" => move_to(find(argument, cx)? - point(px(2.), px(0.)), window, cx),
        "move-above" => move_to(page.origin + point(px(60.), px(-30.)), window, cx),
        "move-below" => move_to(page.bottom_left() + point(px(60.), px(15.)), window, cx),
        "release" => release(1, window, cx),
        "select-all" => {
            // To whatever a click has given the keyboard.
            window.dispatch_action(Box::new(SelectAll), cx);
        }
        "button" => {
            let button = preview.read(cx).screen.buttons.borrow().first().copied();
            let button = button.ok_or("preview-do=button: none on screen")?;
            press(button.center(), 1, false, window, cx);
            window.draw(cx).clear(cx);
            release(1, window, cx);
        }
        "scroll" => {
            let by = argument.parse().unwrap_or(0.);
            // Under the pointer, when it's over the page.
            let pointer = window.mouse_position();
            let position = if page.contains(&pointer) {
                pointer
            } else {
                page.center()
            };
            let event = ScrollWheelEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(by))),
                ..Default::default()
            };
            window.dispatch_event(PlatformInput::ScrollWheel(event), cx);
        }
        "end" => preview.update(cx, |preview, cx| {
            // Not `scroll_to_reveal_item`: it takes rows not measured yet
            // as having no height, and stops short of the end.
            preview.list.scroll_to_end();
            cx.notify();
        }),
        _ => return Err(format!("preview-do: unknown command “{command}”")),
    }
    Ok(())
}

/// What a preview shows, for `preview-do=`'s answer: the window's selected
/// text (what ⌘C copies), the texts on screen, the rows, the one at the
/// top, how many code blocks have their colors, and how often it's been
/// drawn.
#[cfg(debug_assertions)]
pub(crate) fn debug_shown(
    preview: &Entity<MarkdownPreview>,
    window: &mut Window,
    cx: &mut App,
) -> serde_json::Value {
    window.draw(cx).clear(cx);
    let selected = TextSelection::selected_text(window, cx);
    // The pictures that have loaded, in pixels, by link.
    let images: Vec<(String, PathBuf)> = preview
        .read(cx)
        .image_files
        .iter()
        .map(|(link, file)| (link.clone(), file.path.clone()))
        .collect();
    let images: serde_json::Map<String, serde_json::Value> = images
        .into_iter()
        .filter_map(|(link, path)| {
            let loaded = cx.fetch_asset::<ImgResourceLoader>(&Resource::Path(path.into()))?;
            let size = loaded.ok()?.size(0);
            Some((link, vec![size.width.0, size.height.0].into()))
        })
        .collect();
    let preview = preview.read(cx);
    let mut shown: Vec<(usize, usize, usize)> = preview
        .screen
        .texts
        .borrow()
        .iter()
        .map(|t| (t.text, t.start, t.len))
        .collect();
    shown.sort();
    // Where each text on screen starts, from the top of the preview.
    let origin = preview.list.viewport_bounds().origin.y;
    let places: serde_json::Map<String, serde_json::Value> = preview
        .screen
        .texts
        .borrow()
        .iter()
        .filter(|t| t.start == 0)
        .map(|t| {
            let text = preview.page.texts[t.text].text.to_string();
            (text, f32::from(t.bounds.top() - origin).into())
        })
        .collect();
    let shown: Vec<&str> = shown
        .into_iter()
        .map(|(text, start, len)| &preview.page.texts[text].text[start..start + len])
        .collect();
    serde_json::json!({
        "selected": selected,
        "shown": shown,
        "places": places,
        "pointing": preview.screen.over_link.get(),
        "rows": preview.page.rows.len(),
        "top": preview.list.logical_scroll_top().item_ix,
        "code": preview.colors.len(),
        "highlighted": preview.colors.iter().flatten().filter(|c| !c.is_empty()).count(),
        "renders": preview.renders,
        "images": images,
    })
}

/// A span's run (its whole text) in the page's font, or the code font.
pub(crate) fn span_run(span: &PageSpan, c: MarkdownColors, color: Hsla, bold: bool) -> TextRun {
    let mut font = gpui_kit::font(if span.code {
        MONO
    } else {
        crate::workbench::UI_FONT
    });
    font.features = gpui_kit::FontFeatures::disable_ligatures();
    if span.bold || bold {
        font.weight = FontWeight::BOLD;
    }
    if span.italic {
        font.style = FontStyle::Italic;
    }
    let color = if span.link.is_some() { c.link } else { color };
    TextRun {
        len: span.range.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: span.strike.then_some(StrikethroughStyle {
            thickness: px(1.),
            color: Some(color),
        }),
    }
}

type CodeColorSpan = (Range<usize>, Option<Hsla>, bool);

/// The runs of the code in `range`, in its colors (plain without any).
fn code_runs(range: Range<usize>, colors: Option<&[CodeColorSpan]>, plain: Hsla) -> Vec<TextRun> {
    let mut font = gpui_kit::font(MONO);
    font.features = gpui_kit::FontFeatures::disable_ligatures();
    let run = |len: usize, color: Option<Hsla>, italic: bool| {
        let mut font = font.clone();
        if italic {
            font.style = FontStyle::Italic;
        }
        TextRun {
            len,
            font,
            color: color.unwrap_or(plain),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    };
    let mut runs = Vec::new();
    let mut at = range.start;
    let colors = colors.unwrap_or_default();
    let first = colors.partition_point(|(r, ..)| r.end <= range.start);
    for (colored, color, italic) in &colors[first..] {
        if colored.start >= range.end {
            break;
        }
        let (start, end) = (colored.start.max(at), colored.end.min(range.end));
        if start > at {
            runs.push(run(start - at, None, false));
        }
        runs.push(run(end - start, *color, *italic));
        at = end;
    }
    if at < range.end || runs.is_empty() {
        runs.push(run(range.end - at, None, false));
    }
    runs
}

fn selection_color(cx: &App) -> Hsla {
    gpui_kit::base::Theme::global(cx).tokens.colors.selection
}

impl crate::workbench::Workbench {
    /// A Run button in a preview (the Swift `runFromPreview`): in a trusted
    /// folder a plain command runs in a terminal of the preview's tab that
    /// waits at its prompt, else in a new terminal below; anything else is
    /// put in the input bar to check first, or copied when there's no
    /// input bar.
    pub(crate) fn run_from_preview(
        &mut self,
        editor: &gpui_kit::Entity<EditorTab>,
        raw: &str,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        use crate::tasks::{toast, ToastKind};
        let Some(command) = impulse_kit::markdown_preview::run_command(raw) else {
            return;
        };
        let path = editor.read(cx).path.clone();
        let directory = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::workbench::workspace::home);
        let trusted = self.trust.is_trusted(&path.to_string_lossy());
        let run_now = trusted && command.is_plain;
        let note = if trusted {
            "Check the command, then press Return to run it."
        } else {
            "This folder isn't trusted: check the command, then press Return to run it."
        };
        let input_bar = crate::settings::store::SettingsStore::get(cx).terminal_context_bar;
        // A terminal at its prompt in the preview's own tab.
        let editor_id = editor.entity_id();
        let waiting = self
            .workspace()
            .tabs
            .iter()
            .find(|t| {
                t.surfaces()
                    .iter()
                    .any(|(_, s)| s.editor().is_some_and(|e| e.entity_id() == editor_id))
            })
            .and_then(|t| {
                t.surfaces().into_iter().find_map(|(_, s)| {
                    s.terminal()
                        .filter(|term| !term.read(cx).command_running && !term.read(cx).direct)
                        .cloned()
                })
            })
            .filter(|_| input_bar);
        if let Some(terminal) = waiting {
            if run_now {
                terminal.update(cx, |t, cx| {
                    t.run_checked(command.text.clone(), false, cx);
                    t.focus(window, cx);
                });
            } else {
                terminal.update(cx, |t, cx| {
                    let text = command.text.clone();
                    t.editor.update(cx, |e, cx| e.set_text(&text, cx));
                    t.bar_text_changed(cx);
                    t.focus(window, cx);
                });
                toast(window, cx, ToastKind::Info, note.into(), None, None);
            }
            return;
        }
        if !run_now && !input_bar {
            // Nowhere to put it for checking first.
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(command.text));
            return toast(
                window,
                cx,
                ToastKind::Info,
                "Copied the command: paste it into a terminal to check and run it.".into(),
                None,
                None,
            );
        }
        let commands = if run_now {
            vec![command.text.clone()]
        } else {
            Vec::new()
        };
        let surface = self.new_terminal(directory, commands, window, cx);
        if !run_now {
            if let Some(terminal) = surface.terminal() {
                let text = command.text.clone();
                terminal.update(cx, |t, cx| {
                    t.editor.update(cx, |e, cx| e.set_text(&text, cx));
                    t.bar_text_changed(cx);
                });
            }
        }
        self.split_focused(
            surface,
            impulse_kit::layout_tree::SplitAxis::Vertical,
            window,
            cx,
        );
        if !run_now {
            toast(window, cx, ToastKind::Info, note.into(), None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn images_load_only_from_the_files_own_repository() {
        let base = std::env::temp_dir().join(format!("impulse-md-images-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::create_dir_all(repo.join("assets")).unwrap();
        std::fs::write(repo.join("assets/a.png"), "png").unwrap();
        std::fs::write(base.join("outside.png"), "png").unwrap();
        std::os::unix::fs::symlink(base.join("outside.png"), repo.join("docs/link.png")).unwrap();
        let docs = repo.join("docs");
        assert_eq!(
            local_image(&docs, "../assets/a.png"),
            Some(repo.join("assets/a.png"))
        );
        assert_eq!(local_image(&docs, "../../outside.png"), None);
        assert_eq!(local_image(&docs, "/net/example.com/x.png"), None);
        assert_eq!(local_image(&docs, "link.png"), None);
        assert_eq!(local_image(&docs, "https://example.com/x.png"), None);
        assert_eq!(local_image(&docs, "missing.png"), None);
        // Links open the same way: inside the repository, through no link.
        std::fs::write(repo.join("docs/guide.md"), "# Guide").unwrap();
        let link = |href: &str| match markdown_blocks::resolve_link(href, &docs) {
            markdown_blocks::LinkTarget::File(path) => local_link(&docs, &path),
            _ => None,
        };
        assert_eq!(link("guide.md"), Some(repo.join("docs/guide.md")));
        assert_eq!(link("../assets"), Some(repo.join("assets")));
        assert_eq!(link("../../outside.png"), None);
        assert_eq!(link("file:///net/example.com/share/x.md"), None);
        assert_eq!(link("/net/example.com/share/x.md"), None);
        assert_eq!(link("/etc/passwd"), None);
        assert_eq!(link("link.png"), None);
        assert_eq!(link("missing.md"), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn code_colors_are_cut_to_the_rows_lines() {
        let red = gpui_kit::red();
        let blue = gpui_kit::blue();
        let plain = gpui_kit::black();
        // let x = 1\nfoo
        let colors = vec![(0..3, Some(red), false), (8..9, Some(blue), true)];
        let runs = |range| -> Vec<(usize, Hsla)> {
            code_runs(range, Some(&colors), plain)
                .iter()
                .map(|r| (r.len, r.color))
                .collect()
        };
        assert_eq!(runs(0..9), [(3, red), (5, plain), (1, blue)]);
        assert_eq!(runs(1..6), [(2, red), (3, plain)]);
        assert_eq!(runs(10..13), [(3, plain)]);
        assert_eq!(runs(10..10), [(0, plain)]);
    }

    #[test]
    fn edits_are_parsed_after_a_pause_or_every_so_often() {
        let ms = Duration::from_millis;
        // One edit waits for the pause.
        assert_eq!(parse_wait(ms(0), ms(0)), PARSE_DELAY);
        assert_eq!(parse_wait(ms(60), ms(60)), ms(0));
        // More put it off, but not for ever.
        assert_eq!(parse_wait(ms(100), ms(10)), ms(50));
        assert_eq!(parse_wait(ms(240), ms(0)), ms(10));
        assert_eq!(parse_wait(ms(250), ms(0)), ms(0));
        assert_eq!(parse_wait(ms(9000), ms(0)), ms(0));
    }

    #[test]
    fn an_images_size_is_read_from_its_header() {
        let folder = std::env::temp_dir().join(format!("impulse-md-sizes-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = folder.join(name);
            std::fs::write(&path, bytes).unwrap();
            image_size(&path).map(|s| (f32::from(s.width), f32::from(s.height)))
        };
        let shot = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../docs/images/getting-started-window-tour.png");
        let (width, height) = image::image_dimensions(&shot).unwrap();
        // By what's in it, whatever its name says.
        assert_eq!(
            file("shot.jpg", &std::fs::read(&shot).unwrap()),
            Some((width as f32, height as f32))
        );
        assert_eq!(
            file("a.svg", br#"<svg width="40" viewBox="0 0 20 10"></svg>"#),
            Some((40., 20.))
        );
        assert_eq!(file("notes.txt", b"not an image"), None);
        assert_eq!(file("empty.png", b""), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn mermaid_cache_keys_by_source_and_theme_and_evicts_past_limit() {
        let dark =
            MermaidTheme::from_theme(&impulse_kit::theme::builtin_theme("tokyo-night").unwrap());
        let light = MermaidTheme::from_theme(
            &impulse_kit::theme::builtin_theme("catppuccin-latte").unwrap(),
        );
        let svg_renderer = SvgRenderer::new(Arc::new(()));
        let src: Arc<str> = "flowchart LR\nA[Build] --> B[Test]".into();

        let dark_entry = render_mermaid_entry(&src, &dark, &svg_renderer);
        let light_entry = render_mermaid_entry(&src, &light, &svg_renderer);
        assert!(matches!(dark_entry, MermaidEntry::Ready { .. }));
        assert!(matches!(light_entry, MermaidEntry::Ready { .. }));

        // Invalid diagram falls back to Failed without panicking.
        let failed = render_mermaid_entry("unknownDiagram\nx -> y", &dark, &svg_renderer);
        assert!(matches!(failed, MermaidEntry::Failed(_)));

        let mut cache = MermaidCache::default();
        assert!(cache
            .insert(src.clone(), dark.clone(), dark_entry)
            .is_empty());
        assert!(cache.contains(&src, &dark));
        assert!(!cache.contains(&src, &light));

        assert!(cache
            .insert(src.clone(), light.clone(), light_entry)
            .is_empty());
        assert_eq!(cache.len(), 2);

        // Filling past MAX_MERMAID_CACHE evicts oldest entries and returns their RenderImages.
        let mut evicted_count = 0usize;
        for i in 0..MAX_MERMAID_CACHE {
            let s: Arc<str> = format!("flowchart TD\nA{i} --> B{i}").into();
            let entry = render_mermaid_entry(&s, &dark, &svg_renderer);
            evicted_count += cache.insert(s, dark.clone(), entry).len();
        }
        assert_eq!(cache.len(), MAX_MERMAID_CACHE);
        assert!(evicted_count >= 2);

        // Draining on tab release returns all remaining RenderImages and empties the cache.
        let drained = cache.drain_images();
        assert_eq!(drained.len(), MAX_MERMAID_CACHE);
        assert_eq!(cache.len(), 0);
    }
}
