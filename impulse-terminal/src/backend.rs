//! Terminal backend — owns the alacritty_terminal::Term and PTY event loop.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event as AlacEvent, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags as AlacFlags;
use alacritty_terminal::term::{Term, TermDamage, TermMode};
use alacritty_terminal::tty::{self, EventedPty, EventedReadWrite, Options as PtyOptions};
use alacritty_terminal::vte::ansi::{
    Color as AlacColor, CursorShape as AlacCursorShape, NamedColor, Rgb as AlacRgb,
};
use alacritty_terminal::vte::ansi::{Handler, Processor};
use crossbeam_channel::{Receiver, Sender};
use polling::{Event as PollingEvent, Events, PollMode, Poller};

use crate::blocks::{
    CommandBlockTracker, TerminalBlockId, TerminalCommandBlock, TerminalCommandBlockSummary,
};
use crate::buffer::{self, HighlightRange};
use crate::config::TerminalConfig;
use crate::event::TerminalEvent;
use crate::graphics::{self, ImageLayer, ImageStore, TerminalImage};
use crate::grid::{CellFlags, CursorShape, CursorState, RgbColor, TerminalMode};
use crate::history::{
    command_history_rerun_input, CommandHistoryContext, CommandHistoryQuery, CommandHistoryRecord,
    CommandHistorySearchResult, CommandHistoryStore,
};
use crate::left_behind;
use crate::osc_scanner::{OscEvent, OscEventSpan, OscScanner, OscSkip, MAX_CLIPBOARD_OSC_LEN};
use crate::search::{
    Look, Rows, Scan, SearchJob, SearchResult, SearchStats, SearchStep, TerminalSearch,
};

// ---------------------------------------------------------------------------
// Event proxy — bridges alacritty events to our channel
// ---------------------------------------------------------------------------

/// Wakes the frontend when events are waiting, at most once per poll: the
/// frontend's `poll_events` re-arms it before draining, so an event that
/// arrives mid-drain still triggers one more (possibly empty) poll. Once
/// more in between for an event that can't wait (`is_urgent`), as a
/// frontend may put off its poll while output floods in.
pub(crate) struct WakeNotifier {
    armed: AtomicBool,
    urgent_armed: AtomicBool,
    callback: Mutex<Option<WakeCallback>>,
}

/// Called with whether something urgent is waiting.
type WakeCallback = Box<dyn Fn(bool) + Send + Sync>;

/// What the user watches for rather than reads: the shell's prompt, a
/// command's end, the program asking for a password, the shell exiting.
fn is_urgent(event: &TerminalEvent) -> bool {
    use TerminalEvent as E;
    matches!(
        event,
        E::PromptStart
            | E::CommandEnd(_)
            | E::CommandBlockEnded(_)
            | E::PasswordInputChanged(_)
            | E::ChildExited(_)
            | E::StartFailed
            | E::Exit
    )
}

impl WakeNotifier {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(true),
            urgent_armed: AtomicBool::new(true),
            callback: Mutex::new(None),
        }
    }

    fn notify(&self, urgent: bool) {
        let first = self.armed.swap(false, Ordering::AcqRel);
        let urgent = urgent && self.urgent_armed.swap(false, Ordering::AcqRel);
        if first || urgent {
            if let Ok(callback) = self.callback.lock() {
                if let Some(callback) = callback.as_ref() {
                    callback(urgent);
                }
            }
        }
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
        self.urgent_armed.store(true, Ordering::Release);
    }
}

/// The frontend's event channel: sending also wakes the frontend.
#[derive(Clone)]
struct EventSink {
    tx: Sender<TerminalEvent>,
    notifier: Arc<WakeNotifier>,
}

impl EventSink {
    /// Queue an event and wake the frontend. False if the frontend is gone.
    fn send(&self, event: TerminalEvent) -> bool {
        let urgent = is_urgent(&event);
        let sent = self.tx.send(event).is_ok();
        self.notifier.notify(urgent);
        sent
    }
}

/// Answers to programs' queries, on their way to the reader thread. They
/// are made there too, as the query is parsed, so it sends them before it
/// waits for more output: a program waiting for one (a shell's prompt, an
/// editor starting) never waits for the main thread's frame.
#[derive(Clone)]
struct Replies(Sender<BackendMsg>);

impl Replies {
    fn send(&self, text: String) {
        let _ = self.0.send(BackendMsg::Reply(text.into_bytes()));
    }
}

#[derive(Clone)]
struct EventProxy {
    event_tx: EventSink,
    replies: Replies,
    wakeup_pending: Arc<AtomicBool>,
    /// Snapshot of the configured palette for answering OSC 4/10/11/12 color
    /// queries (TUI apps use these to detect light vs dark backgrounds).
    /// Shared with the backend, which refreshes it on theme changes. Runtime
    /// OSC 4 color overrides are not reflected here: this is called from the
    /// PTY reader thread while the Term is locked, so it must not touch Term.
    query_colors: Arc<RwLock<[RgbColor; 269]>>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: AlacEvent) {
        match event {
            AlacEvent::PtyWrite(text) => {
                self.replies.send(text);
            }
            AlacEvent::Wakeup => {
                send_wakeup(&self.event_tx, &self.wakeup_pending);
            }
            AlacEvent::Title(title) => {
                let _ = self
                    .event_tx
                    .send(TerminalEvent::TitleChanged(sanitize_title(&title)));
            }
            AlacEvent::ResetTitle => {
                let _ = self.event_tx.send(TerminalEvent::ResetTitle);
            }
            AlacEvent::Bell => {
                let _ = self.event_tx.send(TerminalEvent::Bell);
            }
            AlacEvent::Exit => {
                let _ = self.event_tx.send(TerminalEvent::Exit);
            }
            AlacEvent::ChildExit(status) => {
                // ExitStatus -> i32: use code() which returns Option<i32>, defaulting to -1.
                let code = status.code().unwrap_or(-1);
                let _ = self.event_tx.send(TerminalEvent::ChildExited(code));
            }
            AlacEvent::ClipboardStore(_, text) => {
                // The scanner already drops longer OSC 52 writes unparsed.
                if text.len() <= MAX_CLIPBOARD_BYTES {
                    let _ = self.event_tx.send(TerminalEvent::ClipboardStore(text));
                }
            }
            AlacEvent::ClipboardLoad(_, _) => {
                let _ = self.event_tx.send(TerminalEvent::ClipboardLoad);
            }
            AlacEvent::CursorBlinkingChange => {
                let _ = self.event_tx.send(TerminalEvent::CursorBlinkingChange);
            }
            AlacEvent::ColorRequest(index, format) => {
                let color = {
                    let palette = self.query_colors.read().unwrap();
                    palette[index.min(palette.len() - 1)]
                };
                let response = format(AlacRgb {
                    r: color.r,
                    g: color.g,
                    b: color.b,
                });
                self.replies.send(response);
            }
            AlacEvent::TextAreaSizeRequest(_) | AlacEvent::MouseCursorDirty => {}
        }
    }
}

fn send_wakeup(event_tx: &EventSink, wakeup_pending: &AtomicBool) {
    if wakeup_pending
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        && !event_tx.send(TerminalEvent::Wakeup)
    {
        wakeup_pending.store(false, Ordering::Release);
    }
}

/// Where the shell integration finds its nonce (and unsets it, so programs
/// the shell runs don't inherit it).
const SHELL_NONCE_VAR: &str = "IMPULSE_SHELL_NONCE";

/// 128 random bits, hex.
fn random_nonce() -> String {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(target_os = "macos")]
fn fill_random(bytes: &mut [u8]) {
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
}

#[cfg(target_os = "linux")]
fn fill_random(bytes: &mut [u8]) {
    let mut filled = 0;
    while filled < bytes.len() {
        let rest = &mut bytes[filled..];
        let n = unsafe { libc::getrandom(rest.as_mut_ptr().cast(), rest.len(), 0) };
        if n > 0 {
            filled += n as usize;
        } else if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            panic!("getrandom failed: {}", io::Error::last_os_error());
        }
    }
}

/// Most bytes read from the PTY before the loop handles queued input,
/// resizes and shutdown again.
const MAX_READ_PER_PASS: usize = 256 * 1024;

/// Longest window title passed on, in characters (the scanner also drops
/// title OSCs over `MAX_TITLE_OSC_LEN` bytes before alacritty stores them).
const MAX_TITLE_CHARS: usize = 1024;
/// Largest clipboard write (OSC 52) passed on: what the scanner's limit on
/// its base64 allows.
const MAX_CLIPBOARD_BYTES: usize = MAX_CLIPBOARD_OSC_LEN / 4 * 3;
/// Longest OSC 8 hyperlink target Impulse acts on.
const MAX_HYPERLINK_URI_LEN: usize = 4096;

/// Rows alacritty may keep past the configured scrollback until Impulse
/// trims them. alacritty drops the oldest line silently once its history is
/// full, which would leave command-block rows pointing at the wrong text;
/// with room to spare, Impulse does the dropping and counts every line.
const SCROLLBACK_HEADROOM: usize = 1000;

/// Absolute grid row of the cursor: lines dropped from the scrollback +
/// history depth + on-screen line. Stable across scrolling, exact under line
/// wrapping.
fn absolute_cursor_row<T: EventListener>(term: &Term<T>, row_base: i64) -> i64 {
    let grid = term.grid();
    row_base + grid.history_size() as i64 + i64::from(grid.cursor.point.line.0)
}

/// Drop the scrollback lines past `max` (the headroom above it filled up
/// since the last trim). Returns how many went, to add to the block
/// tracker's row base. The alternate screen has no scrollback.
fn trim_scrollback<T>(term: &mut Term<T>, max: usize) -> usize {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return 0;
    }
    let grid = term.grid_mut();
    let excess = grid.history_size().saturating_sub(max);
    if excess > 0 {
        // Drops the oldest lines, then gives the headroom back.
        grid.update_history(max);
        grid.update_history(max + SCROLLBACK_HEADROOM);
    }
    excess
}

/// Impulse's answer to primary device attributes (CSI c): a VT220 with
/// ANSI color, as Ghostty answers. alacritty's own answer, a VT102
/// (`ESC [ ? 6 c`), leaves `kitten icat` waiting forever.
const DEVICE_ATTRIBUTES: &str = "\x1b[?62;22c";

/// Mode 2031 DSR report for the current color scheme: `2` = light, `1` = dark.
fn color_scheme_report(is_light: bool) -> &'static str {
    if is_light {
        "\x1b[?997;2n"
    } else {
        "\x1b[?997;1n"
    }
}

/// The image store, even if a thread panicked holding it.
fn lock_images(images: &Mutex<ImageStore>) -> std::sync::MutexGuard<'_, ImageStore> {
    images.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a graphics command lands: the cursor, its screen, and the anchor
/// row of the screen's first line (see `ImageStore`).
fn image_cursor<T>(term: &Term<T>, images: &ImageStore, cell: (u32, u32)) -> graphics::Cursor {
    let grid = term.grid();
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    graphics::Cursor {
        alt,
        top: if alt {
            0
        } else {
            images.row_base() + grid.history_size() as i64
        },
        line: grid.cursor.point.line.0.max(0) as usize,
        col: grid.cursor.point.column.0,
        columns: grid.columns(),
        lines: grid.screen_lines(),
        cell,
    }
}

/// A cell's size in pixels, packed as `cell_pixels` keeps it.
fn pack_cell(width: u16, height: u16) -> u32 {
    u32::from(width) << 16 | u32::from(height)
}

/// A handler that does nothing: an OSC handed to it is dropped.
struct IgnoreAll;

impl Handler for IgnoreAll {}

/// What the reader thread does to the grid, counted while it holds the
/// term's lock.
#[derive(Default)]
struct GridChanges {
    /// Output parsed, a synchronized update let go, a resize.
    version: AtomicU64,
    /// Output alone: parsed, or let go by a synchronized update.
    output: AtomicU64,
    /// Rows no longer where they were counted: a resize, the scrollback
    /// cleared, the other screen. Output scrolling them doesn't move them.
    epoch: AtomicU64,
}

impl GridChanges {
    fn touched(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    fn written(&self) {
        self.output.fetch_add(1, Ordering::Relaxed);
        self.touched();
    }

    fn moved(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Where `term`'s rows are (see `Rows`).
    fn rows<T>(&self, term: &Term<T>, blocks: &Mutex<CommandBlockTracker>) -> Rows {
        let top = blocks.lock().map_or(0, |blocks| blocks.row_base());
        Rows {
            top,
            screen: top + term.grid().history_size() as i64,
            epoch: self.epoch.load(Ordering::Relaxed),
            version: self.version.load(Ordering::Relaxed),
        }
    }
}

/// The terminal as a `SearchJob` sees it, locked a slice at a time.
struct SearchedTerm {
    term: Arc<FairMutex<Term<EventProxy>>>,
    blocks: Arc<Mutex<CommandBlockTracker>>,
    changes: Arc<GridChanges>,
}

impl Look for SearchedTerm {
    fn look(&self, with: &mut dyn FnMut(&mut dyn Scan, Rows)) {
        let term = self.term.lock();
        let rows = self.changes.rows(&term, &self.blocks);
        with(&mut &*term, rows);
    }
}

/// The reader thread's handling of PTY output: Impulse's own OSCs are
/// picked out, the rest goes to alacritty's parser, and command-block rows
/// are recorded against the grid as each mark arrives.
struct OutputPipeline {
    scanner: OscScanner,
    processor: Processor,
    /// The scrollback size asked for (alacritty's is larger by
    /// `SCROLLBACK_HEADROOM`).
    max_scrollback: usize,
    /// Newlines a synchronized update has held back from the parser.
    sync_newlines: usize,
    /// The images programs send (the kitty graphics protocol).
    images: Arc<Mutex<ImageStore>>,
    /// Programs may show images (`terminal_images`).
    images_enabled: Arc<AtomicBool>,
    /// A cell's size in device pixels (`pack_cell`).
    cell_pixels: Arc<AtomicU32>,
    /// Whether DEC private mode 2031 (color-scheme change reporting) is on.
    color_scheme_reporting: Arc<AtomicBool>,
    /// Current theme polarity (`true` = light, `false` = dark).
    is_light: Arc<AtomicBool>,
    replies: Replies,
    changes: Arc<GridChanges>,
    /// The alternate screen was showing after the last output.
    alt_screen: bool,
}

/// What `OutputPipeline::scan` found in one read.
struct Scanned {
    events: Vec<OscEventSpan>,
    skips: Vec<OscSkip>,
}

impl OutputPipeline {
    fn new(nonce: Option<String>, max_scrollback: usize, replies: Replies) -> Self {
        Self {
            replies,
            changes: Arc::default(),
            alt_screen: false,
            scanner: OscScanner::with_nonce(nonce),
            processor: Processor::new(),
            max_scrollback,
            sync_newlines: 0,
            images: Arc::new(Mutex::new(ImageStore::new(Arc::new(|| {})))),
            images_enabled: Arc::new(AtomicBool::new(true)),
            cell_pixels: Arc::new(AtomicU32::new(pack_cell(8, 16))),
            color_scheme_reporting: Arc::new(AtomicBool::new(false)),
            is_light: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Share the backend's Mode 2031 reporting state and theme polarity.
    fn with_color_scheme(mut self, reporting: Arc<AtomicBool>, is_light: Arc<AtomicBool>) -> Self {
        self.color_scheme_reporting = reporting;
        self.is_light = is_light;
        self
    }

    /// Share the backend's images, their setting and the cell size.
    fn with_images(
        mut self,
        images: Arc<Mutex<ImageStore>>,
        enabled: Arc<AtomicBool>,
        cell_pixels: Arc<AtomicU32>,
    ) -> Self {
        self.images = images;
        self.images_enabled = enabled;
        self.cell_pixels = cell_pixels;
        self
    }

    /// Count what changes where the backend looks.
    fn with_changes(mut self, changes: Arc<GridChanges>) -> Self {
        self.changes = changes;
        self
    }

    fn cell_size(&self) -> (u32, u32) {
        let packed = self.cell_pixels.load(Ordering::Relaxed);
        (packed >> 16, packed & 0xFFFF)
    }

    /// A graphics command, where the cursor is now.
    fn graphics<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        apc: &[u8],
        blocks: &Mutex<CommandBlockTracker>,
        event_tx: &EventSink,
    ) {
        let Some((cmd, payload)) = graphics::Command::parse(apc) else {
            return;
        };
        if !self.images_enabled.load(Ordering::Relaxed) {
            // A program asking finds out, and falls back to text.
            if cmd.action == b'q' {
                if let Some(reply) =
                    graphics::reply(&cmd, cmd.id, Err("EINVAL:images are turned off"))
                {
                    self.replies.send(reply);
                }
            }
            return;
        }
        // A synchronized update holds output back from the grid, so the
        // cursor wouldn't be where the image goes: let it through first.
        let places = matches!(cmd.action, b'T' | b'p') || cmd.continuation;
        if places && self.processor.sync_timeout().sync_timeout().is_some() {
            self.stop_sync(term, blocks);
        }
        let outcome = {
            let mut images = lock_images(&self.images);
            let at = image_cursor(term, &images, self.cell_size());
            images.handle(cmd, payload, &at)
        };
        if let Some(reply) = outcome.reply {
            self.replies.send(reply);
        }
        if let Some((down, col)) = outcome.cursor_move {
            let history_before = term.grid().history_size();
            for _ in 0..down {
                term.linefeed();
            }
            term.goto_col(col.min(term.columns().saturating_sub(1)));
            self.trim(term, blocks, history_before, down);
        }
        if outcome.changed {
            let _ = event_tx.send(TerminalEvent::ImagesChanged);
        }
    }

    /// Erase in display (`mode` 2, the screen; 3, the scrollback) is about
    /// to run: the images there go with it.
    fn erase_display<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        mode: u16,
        blocks: &Mutex<CommandBlockTracker>,
        event_tx: &EventSink,
    ) {
        let alt = term.mode().contains(TermMode::ALT_SCREEN);
        if !lock_images(&self.images).has_placements(alt) {
            return;
        }
        // Held back by a synchronized update, the erase would land after
        // the images had already gone (or moved).
        if self.processor.sync_timeout().sync_timeout().is_some() {
            self.stop_sync(term, blocks);
        }
        let mut images = lock_images(&self.images);
        let grid = term.grid();
        let top = if alt {
            0
        } else {
            images.row_base() + grid.history_size() as i64
        };
        let changed = match mode {
            2 => images.erase_screen(alt, top, grid.screen_lines()),
            3 if !alt => images.erase_scrollback(top, grid.history_size()),
            _ => false,
        };
        if changed {
            let _ = event_tx.send(TerminalEvent::ImagesChanged);
        }
    }

    /// Scan one read of PTY output for the sequences Impulse handles, for
    /// `apply`. Done before taking the term's lock: an OSC 7's folder is
    /// looked up here, which can take a while on a slow disk.
    fn scan(&mut self, bytes: &[u8]) -> Scanned {
        self.scanner.scan(bytes);
        Scanned {
            events: self.scanner.drain_event_spans(),
            skips: self.scanner.drain_skips(),
        }
    }

    /// `scan` and `apply` in one.
    #[cfg(test)]
    fn process<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        bytes: &[u8],
        blocks: &Mutex<CommandBlockTracker>,
        history: &Mutex<CommandHistoryStore>,
        history_context: &CommandHistoryContext,
        event_tx: &EventSink,
    ) {
        let scanned = self.scan(bytes);
        self.apply(
            term,
            bytes,
            scanned,
            blocks,
            history,
            history_context,
            event_tx,
        );
    }

    /// Hand one read of PTY output to the terminal, doing what was scanned
    /// in it where it stands: the sequences' offsets leave the shell's marks
    /// out of the command output captured.
    #[allow(clippy::too_many_arguments)]
    fn apply<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        bytes: &[u8],
        scanned: Scanned,
        blocks: &Mutex<CommandBlockTracker>,
        history: &Mutex<CommandHistoryStore>,
        history_context: &CommandHistoryContext,
        event_tx: &EventSink,
    ) {
        let Scanned {
            events: osc_events,
            skips,
        } = scanned;
        let n = bytes.len();
        let mut output_cursor = 0usize;
        let mut parsed = 0usize;

        for osc_event in osc_events {
            if let Some(start_offset) = osc_event.start_offset {
                let start_offset = start_offset.min(n);
                if start_offset > output_cursor {
                    if let Ok(mut blocks) = blocks.lock() {
                        blocks.observe_output(&bytes[output_cursor..start_offset]);
                    }
                }
                // Parse up to the mark so the cursor row reflects the bytes
                // preceding it.
                self.parse_until(term, bytes, &mut parsed, start_offset, &skips, blocks);
            }

            match osc_event.event {
                OscEvent::CwdChanged(path) => {
                    if let Ok(mut blocks) = blocks.lock() {
                        blocks.set_cwd(path.clone());
                    }
                    let _ = event_tx.send(TerminalEvent::CwdChanged(path));
                }
                OscEvent::CommandText(command) => {
                    if let Ok(mut blocks) = blocks.lock() {
                        blocks.set_pending_command(command);
                    }
                }
                OscEvent::PromptStart => {
                    if let Ok(mut blocks) = blocks.lock() {
                        let row = absolute_cursor_row(term, blocks.row_base());
                        blocks.prompt_marked(row);
                    }
                    let _ = event_tx.send(TerminalEvent::PromptStart);
                }
                OscEvent::CommandStart => {
                    if let Ok(mut blocks) = blocks.lock() {
                        let row = absolute_cursor_row(term, blocks.row_base());
                        let block = blocks.command_started(Some(row));
                        let _ = event_tx.send(TerminalEvent::CommandBlockStarted((&block).into()));
                    }
                    let _ = event_tx.send(TerminalEvent::CommandStart);
                }
                OscEvent::CommandEnd(code) => {
                    if let Ok(mut blocks) = blocks.lock() {
                        let row = absolute_cursor_row(term, blocks.row_base());
                        if let Some(block) = blocks.command_ended(code, Some(row)) {
                            if let Ok(mut history) = history.lock() {
                                history.record_completed_block(&block, history_context.clone());
                            }
                            let _ =
                                event_tx.send(TerminalEvent::CommandBlockEnded((&block).into()));
                        }
                    }
                    let _ = event_tx.send(TerminalEvent::CommandEnd(code));
                }
                OscEvent::AttentionRequest(value) => {
                    let _ = event_tx.send(TerminalEvent::AttentionRequest(value));
                }
                OscEvent::Notification { title, body } => {
                    let _ = event_tx.send(TerminalEvent::Notification { title, body });
                }
                OscEvent::Progress { state, percent } => {
                    let _ = event_tx.send(TerminalEvent::Progress { state, percent });
                }
                OscEvent::SessionStatus(fields) => {
                    let _ = event_tx.send(TerminalEvent::SessionStatus(fields));
                }
                OscEvent::ShellNames(names) => {
                    let _ = event_tx.send(TerminalEvent::ShellNames(names));
                }
                OscEvent::ShellPath(path) => {
                    let _ = event_tx.send(TerminalEvent::ShellPath(path));
                }
                OscEvent::Graphics(apc) => self.graphics(term, &apc, blocks, event_tx),
                OscEvent::EraseDisplay(mode) => self.erase_display(term, mode, blocks, event_tx),
                OscEvent::AltScreen(_) => {
                    if lock_images(&self.images).clear_alt() {
                        let _ = event_tx.send(TerminalEvent::ImagesChanged);
                    }
                }
                OscEvent::FullReset => {
                    self.color_scheme_reporting.store(false, Ordering::Release);
                    if lock_images(&self.images).reset() {
                        let _ = event_tx.send(TerminalEvent::ImagesChanged);
                    }
                }
                OscEvent::DeviceAttributes => {
                    self.replies.send(DEVICE_ATTRIBUTES.into());
                }
                OscEvent::CellSizeRequest => {
                    let (width, height) = self.cell_size();
                    self.replies.send(format!("\x1b[6;{height};{width}t"));
                }
                OscEvent::ColorSchemeReporting(enabled) => {
                    self.color_scheme_reporting
                        .store(enabled, Ordering::Release);
                }
                OscEvent::ColorSchemeQuery => {
                    let is_light = self.is_light.load(Ordering::Acquire);
                    self.replies.send(color_scheme_report(is_light).into());
                }
                OscEvent::DecrqmColorScheme => {
                    let reply = if self.color_scheme_reporting.load(Ordering::Acquire) {
                        "\x1b[?2031;1$y"
                    } else {
                        "\x1b[?2031;2$y"
                    };
                    self.replies.send(reply.into());
                }
            }

            output_cursor = output_cursor.max(osc_event.end_offset.min(n));
        }
        if output_cursor < n {
            if let Ok(mut blocks) = blocks.lock() {
                blocks.observe_output(&bytes[output_cursor..n]);
            }
        }
        self.parse_until(term, bytes, &mut parsed, n, &skips, blocks);
    }

    /// Parse `bytes[*parsed..until]`, leaving out the oversized OSCs in
    /// `skips` (which never straddle `until`: marks and the chunk's end
    /// fall outside them).
    fn parse_until<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        bytes: &[u8],
        parsed: &mut usize,
        until: usize,
        skips: &[OscSkip],
        blocks: &Mutex<CommandBlockTracker>,
    ) {
        for skip in skips {
            if skip.start < *parsed || skip.start >= until {
                continue;
            }
            self.parse(term, &bytes[*parsed..skip.start], blocks);
            if skip.abort {
                self.abandon_osc(term, blocks);
            }
            *parsed = skip.end;
        }
        if until > *parsed {
            self.parse(term, &bytes[*parsed..until], blocks);
            *parsed = until;
        }
    }

    /// Make the parser drop the OSC it's collecting, which went over its
    /// limit (vte would buffer it without bound): CAN ends it, and it goes
    /// to a handler that ignores it rather than to the terminal.
    fn abandon_osc<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        blocks: &Mutex<CommandBlockTracker>,
    ) {
        // A synchronized update would only buffer the CAN, and later hand
        // the OSC to the terminal after all.
        if self.processor.sync_timeout().sync_timeout().is_some() {
            self.stop_sync(term, blocks);
        }
        self.processor.advance(&mut IgnoreAll, b"\x18");
    }

    /// Feed output to the parser, a slice at a time so the scrollback can't
    /// outgrow its headroom before it's trimmed: a byte scrolls at most one
    /// line (bar a few escape sequences).
    fn parse<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        bytes: &[u8],
        blocks: &Mutex<CommandBlockTracker>,
    ) {
        for slice in bytes.chunks(SCROLLBACK_HEADROOM) {
            let history_before = term.grid().history_size();
            self.processor.advance(term, slice);
            let mut newlines = slice.iter().filter(|&&b| b == b'\n').count();
            if self.processor.sync_timeout().sync_timeout().is_some() {
                // Held back until the update ends.
                self.sync_newlines += newlines;
            } else {
                newlines += std::mem::take(&mut self.sync_newlines);
            }
            self.trim(term, blocks, history_before, newlines);
        }
    }

    /// End a synchronized update (one that ran past its deadline).
    fn stop_sync<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        blocks: &Mutex<CommandBlockTracker>,
    ) {
        let history_before = term.grid().history_size();
        self.processor.stop_sync(term);
        let newlines = std::mem::take(&mut self.sync_newlines);
        self.trim(term, blocks, history_before, newlines);
    }

    /// Trim the scrollback and move the block rows' base past what left it.
    fn trim<T>(
        &mut self,
        term: &mut Term<T>,
        blocks: &Mutex<CommandBlockTracker>,
        history_before: usize,
        newlines: usize,
    ) {
        let history = term.grid().history_size();
        let alt_screen = term.mode().contains(TermMode::ALT_SCREEN);
        if history < history_before || alt_screen != self.alt_screen {
            self.alt_screen = alt_screen;
            self.changes.moved();
        }
        let mut evicted = trim_scrollback(term, self.max_scrollback);
        if evicted > 0 && history >= self.max_scrollback + SCROLLBACK_HEADROOM {
            // The headroom filled up (escape sequences that scroll a screen
            // at a time, or a long synchronized update), so alacritty may
            // have dropped lines itself: estimate those from the newlines.
            evicted += newlines.saturating_sub(history.saturating_sub(history_before));
        }
        if evicted > 0 {
            if let Ok(mut blocks) = blocks.lock() {
                blocks.bump_row_base(evicted as u64);
            }
            lock_images(&self.images).trim(evicted as u64);
        }
    }
}

/// Resize the term, keeping recorded block rows on the text they marked.
///
/// Resizing reflows soft-wrapped lines into more or fewer rows, which moves
/// everything below them; the logical lines themselves (and their distance
/// from the cursor) survive, so rows are mapped through those. The alternate
/// screen hides the primary grid, so rows stay put while it is active.
/// Lines pushed out of the scrollback (`max_scrollback`) are counted in the
/// rows' base.
fn resize_term<T: EventListener>(
    term: &mut Term<T>,
    blocks: &Mutex<CommandBlockTracker>,
    images: &Mutex<ImageStore>,
    size: TermSize,
    max_scrollback: usize,
) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        term.resize(size);
        return;
    }
    let before = row_positions(term);
    term.resize(size);
    let after = row_positions(term);
    let evicted = trim_scrollback(term, max_scrollback);
    if before == after && evicted == 0 {
        return;
    }
    if let Ok(mut blocks) = blocks.lock() {
        if before != after {
            let base = blocks.row_base();
            blocks.remap_rows(|abs| base + reflowed_row(abs - base, &before, &after));
        }
        if evicted > 0 {
            blocks.bump_row_base(evicted as u64);
        }
    }
    let mut images = lock_images(images);
    if before != after {
        images.remap_rows(|row| reflowed_row(row, &before, &after));
    }
    if evicted > 0 {
        images.trim(evicted as u64);
    }
}

/// Grid rows (topmost history row first) as positions in the text.
#[derive(PartialEq)]
struct RowPositions {
    /// For each row: (logical line, row within that line).
    rows: Vec<(i64, i64)>,
    cursor: usize,
}

fn row_positions<T: EventListener>(term: &Term<T>) -> RowPositions {
    let grid = term.grid();
    let last_column = alacritty_terminal::index::Column(grid.columns().saturating_sub(1));
    let mut rows = Vec::with_capacity(grid.total_lines());
    let (mut line, mut within) = (0i64, 0i64);
    for row in grid.topmost_line().0..=grid.bottommost_line().0 {
        rows.push((line, within));
        if grid[alacritty_terminal::index::Line(row)][last_column]
            .flags
            .contains(AlacFlags::WRAPLINE)
        {
            within += 1;
        } else {
            line += 1;
            within = 0;
        }
    }
    let cursor = (grid.history_size() as i64 + i64::from(grid.cursor.point.line.0)).max(0) as usize;
    let cursor = cursor.min(rows.len().saturating_sub(1));
    RowPositions { rows, cursor }
}

/// Where a row (counted from the top of the grid) lands after a reflow:
/// the same row of the logical line that is as many lines above the cursor
/// as before. Lines pushed out of the scrollback land above the top.
fn reflowed_row(row: i64, before: &RowPositions, after: &RowPositions) -> i64 {
    let (Some(&(cursor_line, _)), Some(&(new_cursor_line, _))) =
        (before.rows.get(before.cursor), after.rows.get(after.cursor))
    else {
        return row;
    };
    let Some(&(line, within)) = usize::try_from(row).ok().and_then(|i| before.rows.get(i)) else {
        // Already above the top (or past the bottom): shift with the cursor.
        return row - before.cursor as i64 + after.cursor as i64;
    };
    let target = new_cursor_line - (cursor_line - line);
    let first_line = after.rows.first().map_or(0, |&(line, _)| line);
    if target < first_line {
        return target - first_line;
    }
    let start = after.rows.partition_point(|&(line, _)| line < target);
    let rows_in_line = after.rows[start..]
        .iter()
        .take_while(|&&(line, _)| line == target)
        .count() as i64;
    start as i64 + within.min((rows_in_line - 1).max(0))
}

/// Read and reset the term's accumulated damage.
///
/// Returns `None` for full damage, or `Some(rows)` with the damaged viewport
/// row indices (top = 0).
fn collect_term_damage<T: EventListener>(term: &mut Term<T>) -> Option<Vec<u16>> {
    let result = match term.damage() {
        TermDamage::Full => None,
        TermDamage::Partial(iter) => Some(
            iter.map(|bounds| bounds.line.min(u16::MAX as usize) as u16)
                .collect::<Vec<u16>>(),
        ),
    };
    term.reset_damage();
    result
}

// ---------------------------------------------------------------------------
// Terminal size helper
// ---------------------------------------------------------------------------

struct TermSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }
    fn screen_lines(&self) -> usize {
        self.screen_lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

// ---------------------------------------------------------------------------
// Color resolution
// ---------------------------------------------------------------------------

struct ConfiguredColors {
    foreground: RgbColor,
    background: RgbColor,
    palette: [RgbColor; 269],
    /// Minimum WCAG contrast ratio enforced between cell fg and bg.
    minimum_contrast: f32,
}

impl ConfiguredColors {
    fn from_config(config: &TerminalConfig) -> Self {
        let mut palette = [RgbColor::new(0, 0, 0); 269];

        // 16 ANSI colors from config.
        for (i, c) in config.colors.palette.iter().enumerate() {
            palette[i] = *c;
        }

        // 6x6x6 color cube (indices 16-231).
        for i in 16u16..232 {
            let idx = i - 16;
            let r = (idx / 36) as u8;
            let g = ((idx % 36) / 6) as u8;
            let b = (idx % 6) as u8;
            let to_val = |v: u8| if v == 0 { 0u8 } else { 55 + 40 * v };
            palette[i as usize] = RgbColor::new(to_val(r), to_val(g), to_val(b));
        }

        // Grayscale ramp (indices 232-255).
        for i in 232u16..256 {
            let val = (8 + 10 * (i - 232)) as u8;
            palette[i as usize] = RgbColor::new(val, val, val);
        }

        // Named colors.
        palette[NamedColor::Foreground as usize] = config.colors.foreground;
        palette[NamedColor::Background as usize] = config.colors.background;
        palette[NamedColor::Cursor as usize] = config.colors.cursor;
        palette[NamedColor::BrightForeground as usize] = config.colors.foreground;
        palette[NamedColor::DimForeground as usize] = config.colors.foreground;

        // Dim colors.
        palette[NamedColor::DimBlack as usize] = RgbColor::new(0, 0, 0);
        for i in 1..8usize {
            let base = config.colors.palette[i];
            palette[NamedColor::DimBlack as usize + i] = RgbColor::new(
                ((base.r as u16) * 3 / 4) as u8,
                ((base.g as u16) * 3 / 4) as u8,
                ((base.b as u16) * 3 / 4) as u8,
            );
        }

        Self {
            foreground: config.colors.foreground,
            background: config.colors.background,
            palette,
            minimum_contrast: config.minimum_contrast.clamp(1.0, 21.0),
        }
    }

    fn resolve(
        &self,
        color: AlacColor,
        term_colors: &alacritty_terminal::term::color::Colors,
    ) -> RgbColor {
        match color {
            AlacColor::Spec(rgb) => RgbColor::new(rgb.r, rgb.g, rgb.b),
            AlacColor::Named(named) => {
                if let Some(rgb) = term_colors[named] {
                    RgbColor::new(rgb.r, rgb.g, rgb.b)
                } else {
                    self.palette[named as usize]
                }
            }
            AlacColor::Indexed(idx) => {
                if let Some(rgb) = term_colors[idx as usize] {
                    RgbColor::new(rgb.r, rgb.g, rgb.b)
                } else {
                    self.palette[idx as usize]
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Minimum contrast (accessibility)
// ---------------------------------------------------------------------------

/// An sRGB channel in linear light.
fn srgb_to_linear(v: u8) -> f32 {
    let v = v as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.1 relative luminance of an sRGB color.
fn relative_luminance(c: RgbColor) -> f32 {
    // Looked up: it runs for every cell of every frame with minimum contrast on.
    static LINEAR: OnceLock<[f32; 256]> = OnceLock::new();
    let linear = LINEAR.get_or_init(|| std::array::from_fn(|v| srgb_to_linear(v as u8)));
    0.2126 * linear[c.r as usize] + 0.7152 * linear[c.g as usize] + 0.0722 * linear[c.b as usize]
}

/// WCAG 2.1 contrast ratio between two colors (1.0–21.0).
fn contrast_ratio(a: RgbColor, b: RgbColor) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn linear_to_srgb(v: f64) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let srgb = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Perceptual OKLCH color (Björn Ottosson's OKLab in polar form), used to
/// adjust lightness for minimum contrast without shifting hue into muddy
/// sRGB blends.
#[derive(Clone, Copy, Debug)]
struct Oklch {
    l: f64,
    c: f64,
    h: f64,
}

impl Oklch {
    fn from_rgb(color: RgbColor) -> Self {
        let r = f64::from(srgb_to_linear(color.r));
        let g = f64::from(srgb_to_linear(color.g));
        let b = f64::from(srgb_to_linear(color.b));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
        let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
        let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        Self {
            l: ok_l.clamp(0.0, 1.0),
            c: (ok_a * ok_a + ok_b * ok_b).sqrt(),
            h: ok_b.atan2(ok_a),
        }
    }

    fn to_linear_rgb(self) -> (f64, f64, f64) {
        let ok_a = self.c * self.h.cos();
        let ok_b = self.c * self.h.sin();
        let l_ = self.l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
        let m_ = self.l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
        let s_ = self.l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
        (r, g, b)
    }

    /// Gamut-safe conversion to sRGB, reducing chroma if needed while keeping
    /// perceptual lightness and hue intact.
    fn to_rgb(self) -> RgbColor {
        let l = self.l.clamp(0.0, 1.0);
        let in_gamut = |c: f64| {
            let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
            (-1e-6..=1.000001).contains(&r)
                && (-1e-6..=1.000001).contains(&g)
                && (-1e-6..=1.000001).contains(&b)
        };
        let c = if in_gamut(self.c) {
            self.c
        } else {
            let (mut lo, mut hi) = (0.0f64, self.c);
            for _ in 0..16 {
                let mid = 0.5 * (lo + hi);
                if in_gamut(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
        RgbColor::new(linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
    }

    fn with_lightness(self, l: f64) -> Self {
        Self {
            l: l.clamp(0.0, 1.0),
            ..self
        }
    }
}

/// Step `fg`'s perceptual OKLCH lightness away from `bg` (darker on light
/// backgrounds, lighter on dark backgrounds) until it reaches `min_ratio`
/// contrast against `bg`, preserving hue. Cells where `fg == bg` are left
/// untouched: apps use identical colors to intentionally hide text.
fn apply_minimum_contrast(fg: RgbColor, bg: RgbColor, min_ratio: f32) -> RgbColor {
    if min_ratio <= 1.0 || fg == bg || contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let darker = relative_luminance(bg) > 0.179;
    let target_l = if darker { 0.0 } else { 1.0 };
    let fallback = if darker {
        RgbColor::new(0, 0, 0)
    } else {
        RgbColor::new(255, 255, 255)
    };
    let seed = Oklch::from_rgb(fg);
    // Binary search the smallest OKLCH lightness step that satisfies the ratio
    // while keeping the original hue intact.
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        let l = seed.l + (target_l - seed.l) * mid;
        if contrast_ratio(seed.with_lightness(l).to_rgb(), bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let adjusted = seed
        .with_lightness(seed.l + (target_l - seed.l) * hi)
        .to_rgb();
    if contrast_ratio(adjusted, bg) >= min_ratio {
        adjusted
    } else {
        // Even a full step can fall short (e.g. mid-gray backgrounds);
        // return the extreme as the best achievable.
        fallback
    }
}

// ---------------------------------------------------------------------------
// Selection kind
// ---------------------------------------------------------------------------

/// Selection kind for `start_selection()`.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum SelectionKind {
    Simple = 0,
    Block = 1,
    Semantic = 2,
    Lines = 3,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CommandBlockFlags {
    pub has_command: bool,
    pub has_output: bool,
    pub has_failed: bool,
}

/// Exit codes that don't count as failures for block decoration:
/// 130 (SIGINT, user pressed Ctrl+C) and 141 (SIGPIPE, e.g. `cmd | head`).
const NON_FAILURE_EXIT_CODES: [i32; 2] = [130, 141];

/// One command block mapped into current viewport row coordinates.
#[derive(Clone, Debug, serde::Serialize)]
pub struct BlockOverlayRegion {
    pub id: u64,
    /// Viewport row of the block's first line (its prompt). May be negative
    /// when the block starts above the visible area.
    pub start_row: i32,
    /// Viewport row of the block's last line, inclusive. May extend past the
    /// bottom of the visible area.
    pub end_row: i32,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub is_running: bool,
    /// Failed by Warp's rule: non-zero exit excluding SIGINT/SIGPIPE.
    pub failed: bool,
    pub duration_ms: Option<u64>,
}

/// Viewport-mapped snapshot of command blocks plus the live prompt region,
/// for Warp-style block decorations. Frontends fetch this per frame and only
/// receive blocks intersecting the viewport.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct BlockOverlay {
    pub blocks: Vec<BlockOverlayRegion>,
    /// Viewport row where the live input prompt begins (shell idle at a
    /// prompt). `None` while a command is running or when unknown.
    pub prompt_row: Option<i32>,
    /// Viewport row of the cursor, `None` when scrolled out of view.
    pub cursor_row: Option<i32>,
    pub rows: u16,
    /// True while the alternate screen (vim, htop, ...) is active; block
    /// decorations should not be drawn.
    pub alt_screen: bool,
    /// Whether any command block has been tracked at all this session. Lets
    /// the frontend tell a genuinely fresh shell (safe to blank the redundant
    /// prompt) from one where blocks merely scrolled out of view.
    pub has_blocks: bool,
    /// Current scrollback display offset (0 = pinned to the live bottom, larger
    /// = further into history). Lets the frontend clamp scroll-down so the
    /// tucked-away prompt can't be revealed past the last command output.
    pub display_offset: i32,
    /// Rows of scrollback above the viewport's top: how much further it can
    /// scroll up.
    pub rows_above: i32,
}

/// Longest command text included in overlay regions; headers only need a
/// summary line, not multi-kilobyte scripts.
const OVERLAY_COMMAND_MAX_LEN: usize = 200;

impl SelectionKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Block,
            2 => Self::Semantic,
            3 => Self::Lines,
            _ => Self::Simple,
        }
    }
}

/// How the program on the PTY reads its input, by its termios.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputMode {
    /// A line at a time, echoed.
    Line,
    /// A line at a time with ECHO off: the shape used by sudo, ssh, and
    /// `read -s`.
    Password,
    /// Key by key (shell line editors, full-screen programs), or unknown.
    Raw,
}

fn pty_input_mode(fd: std::os::unix::io::RawFd) -> InputMode {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    if unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) } != 0 {
        return InputMode::Raw;
    }
    let lflag = unsafe { termios.assume_init() }.c_lflag;
    if lflag & libc::ICANON == 0 {
        InputMode::Raw
    } else if lflag & libc::ECHO == 0 {
        InputMode::Password
    } else {
        InputMode::Line
    }
}

/// When to look at the input mode again after output or input. Nothing
/// tells the reader that echo went off: a program that does it a moment
/// after its prompt's text (`printf 'Password: '; read -s pw`) and then
/// waits leaves nothing to read. A few looks, further and further apart,
/// then none until the PTY is heard from again.
const INPUT_MODE_LOOKS: [Duration; 5] = [
    Duration::from_millis(10),
    Duration::from_millis(50),
    Duration::from_millis(200),
    Duration::from_millis(700),
    Duration::from_millis(2000),
];

/// The PTY's input mode, as the reader thread last saw it.
struct InputModeWatch {
    mode: InputMode,
    /// When the PTY was last heard from.
    heard: Instant,
    /// How many of `INPUT_MODE_LOOKS` have been taken since.
    looks: usize,
}

impl InputModeWatch {
    fn new() -> Self {
        Self {
            mode: InputMode::Raw,
            heard: Instant::now(),
            looks: INPUT_MODE_LOOKS.len(),
        }
    }

    /// Output was read or input written: the mode may change just after.
    fn heard(&mut self) {
        self.heard = Instant::now();
        self.looks = 0;
    }

    /// When to look again with nothing heard. Never while a program reads
    /// by key: it draws what it does next.
    fn next_look(&self) -> Option<Instant> {
        let after = INPUT_MODE_LOOKS.get(self.looks)?;
        (self.mode != InputMode::Raw).then(|| self.heard + *after)
    }

    /// Look now. Whether a password is being read, if that changed.
    fn look(&mut self, fd: std::os::unix::io::RawFd) -> Option<bool> {
        while (self.next_look()).is_some_and(|due| Instant::now() >= due) {
            self.looks += 1;
        }
        let was = std::mem::replace(&mut self.mode, pty_input_mode(fd));
        let active = self.mode == InputMode::Password;
        (active != (was == InputMode::Password)).then_some(active)
    }
}

/// Held while a shell is started, by each terminal's reader thread in turn.
/// macOS can't open a PTY that's already closed on exec, so a shell started
/// beside another could keep the other's PTY open past its end.
static SPAWNING: Mutex<()> = Mutex::new(());

/// The shell's process and its PTY, as the reader thread has them.
struct ShellProcess {
    /// 0 without one.
    pid: AtomicU32,
    /// The PTY master, -1 without one.
    master_fd: AtomicI32,
}

impl ShellProcess {
    fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            master_fd: AtomicI32::new(-1),
        }
    }

    fn started(&self, pid: u32, master_fd: i32) {
        self.pid.store(pid, Ordering::Release);
        self.master_fd.store(master_fd, Ordering::Release);
    }

    fn gone(&self) {
        self.master_fd.store(-1, Ordering::Release);
        self.pid.store(0, Ordering::Release);
    }

    fn pid(&self) -> Option<u32> {
        Some(self.pid.load(Ordering::Acquire)).filter(|pid| *pid != 0)
    }

    fn master_fd(&self) -> Option<i32> {
        Some(self.master_fd.load(Ordering::Acquire)).filter(|fd| *fd >= 0)
    }
}

/// Say in the grid why there's no shell, and that there won't be one.
fn start_failed(
    term: &FairMutex<Term<EventProxy>>,
    changes: &GridChanges,
    event_tx: &EventSink,
    error: &str,
) {
    log::error!("the shell couldn't be started: {error}");
    let text: String = error.chars().filter(|c| !c.is_control()).collect();
    {
        let mut term = term.lock();
        let mut processor: Processor = Processor::new();
        processor.advance(
            &mut *term,
            format!("The shell couldn't be started: {text}\r\n").as_bytes(),
        );
        changes.written();
    }
    let _ = event_tx.send(TerminalEvent::StartFailed);
}

fn spawn_pty(pty_options: &PtyOptions, window_size: WindowSize) -> io::Result<tty::Pty> {
    // The shell's environment is trimmed by `env -u` (see to_pty_options),
    // not by changing this process's environment.
    tty::new(pty_options, window_size, 0)
}

/// How a child stands (`child_state`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
enum ChildState {
    Running,
    /// With its exit code, None when a signal ended it.
    Exited(Option<i32>),
    /// Waited for already, or no child of ours.
    Reaped,
}

/// Look at a child without reaping it (WNOWAIT), so its pid isn't freed, and
/// perhaps reused, before alacritty signals and waits on it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn child_state(pid: libc::pid_t) -> ChildState {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result != 0 {
        return ChildState::Reaped;
    }
    #[cfg(target_os = "macos")]
    let (exited_pid, status) = (info.si_pid, info.si_status);
    #[cfg(target_os = "linux")]
    let (exited_pid, status) = unsafe { (info.si_pid(), info.si_status()) };
    if exited_pid != pid {
        return ChildState::Running;
    }
    ChildState::Exited((info.si_code == libc::CLD_EXITED).then_some(status))
}

/// How long a shell whose PTY has ended gets to finish exiting before it's
/// hung up. The PTY's end is usually read first, the exit a moment later.
const EXIT_AFTER_PTY_END: Duration = Duration::from_secs(1);

/// The exit code of a shell whose PTY has ended, -1 for one that a signal
/// ended. One that lives on without its terminal is hung up, as nothing can
/// reach it any more. None when `closing` says the terminal was closed
/// meanwhile, which hangs it up too.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exit_code_after_end(pid: u32, master_fd: i32, mut closing: impl FnMut() -> bool) -> Option<i32> {
    let child = libc::pid_t::try_from(pid).ok()?;
    let deadline = Instant::now() + EXIT_AFTER_PTY_END;
    let mut pause = Duration::from_millis(1);
    while matches!(child_state(child), ChildState::Running) {
        if closing() {
            return None;
        }
        if Instant::now() >= deadline {
            stop_child(pid, master_fd);
            break;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    }
    match child_state(child) {
        ChildState::Exited(code) => Some(code.unwrap_or(-1)),
        ChildState::Running | ChildState::Reaped => Some(-1),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exit_code_after_end(_: u32, _: i32, _: impl FnMut() -> bool) -> Option<i32> {
    Some(-1)
}

/// How long a closing terminal's shell gets to exit after SIGHUP before it
/// is killed.
const CHILD_EXIT_GRACE: Duration = Duration::from_secs(1);

/// Hang up the shell and wait up to `CHILD_EXIT_GRACE` for it to exit, then
/// kill it. alacritty's `Pty` waits for the child when dropped, so a shell
/// ignoring SIGHUP would otherwise hold the reader thread forever. The child
/// is left for that wait to reap.
///
/// The PTY's output is read and thrown away meanwhile: on macOS the last
/// close of a terminal waits for its output to drain, so a shell that writes
/// as it exits (fish does) can't finish exiting, even killed, while nobody
/// reads `master_fd`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn stop_child(pid: u32, master_fd: i32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    let exited = || !matches!(child_state(pid), ChildState::Running);
    // Waits up to `grace` for the child to exit, draining its output.
    let wait = |grace: Duration| {
        let mut buf = [0u8; 0x4000];
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            // Non-blocking (alacritty's master is), so this ends at empty.
            while unsafe { libc::read(master_fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
            if exited() {
                return true;
            }
            // Until there's more to read, or 10 ms to look again.
            let mut ready = libc::pollfd {
                fd: master_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut ready, 1, 10) } != 0 {
                // Output, or the PTY hung up for good (POLLHUP doesn't
                // wait): a pause so that doesn't spin.
                if ready.revents & libc::POLLIN == 0 {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        exited()
    };
    if exited() {
        return;
    }
    unsafe { libc::kill(pid, libc::SIGHUP) };
    if wait(CHILD_EXIT_GRACE) {
        return;
    }
    log::warn!("shell {pid} ignored SIGHUP; killing it");
    unsafe { libc::kill(pid, libc::SIGKILL) };
    wait(CHILD_EXIT_GRACE);
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn stop_child(pid: u32, _master_fd: i32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        unsafe { libc::kill(pid, libc::SIGHUP) };
    }
}

// ---------------------------------------------------------------------------
// BackendMsg — commands sent to the PTY read thread
// ---------------------------------------------------------------------------

/// Messages sent from the main thread to the PTY read thread.
enum BackendMsg {
    Input(Vec<u8>),
    /// The terminal's answer to a program's query (device attributes,
    /// colors, sizes): dropped once [`MAX_PENDING_REPLIES`] of input waits.
    Reply(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
    Shutdown,
}

/// Where a resize goes: the shell's PTY, or the size to open it with.
enum PtyWindow<'a> {
    Open(&'a mut tty::Pty),
    ToOpen(&'a mut WindowSize),
}

/// The next queued command. Of resizes one after another only the last
/// counts: each reflows the whole scrollback, so a window's edge dragged
/// faster than that would otherwise leave the terminal resizing long after.
/// The command found behind them waits in `held`.
fn next_command(queue: &Receiver<BackendMsg>, held: &mut Option<BackendMsg>) -> Option<BackendMsg> {
    let mut msg = held.take().or_else(|| queue.try_recv().ok())?;
    while matches!(msg, BackendMsg::Resize { .. }) {
        match queue.try_recv() {
            Ok(next @ BackendMsg::Resize { .. }) => msg = next,
            Ok(other) => {
                *held = Some(other);
                break;
            }
            Err(_) => break,
        }
    }
    Some(msg)
}

/// Input waiting for the program past which the terminal's own answers to
/// its queries are dropped: a program that floods queries without reading
/// its input would otherwise grow the queue without end.
const MAX_PENDING_REPLIES: usize = 64 * 1024;

/// Queue `data` for the program: what the user typed always, an answer
/// to a query only while little waits (or nothing does: one answer longer
/// than the limit, such as the clipboard's text, still goes to a program
/// that reads).
fn queue_input(pending: &mut VecDeque<u8>, data: Vec<u8>, reply: bool) {
    if reply && !pending.is_empty() && pending.len() + data.len() > MAX_PENDING_REPLIES {
        return;
    }
    pending.extend(data);
}

fn flush_pending_input<W: Write>(writer: &mut W, pending: &mut VecDeque<u8>) -> io::Result<()> {
    while !pending.is_empty() {
        let (front, _) = pending.as_slices();
        if front.is_empty() {
            break;
        }

        match writer.write(front) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write PTY input",
                ));
            }
            Ok(written) => {
                pending.drain(..written);
            }
            Err(ref err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) => return Err(err),
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// TerminalBackend
// ---------------------------------------------------------------------------

const READ_THREAD_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

/// How many closed terminals' reader threads are still running, for
/// `wait_for_closed_terminals`.
static CLOSING: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

/// A reader thread's (closing, done), shared by the backend and the thread.
/// Each side locks it before `CLOSING`, so a terminal is counted there once
/// and only from `close` until its thread ends.
#[derive(Clone, Default)]
struct ReaderState(Arc<Mutex<(bool, bool)>>);

impl ReaderState {
    fn lock(&self) -> std::sync::MutexGuard<'_, (bool, bool)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From `close`: counted in `CLOSING` until the thread ends.
    fn closing(&self) {
        let mut state = self.lock();
        if !state.0 && !state.1 {
            state.0 = true;
            *CLOSING.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        }
    }
}

/// Marks its reader thread done when the thread ends (its shell gone and
/// reaped).
struct ReaderDone(ReaderState);

impl Drop for ReaderDone {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.1 = true;
        if state.0 {
            let mut count = CLOSING.0.lock().unwrap_or_else(|e| e.into_inner());
            *count = count.saturating_sub(1);
            CLOSING.1.notify_all();
        }
    }
}

/// Wait, at most `READ_THREAD_JOIN_TIMEOUT`, for every terminal closed with
/// `TerminalBackend::close` to finish: at quit, so their shells all hang up
/// together and are gone before the app is.
pub fn wait_for_closed_terminals() {
    let deadline = Instant::now() + READ_THREAD_JOIN_TIMEOUT;
    let mut count = CLOSING.0.lock().unwrap_or_else(|e| e.into_inner());
    while *count > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            log::warn!("{} terminals still closing at quit", *count);
            return;
        }
        count = CLOSING
            .1
            .wait_timeout(count, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// The main terminal backend. One instance per terminal tab/split.
pub struct TerminalBackend {
    term: Arc<FairMutex<Term<EventProxy>>>,
    cmd_tx: Sender<BackendMsg>,
    /// None when the system had none to give, so there's no shell either.
    poller: Option<Arc<Poller>>,
    event_rx: Receiver<TerminalEvent>,
    read_thread: Mutex<Option<JoinHandle<()>>>,
    reader_state: ReaderState,
    cols: u16,
    rows: u16,
    cell_width: u16,
    cell_height: u16,
    colors: ConfiguredColors,
    /// Palette snapshot shared with the `EventProxy` for OSC color queries.
    query_colors: Arc<RwLock<[RgbColor; 269]>>,
    shell: Arc<ShellProcess>,
    search: Mutex<TerminalSearch>,
    blocks: Arc<Mutex<CommandBlockTracker>>,
    history: Arc<Mutex<CommandHistoryStore>>,
    wakeup_pending: Arc<AtomicBool>,
    /// Whether the foreground program is reading password-style input
    /// (termios ECHO off with ICANON on). Updated by the read thread.
    password_input: Arc<AtomicBool>,
    /// Forces the next `take_damage()` to report full damage. Set by state
    /// changes alacritty's damage tracker does not cover (selection, search
    /// highlights, colors, focus). Starts true so the first frame paints fully.
    force_full_damage: AtomicBool,
    /// The viewport has a row more than the screen (`set_extra_row`).
    extra_row: AtomicBool,
    /// What the reader thread has done to the grid.
    changes: Arc<GridChanges>,
    /// `changes.version` at the last `take_damage()`.
    damage_version: AtomicU64,
    /// Wakes the frontend when events arrive (see `set_wakeup_callback`).
    notifier: Arc<WakeNotifier>,
    /// Images programs sent, shared with the reader thread.
    images: Arc<Mutex<ImageStore>>,
    images_enabled: Arc<AtomicBool>,
    /// A cell's size in device pixels (`pack_cell`), for the reader thread.
    cell_pixels: Arc<AtomicU32>,
    /// Whether DEC private mode 2031 (color-scheme change reporting) is on.
    color_scheme_reporting: Arc<AtomicBool>,
    /// Current theme polarity (`true` = light, `false` = dark).
    is_light: Arc<AtomicBool>,
}

/// Most command blocks without command text one poll passes on (the
/// newest). Output that prints marks makes these by the thousand; blocks
/// from the shell integration carry their command and all get through.
const MAX_ANONYMOUS_BLOCKS_PER_POLL: usize = 32;

/// Most notifications, and most attention requests, one poll passes on
/// (the newest).
const MAX_ALERTS_PER_POLL: usize = 8;

/// Thin out one poll's events, so a flood of output can't fan out into
/// thousands of UI updates: one bell; only the last title, cwd, names, PATH,
/// progress, clipboard write and clipboard read; session status merged between block
/// events; the newest few alerts; and the newest few blocks without command
/// text.
fn coalesce_events(events: Vec<TerminalEvent>) -> Vec<TerminalEvent> {
    use TerminalEvent as E;
    let last = |kind: fn(&TerminalEvent) -> bool| events.iter().rposition(kind);
    let last_title = last(|e| matches!(e, E::TitleChanged(_) | E::ResetTitle));
    let last_cwd = last(|e| matches!(e, E::CwdChanged(_)));
    let last_names = last(|e| matches!(e, E::ShellNames(_)));
    let last_path = last(|e| matches!(e, E::ShellPath(_)));
    let last_progress = last(|e| matches!(e, E::Progress { .. }));
    let last_clipboard = last(|e| matches!(e, E::ClipboardStore(_)));
    let last_clipboard_read = last(|e| matches!(e, E::ClipboardLoad));
    let last_images = last(|e| matches!(e, E::ImagesChanged));
    let count = |kind: fn(&TerminalEvent) -> bool| events.iter().filter(|e| kind(e)).count();
    let mut skip_notifications =
        count(|e| matches!(e, E::Notification { .. })).saturating_sub(MAX_ALERTS_PER_POLL);
    let mut skip_attention =
        count(|e| matches!(e, E::AttentionRequest(_))).saturating_sub(MAX_ALERTS_PER_POLL);

    // Older blocks without command text go whole, start and end together:
    // an end without its start would be taken for the previous command's.
    let mut newest = std::collections::HashSet::new();
    let mut dropped = std::collections::HashSet::new();
    for event in events.iter().rev() {
        let (E::CommandBlockStarted(block) | E::CommandBlockEnded(block)) = event else {
            continue;
        };
        if block.command.is_some() || newest.contains(&block.id) {
            continue;
        }
        if newest.len() < MAX_ANONYMOUS_BLOCKS_PER_POLL {
            newest.insert(block.id);
        } else {
            dropped.insert(block.id);
        }
    }

    let skip = |remaining: &mut usize| {
        let skipped = *remaining > 0;
        *remaining = remaining.saturating_sub(1);
        skipped
    };
    let mut rang = false;
    // The mark sent right after a dropped block's start or end.
    let mut drop_mark = false;
    // Each status sets some keys: merged, later values win, but never across
    // a block event (a command ending clears the status).
    let mut status = std::collections::BTreeMap::new();
    let mut kept = Vec::with_capacity(events.len().min(256));
    for (index, event) in events.into_iter().enumerate() {
        let after_dropped = std::mem::take(&mut drop_mark);
        let keep = match &event {
            E::Bell => !std::mem::replace(&mut rang, true),
            E::TitleChanged(_) | E::ResetTitle => Some(index) == last_title,
            E::CwdChanged(_) => Some(index) == last_cwd,
            E::ShellNames(_) => Some(index) == last_names,
            E::ShellPath(_) => Some(index) == last_path,
            E::Progress { .. } => Some(index) == last_progress,
            E::ClipboardStore(_) => Some(index) == last_clipboard,
            E::ClipboardLoad => Some(index) == last_clipboard_read,
            E::ImagesChanged => Some(index) == last_images,
            E::SessionStatus(fields) => {
                status.extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
                false
            }
            E::CommandBlockStarted(block) | E::CommandBlockEnded(block) => {
                if !status.is_empty() {
                    kept.push(E::SessionStatus(std::mem::take(&mut status)));
                }
                drop_mark = dropped.contains(&block.id);
                !drop_mark
            }
            E::CommandStart | E::CommandEnd(_) => !after_dropped,
            E::PromptStart => !matches!(kept.last(), Some(E::PromptStart)),
            E::Notification { .. } => !skip(&mut skip_notifications),
            E::AttentionRequest(_) => !skip(&mut skip_attention),
            _ => true,
        };
        if keep {
            kept.push(event);
        }
    }
    if !status.is_empty() {
        kept.push(E::SessionStatus(status));
    }
    kept
}

impl TerminalBackend {
    /// Create a new terminal backend. Its reader thread starts the shell,
    /// so the caller doesn't wait for that; input, resizes and `close` work
    /// meanwhile. If it can't be started, the grid says so
    /// (`TerminalEvent::StartFailed`).
    pub fn new(
        config: TerminalConfig,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Self {
        let (raw_event_tx, event_rx) = crossbeam_channel::unbounded();
        let notifier = Arc::new(WakeNotifier::new());
        let event_tx = EventSink {
            tx: raw_event_tx,
            notifier: Arc::clone(&notifier),
        };
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<BackendMsg>();
        let wakeup_pending = Arc::new(AtomicBool::new(false));
        let password_input = Arc::new(AtomicBool::new(false));

        let colors = ConfiguredColors::from_config(&config);
        let query_colors = Arc::new(RwLock::new(colors.palette));
        let replies = Replies(cmd_tx.clone());
        let proxy = EventProxy {
            event_tx: event_tx.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::clone(&wakeup_pending),
            query_colors: Arc::clone(&query_colors),
        };

        let mut alac_config = config.to_alacritty_config();
        let max_scrollback = config.scrollback_lines;
        alac_config.scrolling_history = max_scrollback + SCROLLBACK_HEADROOM;
        let mut pty_options = config.to_pty_options();
        // The shell integration adds this to the command text it reports;
        // see OscScanner::with_nonce.
        let shell_nonce = random_nonce();
        pty_options
            .env
            .insert(SHELL_NONCE_VAR.to_string(), shell_nonce.clone());

        let size = TermSize {
            columns: cols as usize,
            screen_lines: rows as usize,
        };
        let mut term = Term::new(alac_config, &size, proxy);
        let mut restored_end = None;
        if let Some(text) = config.restored_transcript.as_deref() {
            // Previous output first, so the new shell's prompt follows it.
            let mut processor: Processor = Processor::new();
            processor.advance(&mut term, text.as_bytes());
            trim_scrollback(&mut term, max_scrollback);
            // It ends with a line break: the cursor starts the next line.
            let grid = term.grid();
            restored_end = Some(grid.history_size() as i64 + i64::from(grid.cursor.point.line.0));
        }
        let term = Arc::new(FairMutex::new(term));

        let window_size = WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width,
            cell_height,
        };
        let shell = Arc::new(ShellProcess::new());
        let shell_clone = Arc::clone(&shell);
        let shell_name = shell_name_from_path(&config.shell_path);

        let mut tracker = CommandBlockTracker::new();
        if let Some(row) = restored_end {
            tracker.set_restored_end(row);
        }
        let blocks = Arc::new(Mutex::new(tracker));
        let history = Arc::new(Mutex::new(CommandHistoryStore::new()));
        let images = {
            // An image done decoding redraws.
            let event_tx = event_tx.clone();
            Arc::new(Mutex::new(ImageStore::new(Arc::new(move || {
                let _ = event_tx.send(TerminalEvent::ImagesChanged);
            }))))
        };
        let images_enabled = Arc::new(AtomicBool::new(config.images));
        let cell_pixels = Arc::new(AtomicU32::new(pack_cell(cell_width, cell_height)));
        let color_scheme_reporting = Arc::new(AtomicBool::new(false));
        let is_light = Arc::new(AtomicBool::new(config.colors.is_light()));
        let images_clone = Arc::clone(&images);
        let images_enabled_clone = Arc::clone(&images_enabled);
        let cell_pixels_clone = Arc::clone(&cell_pixels);
        let color_scheme_reporting_clone = Arc::clone(&color_scheme_reporting);
        let is_light_clone = Arc::clone(&is_light);
        let term_clone = Arc::clone(&term);
        let blocks_clone = Arc::clone(&blocks);
        let history_clone = Arc::clone(&history);
        let changes = Arc::new(GridChanges::default());
        let changes_clone = Arc::clone(&changes);
        let wakeup_pending_clone = Arc::clone(&wakeup_pending);
        let password_input_clone = Arc::clone(&password_input);
        let failed_tx = event_tx.clone();
        let reader_state = ReaderState::default();
        let done = ReaderDone(reader_state.clone());
        // Here rather than on the thread, so whatever is queued meanwhile
        // can wake it.
        let poller = Poller::new().map(Arc::new);
        let shared_poller = poller.as_ref().ok().cloned();
        let read_thread = std::thread::Builder::new()
            .name("impulse-pty-reader".into())
            .spawn(move || {
                let _done = done;
                Self::read_loop(
                    shell_clone,
                    (pty_options, window_size),
                    term_clone,
                    event_tx,
                    cmd_rx,
                    poller,
                    blocks_clone,
                    history_clone,
                    shell_name,
                    wakeup_pending_clone,
                    changes_clone,
                    password_input_clone,
                    max_scrollback,
                    shell_nonce,
                    (images_clone, images_enabled_clone, cell_pixels_clone),
                    (color_scheme_reporting_clone, is_light_clone),
                    replies,
                );
            })
            .inspect_err(|error| start_failed(&term, &changes, &failed_tx, &error.to_string()))
            .ok();

        Self {
            term,
            cmd_tx,
            poller: shared_poller,
            event_rx,
            read_thread: Mutex::new(read_thread),
            reader_state,
            cols,
            rows,
            cell_width,
            cell_height,
            colors,
            query_colors,
            shell,
            search: Mutex::new(TerminalSearch::new()),
            blocks,
            history,
            wakeup_pending,
            password_input,
            force_full_damage: AtomicBool::new(true),
            extra_row: AtomicBool::new(false),
            changes,
            damage_version: AtomicU64::new(0),
            notifier,
            images,
            images_enabled,
            cell_pixels,
            color_scheme_reporting,
            is_light,
        }
    }

    /// Wake the reader thread for what was queued.
    fn wake_reader(&self) {
        if let Some(poller) = &self.poller {
            let _ = poller.notify();
        }
    }

    /// The PTY read loop — runs on a dedicated thread. Starts the shell
    /// first, unless the terminal was closed by then.
    ///
    /// Reads bytes from the PTY, scans for OSC sequences, feeds data to
    /// alacritty's terminal state machine, and processes commands from the
    /// main thread (input, resize, shutdown).
    #[allow(clippy::too_many_arguments)]
    fn read_loop(
        shell: Arc<ShellProcess>,
        (pty_options, mut window_size): (PtyOptions, WindowSize),
        term: Arc<FairMutex<Term<EventProxy>>>,
        event_tx: EventSink,
        cmd_rx: Receiver<BackendMsg>,
        poller: io::Result<Arc<Poller>>,
        blocks: Arc<Mutex<CommandBlockTracker>>,
        history: Arc<Mutex<CommandHistoryStore>>,
        shell_name: Option<String>,
        wakeup_pending: Arc<AtomicBool>,
        changes: Arc<GridChanges>,
        password_input: Arc<AtomicBool>,
        max_scrollback: usize,
        shell_nonce: String,
        (images, images_enabled, cell_pixels): (
            Arc<Mutex<ImageStore>>,
            Arc<AtomicBool>,
            Arc<AtomicU32>,
        ),
        (color_scheme_reporting, is_light): (Arc<AtomicBool>, Arc<AtomicBool>),
        replies: Replies,
    ) {
        let mut buf = [0u8; 0x10000]; // 64KB read buffer
        let mut pipeline = OutputPipeline::new(Some(shell_nonce), max_scrollback, replies)
            .with_images(Arc::clone(&images), images_enabled, cell_pixels)
            .with_changes(Arc::clone(&changes))
            .with_color_scheme(color_scheme_reporting, is_light);

        let mut input_mode = InputModeWatch::new();

        let mut pending_input: VecDeque<u8> = VecDeque::new();

        // Helper closure: process a single BackendMsg. Returns false on Shutdown.
        let handle_cmd =
            |msg: BackendMsg, window: PtyWindow, pending_input: &mut VecDeque<u8>| -> bool {
                match msg {
                    BackendMsg::Input(data) => {
                        queue_input(pending_input, data, false);
                        true
                    }
                    BackendMsg::Reply(data) => {
                        queue_input(pending_input, data, true);
                        true
                    }
                    BackendMsg::Resize {
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                    } => {
                        let ws = WindowSize {
                            num_lines: rows,
                            num_cols: cols,
                            cell_width,
                            cell_height,
                        };
                        match window {
                            PtyWindow::Open(pty) => pty.on_resize(ws),
                            PtyWindow::ToOpen(size) => *size = ws,
                        }
                        let size = TermSize {
                            columns: cols as usize,
                            screen_lines: rows as usize,
                        };
                        {
                            let mut term = term.lock();
                            resize_term(&mut term, &blocks, &images, size, max_scrollback);
                            changes.moved();
                            changes.touched();
                        }
                        // The frontend drew its frame before this landed.
                        send_wakeup(&event_tx, &wakeup_pending);
                        true
                    }
                    BackendMsg::Shutdown => false,
                }
            };

        let mut held = None;
        let spawned = {
            let _turn = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
            // What was asked for while the thread started or waited its turn.
            while let Some(msg) = next_command(&cmd_rx, &mut held) {
                let window = PtyWindow::ToOpen(&mut window_size);
                if !handle_cmd(msg, window, &mut pending_input) {
                    return;
                }
            }
            poller.and_then(|poller| Ok((spawn_pty(&pty_options, window_size)?, poller)))
        };
        let (mut pty, poller) = match spawned {
            Ok(started) => started,
            Err(error) => {
                start_failed(&term, &changes, &event_tx, &error.to_string());
                // What it says still follows the pane's size.
                while let Some(msg) = held.take().or_else(|| cmd_rx.recv().ok()) {
                    let window = PtyWindow::ToOpen(&mut window_size);
                    if !handle_cmd(msg, window, &mut pending_input) {
                        break;
                    }
                    pending_input.clear();
                }
                return;
            }
        };
        let pid = pty.child().id();
        let master_fd = {
            use std::os::unix::io::AsRawFd;
            pty.reader().as_raw_fd()
        };
        // Known before any output of the shell's is handled.
        shell.started(pid, master_fd);
        // Forgotten before `pty` (dropped after what's declared below it)
        // closes the fd and reaps the shell, so neither is used once reused.
        struct Forget(Arc<ShellProcess>);
        impl Drop for Forget {
            fn drop(&mut self) {
                self.0.gone();
            }
        }
        let _forget = Forget(shell);
        // Make sure the child is gone before `pty` waits for it on drop, and
        // that it leaves nothing suspended.
        struct StopChild(u32, i32);
        impl Drop for StopChild {
            fn drop(&mut self) {
                stop_child(self.0, self.1);
                if let Ok(pid) = libc::pid_t::try_from(self.0) {
                    left_behind::continue_stopped(pid);
                }
            }
        }
        let _stop_child = StopChild(pid, master_fd);
        let history_context = CommandHistoryContext {
            session_id: Some(format!("terminal:{pid}")),
            shell: shell_name,
            git_branch: None,
        };

        let poll_opts = PollMode::Level;
        let mut interest = PollingEvent::readable(0);
        if let Err(err) = unsafe { pty.register(&poller, interest, poll_opts) } {
            log::error!("failed to register PTY poller: {err}");
            let _ = event_tx.send(TerminalEvent::Exit);
            return;
        }

        let mut events = Events::with_capacity(NonZeroUsize::new(1024).unwrap());
        let mut writable_registered = false;
        // The PTY ended before the shell was seen to exit.
        let mut pty_ended = false;

        'event_loop: loop {
            // Drain all pending commands first (non-blocking), among them
            // the answers to queries in the output just read.
            while let Some(msg) = next_command(&cmd_rx, &mut held) {
                if !handle_cmd(msg, PtyWindow::Open(&mut pty), &mut pending_input) {
                    break 'event_loop;
                }
            }

            if !pending_input.is_empty() {
                input_mode.heard();
                if let Err(err) = flush_pending_input(pty.writer(), &mut pending_input) {
                    log::warn!("failed to write PTY input: {err}");
                    pending_input.clear();
                }
            }

            let needs_write = !pending_input.is_empty();
            if needs_write != writable_registered {
                interest.writable = needs_write;
                if let Err(err) = pty.reregister(&poller, interest, poll_opts) {
                    log::error!("failed to update PTY poll interest: {err}");
                    let _ = event_tx.send(TerminalEvent::Exit);
                    break 'event_loop;
                }
                writable_registered = needs_write;
            }

            // A synchronized update (DEC 2026) is buffered until it ends. If
            // the program dies mid-frame it never does, so wake at its
            // deadline and flush, as alacritty's own event loop does.
            let sync_deadline = pipeline.processor.sync_timeout().sync_timeout();
            let timeout = sync_deadline
                .into_iter()
                .chain(input_mode.next_look())
                .min()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));

            events.clear();
            if let Err(err) = poller.wait(&mut events, timeout) {
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                log::error!("PTY poll failed: {err}");
                let _ = event_tx.send(TerminalEvent::Exit);
                break 'event_loop;
            }

            if events.is_empty() && sync_deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                {
                    let mut term = term.lock();
                    pipeline.stop_sync(&mut term, &blocks);
                    changes.written();
                }
                send_wakeup(&event_tx, &wakeup_pending);
                continue;
            }

            // A command-channel notify wakes the poller with no events. Drain
            // commands immediately instead of waiting for the next PTY event.
            while let Some(msg) = next_command(&cmd_rx, &mut held) {
                if !handle_cmd(msg, PtyWindow::Open(&mut pty), &mut pending_input) {
                    break 'event_loop;
                }
            }

            if let Some(tty::ChildEvent::Exited(status)) = pty.next_child_event() {
                let code = status.and_then(|s| s.code()).unwrap_or(-1);
                let _ = event_tx.send(TerminalEvent::ChildExited(code));
                let _ = event_tx.send(TerminalEvent::Exit);
                break 'event_loop;
            }

            let mut readable = false;
            let mut writable = false;
            for event in events.iter() {
                if event.is_interrupt() {
                    continue;
                }
                readable |= event.readable;
                writable |= event.writable;
            }

            if writable && !pending_input.is_empty() {
                if let Err(err) = flush_pending_input(pty.writer(), &mut pending_input) {
                    log::warn!("failed to write PTY input: {err}");
                    pending_input.clear();
                }
            }

            if readable {
                input_mode.heard();
                let mut read_this_pass = 0usize;
                loop {
                    // Read from PTY until it would block, or until a pass's
                    // budget is spent: under a flood (`yes`, `cat` of a big
                    // file) input like Ctrl+C, resizes and shutdown would
                    // otherwise wait behind it. Polling is level-triggered,
                    // so the rest is read on the next pass.
                    if read_this_pass >= MAX_READ_PER_PASS {
                        break;
                    }
                    match pty.reader().read(&mut buf) {
                        Ok(0) => {
                            pty_ended = true;
                            break 'event_loop;
                        }
                        Ok(n) => {
                            read_this_pass += n;
                            // Hold the term lock across the chunk so block row
                            // marks are recorded against the exact grid state at
                            // each shell-integration mark.
                            {
                                let scanned = pipeline.scan(&buf[..n]);
                                let mut term = term.lock();
                                pipeline.apply(
                                    &mut term,
                                    &buf[..n],
                                    scanned,
                                    &blocks,
                                    &history,
                                    &history_context,
                                    &event_tx,
                                );
                                changes.written();
                            }

                            // Notify frontend of content change.
                            send_wakeup(&event_tx, &wakeup_pending);
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            // How Linux says the PTY has ended.
                            if !cfg!(target_os = "linux") || err.raw_os_error() != Some(libc::EIO) {
                                log::warn!("failed to read PTY: {err}");
                            }
                            pty_ended = true;
                            break 'event_loop;
                        }
                    };
                }
            }

            // Password prompts (sudo, ssh, `read -s`) disable termios ECHO
            // while keeping canonical mode. Mostly the prompt's bytes come
            // with that, so looking once per wake flips the flag in the same
            // frame the prompt appears; INPUT_MODE_LOOKS has the rest.
            if let Some(active) = input_mode.look(master_fd) {
                password_input.store(active, Ordering::Release);
                let _ = event_tx.send(TerminalEvent::PasswordInputChanged(active));
                send_wakeup(&event_tx, &wakeup_pending);
            }
        }

        let _ = pty.deregister(&poller);
        if pty_ended {
            // The frontend closes a terminal for its shell's exit, so that's
            // reported here too, with its status.
            let mut closing = || {
                std::iter::from_fn(|| next_command(&cmd_rx, &mut held))
                    .any(|msg| matches!(msg, BackendMsg::Shutdown))
            };
            if let Some(code) = exit_code_after_end(pid, master_fd, &mut closing) {
                let _ = event_tx.send(TerminalEvent::ChildExited(code));
            }
            let _ = event_tx.send(TerminalEvent::Exit);
        }
    }

    /// Send input bytes to the PTY.
    pub fn write(&self, data: &[u8]) {
        if !data.is_empty() {
            let _ = self.cmd_tx.send(BackendMsg::Input(data.to_vec()));
            self.wake_reader();
        }
    }

    /// Send the terminal's answer to a program's query (the clipboard's
    /// text for OSC 52): dropped while the program leaves too much unread
    /// (`queue_input`).
    pub fn reply(&self, data: &[u8]) {
        if !data.is_empty() {
            let _ = self.cmd_tx.send(BackendMsg::Reply(data.to_vec()));
            self.wake_reader();
        }
    }

    /// Resize the terminal grid and PTY.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        if cols == self.cols
            && rows == self.rows
            && cell_width == self.cell_width
            && cell_height == self.cell_height
        {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.cell_width = cell_width;
        self.cell_height = cell_height;
        self.cell_pixels
            .store(pack_cell(cell_width, cell_height), Ordering::Relaxed);
        // The term itself is resized asynchronously on the read thread (which
        // marks full damage); force full here too so a take_damage() in the
        // window before that lands doesn't under-report.
        self.mark_force_full_damage();
        let _ = self.cmd_tx.send(BackendMsg::Resize {
            cols,
            rows,
            cell_width,
            cell_height,
        });
        self.wake_reader();
    }

    /// Call `callback` (from the PTY reader thread) when events are waiting
    /// to be polled — at most once between polls, and once more, with
    /// `true`, when one of them shouldn't wait: a prompt, a command's end, a
    /// password being read, the shell's exit. Lets the frontend sleep
    /// instead of polling on a timer. `None` removes it; once this returns,
    /// the previous callback is no longer running.
    pub fn set_wakeup_callback(&self, callback: Option<Box<dyn Fn(bool) + Send + Sync>>) {
        if let Ok(mut slot) = self.notifier.callback.lock() {
            *slot = callback;
            // Events that came before it.
            if let Some(callback) = slot.as_ref() {
                if !self.notifier.armed.load(Ordering::Acquire) {
                    callback(!self.notifier.urgent_armed.load(Ordering::Acquire));
                }
            }
        }
    }

    /// Poll for terminal events (non-blocking).
    pub fn poll_events(&self) -> Vec<TerminalEvent> {
        // Re-arm before draining (see `WakeNotifier`).
        self.notifier.arm();
        let mut events = Vec::new();
        let mut emitted_wakeup = false;
        while let Ok(ev) = self.event_rx.try_recv() {
            match &ev {
                TerminalEvent::Wakeup => {
                    self.wakeup_pending.store(false, Ordering::Release);
                    if !emitted_wakeup {
                        events.push(ev);
                        emitted_wakeup = true;
                    }
                }
                _ => events.push(ev),
            }
        }
        coalesce_events(events)
    }

    /// Return command block metadata observed for this terminal session.
    pub fn command_blocks(&self) -> Vec<TerminalCommandBlock> {
        self.blocks
            .lock()
            .map(|blocks| blocks.blocks())
            .unwrap_or_default()
    }

    /// Every command block without its output (cheap to list).
    pub fn command_block_summaries(&self) -> Vec<TerminalCommandBlockSummary> {
        self.blocks
            .lock()
            .map(|blocks| blocks.summaries())
            .unwrap_or_default()
    }

    /// Whether there are command blocks.
    pub fn has_command_blocks(&self) -> bool {
        self.blocks
            .lock()
            .is_ok_and(|blocks| blocks.iter_blocks().next().is_some())
    }

    /// The newest command block, running or not, without its output.
    pub fn last_command_block(&self) -> Option<TerminalCommandBlockSummary> {
        let blocks = self.blocks.lock().ok()?;
        let block = blocks.iter_blocks().next_back()?;
        Some(block.into())
    }

    /// The newest command there is, blank ones aside.
    pub fn latest_command(&self) -> Option<String> {
        let blocks = self.blocks.lock().ok()?;
        blocks.latest_command().map(str::to_string)
    }

    /// The output of the newest command block that printed any.
    pub fn latest_output(&self) -> Option<String> {
        let blocks = self.blocks.lock().ok()?;
        blocks.latest_output().map(str::to_string)
    }

    /// One command block with its captured output.
    pub fn command_block(&self, id: u64) -> Option<TerminalCommandBlock> {
        self.blocks
            .lock()
            .ok()
            .and_then(|blocks| blocks.block(TerminalBlockId(id)))
    }

    /// Map command blocks into viewport rows for block-decoration rendering.
    ///
    /// Only blocks intersecting the viewport are returned. Returns an empty,
    /// `alt_screen = true` snapshot while the alternate screen is active.
    pub fn block_overlay(&self) -> BlockOverlay {
        let (mode, rows, display_offset, history_size, cursor_line) = {
            let term = self.term.lock();
            let grid = term.grid();
            (
                *term.mode(),
                self.viewport_rows(&term),
                grid.display_offset() as i64,
                grid.history_size() as i64,
                i64::from(grid.cursor.point.line.0),
            )
        };

        let mut overlay = BlockOverlay {
            rows: rows.min(u16::MAX as usize) as u16,
            display_offset: display_offset.clamp(0, i32::MAX as i64) as i32,
            rows_above: (history_size - display_offset).clamp(0, i32::MAX as i64) as i32,
            ..Default::default()
        };
        if mode.contains(TermMode::ALT_SCREEN) {
            overlay.alt_screen = true;
            return overlay;
        }

        let Ok(blocks) = self.blocks.lock() else {
            return overlay;
        };
        let base = blocks.row_base();
        let rows_i = rows as i64;
        // Viewport row of an absolute grid row, mirroring the cell mapping in
        // write_grid_to_buffer (grid line + display_offset).
        let to_viewport = |abs: i64| abs - base - history_size + display_offset;
        let cursor_abs = base + history_size + cursor_line;

        let cursor_row = cursor_line + display_offset;
        if (0..rows_i).contains(&cursor_row) {
            overlay.cursor_row = Some(cursor_row as i32);
        }
        if let Some(prompt_abs) = blocks.pending_prompt_row() {
            let row = to_viewport(prompt_abs);
            if row < rows_i {
                overlay.prompt_row = Some(row.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
            }
        }

        let all: Vec<&TerminalCommandBlock> = blocks.iter_blocks().collect();
        overlay.has_blocks = !all.is_empty();

        // `clear` (and other full-screen erases) reset the cursor to the top
        // without growing scrollback, so a post-clear block can be assigned an
        // absolute row that collides with a stale, now-erased earlier block.
        // Block tops normally increase monotonically (each command sits below
        // the previous one); a non-increasing step marks a screen reset. Only
        // decorate the contiguous run since the last such reset — earlier
        // blocks are no longer on screen and would otherwise paint chips and
        // separators over unrelated output.
        let tops: Vec<Option<i64>> = all
            .iter()
            .map(|block| block.prompt_row.or(block.output_row))
            .collect();
        let mut decorate_from = 0usize;
        let mut last_top: Option<i64> = None;
        for (i, top) in tops.iter().enumerate() {
            if let Some(top) = top {
                if let Some(prev) = last_top {
                    if *top <= prev {
                        decorate_from = i;
                    }
                }
                last_top = Some(*top);
            }
        }

        for (i, block) in all.iter().enumerate().skip(decorate_from) {
            let Some(top_abs) = block.prompt_row.or(block.output_row) else {
                continue;
            };
            let next_top = all[i + 1..]
                .iter()
                .find_map(|next| next.prompt_row.or(next.output_row));
            let is_running = block.exit_code.is_none() && block.ended_at_ms.is_none();
            // The OSC 133;D mark lands on the fresh line after the output, so
            // a completed block's content ends one row above its end mark —
            // without this, no-output commands tint the blank line after them.
            let own_end = block.end_row.map(|end| end - 1);
            let end_abs = if is_running {
                cursor_abs
            } else if let Some(next_top) = next_top {
                own_end.unwrap_or(next_top - 1).min(next_top - 1)
            } else {
                // Last completed block: it also ends where the live prompt begins.
                let bound = match blocks.pending_prompt_row() {
                    Some(prompt_abs) if prompt_abs > top_abs => prompt_abs - 1,
                    _ => cursor_abs,
                };
                own_end.unwrap_or(bound).min(bound)
            };

            let start_row = to_viewport(top_abs);
            let end_row = to_viewport(end_abs.max(top_abs));
            if end_row < 0 || start_row >= rows_i {
                continue;
            }

            let failed = block
                .exit_code
                .is_some_and(|code| code != 0 && !NON_FAILURE_EXIT_CODES.contains(&code));
            let command = block.command.as_ref().map(|command| {
                let command = command.trim();
                if command.len() <= OVERLAY_COMMAND_MAX_LEN {
                    command.to_string()
                } else {
                    let mut end = OVERLAY_COMMAND_MAX_LEN;
                    while end > 0 && !command.is_char_boundary(end) {
                        end -= 1;
                    }
                    format!("{}…", &command[..end])
                }
            });

            overlay.blocks.push(BlockOverlayRegion {
                id: block.id.0,
                start_row: start_row.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                end_row: end_row.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                command,
                exit_code: block.exit_code,
                is_running,
                failed,
                duration_ms: block
                    .ended_at_ms
                    .map(|ended| ended.saturating_sub(block.started_at_ms)),
            });
        }

        overlay
    }

    /// A key that changes whenever `block_overlay()` could return something
    /// different (block marks, scroll position, scrollback size, cursor
    /// line, screen size, alternate screen), so callers can reuse the last
    /// overlay instead of re-serializing it on every frame and mouse move.
    pub fn block_overlay_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let (alt, rows, display_offset, history_size, cursor_line) = {
            let term = self.term.lock();
            let grid = term.grid();
            (
                term.mode().contains(TermMode::ALT_SCREEN),
                self.viewport_rows(&term),
                grid.display_offset(),
                grid.history_size(),
                grid.cursor.point.line.0,
            )
        };
        let version = self
            .blocks
            .lock()
            .map(|blocks| blocks.version())
            .unwrap_or(0);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (
            version,
            alt,
            rows,
            display_offset,
            history_size,
            cursor_line,
        )
            .hash(&mut hasher);
        hasher.finish()
    }

    /// Return lightweight command-block availability flags without cloning block output.
    pub fn command_block_flags(&self) -> CommandBlockFlags {
        self.blocks
            .lock()
            .map(|blocks| CommandBlockFlags {
                has_command: blocks.has_command_text(),
                has_output: blocks.has_output(),
                has_failed: blocks.has_failed_command(),
            })
            .unwrap_or_default()
    }

    /// Return completed command history records observed for this terminal session.
    pub fn command_history(&self) -> Vec<CommandHistoryRecord> {
        self.history
            .lock()
            .map(|history| history.records())
            .unwrap_or_default()
    }

    /// Recent command strings, newest-first and de-duplicated. Used by the
    /// input-bar completion engine (Swift, in ImpulseKit).
    pub fn recent_command_strings(&self, limit: usize) -> Vec<String> {
        self.history
            .lock()
            .map(|history| {
                let mut seen = std::collections::HashSet::new();
                history
                    .records()
                    .into_iter()
                    .rev()
                    .filter(|record| seen.insert(record.command.clone()))
                    .map(|record| record.command)
                    .take(limit)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Return whether this terminal has any completed command history records.
    pub fn has_command_history(&self) -> bool {
        self.history
            .lock()
            .map(|history| !history.is_empty())
            .unwrap_or(false)
    }

    /// Search completed command history records observed for this terminal session.
    pub fn search_command_history(
        &self,
        query: &CommandHistoryQuery,
    ) -> Vec<CommandHistorySearchResult> {
        self.history
            .lock()
            .map(|history| history.search(query))
            .unwrap_or_default()
    }

    /// Rerun a stored command by writing it back to the interactive PTY.
    pub fn rerun_command(&self, command: &str) -> bool {
        let Some(input) = command_history_rerun_input(command) else {
            return false;
        };
        self.write(input.as_bytes());
        true
    }

    /// Write the visible grid into a pre-allocated binary buffer.
    /// Returns the number of bytes written.
    pub fn write_grid_to_buffer(&self, buf: &mut [u8]) -> usize {
        let term = self.term.lock();
        let content = term.renderable_content();
        let term_colors = content.colors;
        let mode = content.mode;
        let cursor = content.cursor;
        let num_cols = term.columns();
        let num_lines = self.viewport_rows(&term);
        // When the viewport is scrolled into history, `display_iter` emits
        // points with negative line numbers. Shift by `display_offset` so
        // each cell maps to a 0-based viewport row.
        let display_offset = term.grid().display_offset() as i32;

        let mode_flags = convert_mode(mode);

        // Cursor state.
        let cursor_row = cursor.point.line.0 + display_offset;
        let cursor_visible = mode.contains(TermMode::SHOW_CURSOR)
            && cursor_row >= 0
            && (cursor_row as usize) < num_lines;
        let cursor_state = CursorState {
            row: cursor_row.max(0) as usize,
            col: cursor.point.column.0,
            shape: match cursor.shape {
                AlacCursorShape::Block => CursorShape::Block,
                AlacCursorShape::Beam => CursorShape::Beam,
                AlacCursorShape::Underline => CursorShape::Underline,
                AlacCursorShape::HollowBlock => CursorShape::HollowBlock,
                AlacCursorShape::Hidden => CursorShape::Hidden,
            },
            visible: cursor_visible,
        };

        // Selection ranges.
        let mut selection_ranges = Vec::new();
        if let Some(sel) = &content.selection {
            let viewport_top = -display_offset;
            let viewport_bottom = num_lines as i32 - 1 - display_offset;
            let start_line = sel.start.line.0.max(viewport_top);
            let end_line = sel.end.line.0.min(viewport_bottom);
            if start_line <= end_line {
                for grid_line in start_line..=end_line {
                    let row = grid_line + display_offset;
                    if row < 0 {
                        continue;
                    }
                    let sc = if grid_line == sel.start.line.0 {
                        sel.start.column.0
                    } else {
                        0
                    };
                    let ec = if grid_line == sel.end.line.0 {
                        sel.end.column.0
                    } else {
                        num_cols.saturating_sub(1)
                    };
                    selection_ranges.push(HighlightRange {
                        row: row as u16,
                        start_col: sc as u16,
                        end_col: ec as u16,
                    });
                }
            }
        }

        let mut search_ranges = self
            .search
            .lock()
            .map(|mut s| s.visible_matches(&term, num_lines))
            .unwrap_or_default();
        // The header counts each kind in a u16 (grid_buffer_size reserves
        // that much at most).
        selection_ranges.truncate(u16::MAX as usize);
        search_ranges.truncate(u16::MAX as usize);

        let required = buffer::buffer_size(
            num_cols as u16,
            num_lines as u16,
            selection_ranges.len() as u16,
            search_ranges.len() as u16,
        );
        if buf.len() < required {
            return 0;
        }

        // Write header.
        let cell_offset = buffer::write_header(
            buf,
            num_cols as u16,
            num_lines as u16,
            &cursor_state,
            mode_flags,
            &selection_ranges,
            &search_ranges,
        );

        // Initialize all cells to space with default colors.
        let default_fg = self.colors.foreground;
        let default_bg = self.colors.background;
        for i in 0..(num_cols * num_lines) {
            buffer::write_cell(
                buf,
                cell_offset + i * buffer::CELL_STRIDE,
                ' ',
                default_fg,
                default_bg,
                CellFlags::empty(),
            );
        }

        // Fill from display iterator, collecting what doesn't fit a cell.
        let mut extras: Vec<(u32, u8, Vec<u8>)> = Vec::new();
        // Image placeholders continue from the cell to their left.
        let mut placeholders = (i32::MIN, graphics::PlaceholderRow::default());
        let grid = term.grid();
        let extra = (term.screen_lines()..num_lines).flat_map(|row| {
            let line = alacritty_terminal::index::Line(row as i32 - display_offset);
            (0..num_cols).map(move |col| {
                let point = alacritty_terminal::index::Point::new(
                    line,
                    alacritty_terminal::index::Column(col),
                );
                alacritty_terminal::grid::Indexed {
                    point,
                    cell: &grid[point],
                }
            })
        });
        for indexed in content.display_iter.chain(extra) {
            let row_i32 = indexed.point.line.0 + display_offset;
            let col = indexed.point.column.0;
            if row_i32 >= 0 && (row_i32 as usize) < num_lines && col < num_cols {
                let row = row_i32 as usize;
                let offset = cell_offset + (row * num_cols + col) * buffer::CELL_STRIDE;
                let bg = self.colors.resolve(indexed.cell.bg, term_colors);
                if indexed.cell.c == graphics::PLACEHOLDER {
                    // A blank cell that shows part of an image.
                    if placeholders.0 != row_i32 {
                        placeholders = (row_i32, graphics::PlaceholderRow::default());
                    }
                    let shows = placeholders.1.cell(
                        col,
                        graphics::color_id(Some(indexed.cell.fg)),
                        graphics::color_id(indexed.cell.underline_color()),
                        indexed.cell.zerowidth().unwrap_or(&[]),
                    );
                    buffer::write_cell(buf, offset, ' ', default_fg, bg, CellFlags::empty());
                    let mut payload = Vec::with_capacity(12);
                    payload.extend_from_slice(&shows.image_id.to_le_bytes());
                    payload.extend_from_slice(&shows.placement_id.to_le_bytes());
                    payload
                        .extend_from_slice(&(shows.row.min(u16::MAX as u32) as u16).to_le_bytes());
                    payload
                        .extend_from_slice(&(shows.col.min(u16::MAX as u32) as u16).to_le_bytes());
                    extras.push((
                        (row * num_cols + col) as u32,
                        buffer::EXTRA_IMAGE_CELL,
                        payload,
                    ));
                    continue;
                }
                // Emit raw resolved colors: minimum contrast runs in the
                // renderer after BOLD-is-bright, INVERSE, and DIM so those
                // transforms see the real palette colors and the rendered
                // (post-dim, post-inverse) foreground meets the target ratio.
                let fg = self.colors.resolve(indexed.cell.fg, term_colors);
                let mut flags = convert_flags(indexed.cell.flags);
                if indexed
                    .cell
                    .hyperlink()
                    .is_some_and(|link| link.uri().len() <= MAX_HYPERLINK_URI_LEN)
                {
                    flags |= CellFlags::HYPERLINK;
                }
                buffer::write_cell(buf, offset, indexed.cell.c, fg, bg, flags);
                let index = (row * num_cols + col) as u32;
                if let Some(chars) = indexed.cell.zerowidth() {
                    let text: String = chars.iter().take(8).collect();
                    extras.push((index, buffer::EXTRA_ZERO_WIDTH, text.into_bytes()));
                }
                if let Some(color) = indexed.cell.underline_color() {
                    let rgb = self.colors.resolve(color, term_colors);
                    extras.push((
                        index,
                        buffer::EXTRA_UNDERLINE_COLOR,
                        vec![rgb.r, rgb.g, rgb.b],
                    ));
                }
            }
        }

        let cells_end = cell_offset + num_cols * num_lines * buffer::CELL_STRIDE;
        buffer::write_extras(buf, cells_end, &extras).max(required)
    }

    /// Calculate the buffer size needed for a grid snapshot.
    pub fn grid_buffer_size(&self) -> usize {
        // Use self.cols/rows (updated synchronously in resize()) rather than
        // querying the term (which is resized asynchronously on the read
        // thread). This prevents a race where the buffer is allocated for the
        // old grid size, then write_grid_to_buffer() sees the new (larger)
        // grid and returns 0 because the buffer is too small.
        let lines = self.rows.saturating_add(1);
        let cols = self.cols;
        // Selection can produce at most one range per visible line. Search can
        // produce one range per visible cell for dense or single-character
        // queries, so reserve the viewport worst case.
        let search_ranges = cols.saturating_mul(lines);
        buffer::buffer_size(cols, lines, lines, search_ranges)
            + buffer::extras_capacity(cols, lines)
    }

    /// Take the damage accumulated since the last call and reset tracking.
    ///
    /// Returns `None` when the entire viewport must be repainted, or
    /// `Some(rows)` with the viewport row indices that changed, none when
    /// nothing did. alacritty reports the cursor's row every time, changed
    /// or not, so its rows count only once the reader thread has touched
    /// the grid (`GridChanges::version`); telling by the cells reported wouldn't
    /// do, as a character written in the last column damages the cursor's
    /// cell alone. Selection,
    /// search highlights, color, and focus changes are not covered by
    /// alacritty's damage tracker, so the methods mutating that state set
    /// `force_full_damage` and this method honours it.
    pub fn take_damage(&self) -> Option<Vec<u16>> {
        let force_full = self.force_full_damage.swap(false, Ordering::Relaxed);
        let mut term = self.term.lock();
        let version = self.changes.version.load(Ordering::Relaxed);
        let changed = self.damage_version.swap(version, Ordering::Relaxed) != version;
        let result = collect_term_damage(&mut term);
        match result {
            _ if force_full => None,
            // Scrolled: alacritty's own full damage.
            None => None,
            Some(_) if !changed => Some(Vec::new()),
            // alacritty leaves out the line below the screen's.
            Some(_) if self.viewport_rows(&term) > term.screen_lines() => None,
            rows => rows,
        }
    }

    /// A number that moves with the program's output, and not with a
    /// resize, scrolling or a selection, which are damage as well.
    pub fn output_version(&self) -> u64 {
        self.changes.output.load(Ordering::Relaxed)
    }

    /// Force the next `take_damage()` to report full damage.
    fn mark_force_full_damage(&self) {
        self.force_full_damage.store(true, Ordering::Relaxed);
    }

    /// Start a text selection.
    pub fn start_selection(&self, col: usize, row: usize, kind: SelectionKind) {
        self.mark_force_full_damage();
        let mut term = self.term.lock();
        let point = viewport_point(&term, col, row);
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Block => SelectionType::Block,
            SelectionKind::Semantic => SelectionType::Semantic,
            SelectionKind::Lines => SelectionType::Lines,
        };
        term.selection = Some(Selection::new(
            ty,
            point,
            alacritty_terminal::index::Side::Left,
        ));
    }

    /// Update the current selection endpoint.
    pub fn update_selection(&self, col: usize, row: usize) {
        self.mark_force_full_damage();
        let mut term = self.term.lock();
        let point = viewport_point(&term, col, row);
        if let Some(ref mut sel) = term.selection {
            sel.update(point, alacritty_terminal::index::Side::Right);
        }
    }

    /// Clear the current selection.
    pub fn clear_selection(&self) {
        self.mark_force_full_damage();
        self.term.lock().selection = None;
    }

    /// Select the entire terminal buffer, including scrollback.
    pub fn select_all(&self) {
        self.mark_force_full_damage();
        let mut term = self.term.lock();
        let grid = term.grid();
        if grid.columns() == 0 || grid.total_lines() == 0 {
            return;
        }

        let start = alacritty_terminal::index::Point::new(
            grid.topmost_line(),
            alacritty_terminal::index::Column(0),
        );
        let end = alacritty_terminal::index::Point::new(grid.bottommost_line(), grid.last_column());
        let mut selection = Selection::new(
            SelectionType::Simple,
            start,
            alacritty_terminal::index::Side::Left,
        );
        selection.update(end, alacritty_terminal::index::Side::Right);
        term.selection = Some(selection);
    }

    /// Get the selected text.
    /// Recent output as text (see `crate::transcript`), for saving the
    /// session.
    /// At an idle prompt it ends with the last command's output, leaving out
    /// the prompt (the input bar stands in for it); before the first
    /// command, with the previous session's output the terminal started
    /// with, or nothing (the shell's greeting and prompt aren't output
    /// anyone asked for).
    pub fn transcript(&self, max_rows: usize, with_sgr: bool) -> String {
        let term = self.term.lock();
        let mut last_line = None;
        if !term.mode().contains(TermMode::ALT_SCREEN) {
            if let Ok(blocks) = self.blocks.lock() {
                let idle = blocks.pending_prompt_row().is_some();
                let line = |abs: i64| {
                    let line = abs - blocks.row_base() - term.grid().history_size() as i64;
                    line.clamp(i32::MIN as i64 + 1, i32::MAX as i64) as i32
                };
                match blocks.iter_blocks().last() {
                    // Both marks sit on the line after the output.
                    Some(block) if idle => last_line = block.end_row.map(|end| line(end) - 1),
                    None if idle => match blocks.restored_end() {
                        Some(end) => last_line = Some(line(end) - 1),
                        None => return String::new(),
                    },
                    _ => {}
                }
            }
        }
        let text = crate::transcript::transcript_until(&term, last_line, max_rows, with_sgr);
        graphics::strip_placeholders(&text).into_owned()
    }

    pub fn selected_text(&self) -> Option<String> {
        let text = self.term.lock().selection_to_string()?;
        Some(graphics::strip_placeholders(&text).into_owned())
    }

    /// The images in the viewport: the direct placements, and the sizes
    /// placeholder cells are drawn at.
    pub fn image_layer(&self) -> ImageLayer {
        let term = self.term.lock();
        let grid = term.grid();
        let alt = term.mode().contains(TermMode::ALT_SCREEN);
        let images = lock_images(&self.images);
        let top = if alt {
            0
        } else {
            images.row_base() + grid.history_size() as i64
        };
        images.layer(alt, top, grid.display_offset(), self.viewport_rows(&term))
    }

    /// An image's pixels, once it's decoded.
    pub fn image(&self, id: u32) -> Option<TerminalImage> {
        lock_images(&self.images).image(id)
    }

    /// Let programs show images, or not (`terminal_images`); turning them
    /// off forgets the ones shown.
    pub fn set_images_enabled(&self, enabled: bool) {
        self.images_enabled.store(enabled, Ordering::Relaxed);
        if !enabled && lock_images(&self.images).reset() {
            self.mark_force_full_damage();
        }
    }

    /// Scroll the viewport. Positive = up (towards history), negative = down.
    pub fn scroll(&self, delta: i32) {
        self.term
            .lock()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
    }

    /// Have the viewport go on for one row below the screen's height, for a
    /// frontend scrolling by less than a row: the grid, the blocks, matches
    /// and images then include that row. Only while scrolled back, as there
    /// is none below the last.
    pub fn set_extra_row(&self, extra: bool) {
        self.extra_row.store(extra, Ordering::Relaxed);
    }

    /// The rows the viewport shows: the screen's, and the extra one.
    fn viewport_rows<T>(&self, term: &Term<T>) -> usize {
        let extra = self.extra_row.load(Ordering::Relaxed) && term.grid().display_offset() > 0;
        term.screen_lines() + usize::from(extra)
    }

    /// How far the viewport is scrolled back into the scrollback, in lines
    /// (0 at the bottom).
    pub fn display_offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    /// Scroll the viewport to the bottom.
    pub fn scroll_to_bottom(&self) {
        self.term
            .lock()
            .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
    }

    /// Scroll the viewport to the start of a command block.
    ///
    /// Uses the exact absolute-row mark recorded at the shell-integration
    /// prompt when available, falling back to the newline-counted estimate
    /// for blocks recorded without marks.
    pub fn scroll_to_command_block(&self, id: TerminalBlockId) -> bool {
        let (top_row, row_base, fallback) = match self.blocks.lock() {
            Ok(blocks) => (
                blocks.block_top_row(id),
                blocks.row_base(),
                blocks
                    .block_start_line(id)
                    .map(|start_line| (blocks.current_output_line(), start_line)),
            ),
            Err(_) => return false,
        };

        let mut term = self.term.lock();
        if let Some(abs) = top_row {
            // Viewport row 0 == abs requires display_offset = base + hs - abs.
            let history_size = term.grid().history_size() as i64;
            let delta = (row_base + history_size - abs).clamp(0, i32::MAX as i64) as i32;
            term.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
            if delta > 0 {
                term.scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
            }
            return true;
        }

        let Some((current_line, start_line)) = fallback else {
            return false;
        };
        let delta = current_line.saturating_sub(start_line).min(i32::MAX as u64) as i32;
        term.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        if delta > 0 {
            term.scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
        }
        true
    }

    /// Update the terminal's color palette at runtime (for live theme changes).
    pub fn set_colors(&mut self, config: &TerminalConfig) {
        self.mark_force_full_damage();
        self.colors = ConfiguredColors::from_config(config);
        if let Ok(mut palette) = self.query_colors.write() {
            *palette = self.colors.palette;
        }
        let new_is_light = config.colors.is_light();
        let prev = self.is_light.swap(new_is_light, Ordering::AcqRel);
        if new_is_light != prev && self.color_scheme_reporting.load(Ordering::Acquire) {
            self.reply(color_scheme_report(new_is_light).as_bytes());
        }
    }

    /// Configured minimum WCAG contrast ratio (1.0–21.0) for the renderer.
    pub fn minimum_contrast(&self) -> f32 {
        self.colors.minimum_contrast
    }

    /// WCAG 2.1 contrast ratio between two sRGB colors (1.0–21.0).
    pub fn contrast_ratio(a: RgbColor, b: RgbColor) -> f32 {
        contrast_ratio(a, b)
    }

    /// Adjust `fg`'s perceptual OKLCH lightness away from `bg` until it meets
    /// `min_ratio` contrast while preserving hue.
    pub fn apply_minimum_contrast(fg: RgbColor, bg: RgbColor, min_ratio: f32) -> RgbColor {
        apply_minimum_contrast(fg, bg, min_ratio)
    }

    /// Return the hyperlink URI at the given grid cell, if any.
    /// Used by the frontend for hover/click handling on OSC 8 hyperlinks.
    pub fn hyperlink_at(&self, col: usize, row: usize) -> Option<String> {
        let term = self.term.lock();
        let grid = term.grid();
        if row >= self.viewport_rows(&term) || col >= grid.columns() {
            return None;
        }
        let point = viewport_point(&term, col, row);
        let cell = &grid[point];
        cell.hyperlink()
            .map(|h| h.uri().to_string())
            .filter(|uri| uri.len() <= MAX_HYPERLINK_URI_LEN)
    }

    /// Get the current terminal mode flags.
    pub fn mode(&self) -> TerminalMode {
        let mode = *self.term.lock().mode();
        convert_mode(mode)
    }

    /// Get the current terminal dimensions.
    pub fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// The shell's process id: None until the reader thread has started it,
    /// and once it's gone.
    pub fn child_pid(&self) -> Option<u32> {
        self.shell.pid()
    }

    /// The process group in the foreground of the PTY (the shell itself, or
    /// the program it's running), or None before the shell has started and
    /// once the terminal has closed.
    pub fn foreground_pid(&self) -> Option<i32> {
        let fd = self.shell.master_fd()?;
        let pgid = unsafe { libc::tcgetpgrp(fd) };
        (pgid > 0).then_some(pgid)
    }

    /// Whether the foreground program is currently reading password-style
    /// input (termios ECHO off with ICANON on — sudo, ssh, `read -s`).
    /// Frontends should mask the input bar while this is true.
    pub fn password_input(&self) -> bool {
        self.password_input.load(Ordering::Acquire)
    }

    /// Notify the terminal about focus change.
    ///
    /// When the PTY has DECSET 1004 (FOCUS_IN_OUT) enabled, emit the
    /// corresponding `\x1b[I` / `\x1b[O` sequence so TUIs like neovim and tmux
    /// can react to the application gaining or losing focus.
    pub fn set_focus(&self, focused: bool) {
        self.mark_force_full_damage();
        let emit = {
            let mut term = self.term.lock();
            term.is_focused = focused;
            term.mode().contains(TermMode::FOCUS_IN_OUT)
        };
        if emit {
            let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            let _ = self.cmd_tx.send(BackendMsg::Input(seq.to_vec()));
            self.wake_reader();
        }
    }

    /// Close the terminal without waiting: the shell is hung up, and the
    /// reader thread ends on its own once it's gone (up to two seconds for a
    /// shell ignoring SIGHUP). `wait_for_closed_terminals` waits for it.
    pub fn close(&self) {
        self.reader_state.closing();
        let _ = self.cmd_tx.send(BackendMsg::Shutdown);
        self.wake_reader();
        // Dropping the handle detaches the thread.
        drop(self.read_thread.lock().ok().and_then(|mut h| h.take()));
    }

    /// Shut down the terminal. The reader thread is joined when it exits
    /// promptly, but shutdown does not block the UI indefinitely if a child
    /// process or PTY close hangs.
    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(BackendMsg::Shutdown);
        self.wake_reader();
        let handle = self.read_thread.lock().ok().and_then(|mut h| h.take());
        if let Some(handle) = handle {
            let (done_tx, done_rx) = mpsc::channel();
            match std::thread::Builder::new()
                .name("impulse-pty-reader-join".into())
                .spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                }) {
                Ok(joiner) => {
                    if done_rx.recv_timeout(READ_THREAD_JOIN_TIMEOUT).is_ok() {
                        let _ = joiner.join();
                    } else {
                        log::warn!("timed out waiting for PTY reader thread shutdown");
                    }
                }
                Err(err) => {
                    log::warn!("failed to spawn PTY reader joiner thread: {err}");
                }
            }
        }
    }

    /// Search for a regex pattern in the terminal. Returns the first match
    /// from the top of the viewport on when it's near; `search_job` does the
    /// rest.
    pub fn search(&self, pattern: &str) -> SearchResult {
        self.search_with(|search, term, rows| search.search(term, rows, pattern))
    }

    /// Find the next search match after the current one.
    pub fn search_next(&self) -> SearchResult {
        self.search_with(TerminalSearch::search_next)
    }

    /// Find the previous search match before the current one.
    pub fn search_prev(&self) -> SearchResult {
        self.search_with(TerminalSearch::search_prev)
    }

    /// Run a search, and scroll what it found into view.
    fn search_with(
        &self,
        run: impl FnOnce(&mut TerminalSearch, &Term<EventProxy>, &Rows) -> SearchResult,
    ) -> SearchResult {
        self.mark_force_full_damage();
        let mut term = self.term.lock();
        let rows = self.changes.rows(&term, &self.blocks);
        let Ok(mut search) = self.search.lock() else {
            return SearchResult::no_match();
        };
        let result = run(&mut search, &term, &rows);
        Self::reveal_match(&mut term, search.current_match(&rows), result)
    }

    /// Scroll a match found in the scrollback into view; the result's row is
    /// then relative to the new viewport.
    fn reveal_match(
        term: &mut Term<EventProxy>,
        current: Option<alacritty_terminal::index::Point>,
        result: SearchResult,
    ) -> SearchResult {
        let Some(start) = current else {
            return result;
        };
        let before = term.grid().display_offset() as i32;
        term.scroll_to_point(start);
        let shift = term.grid().display_offset() as i32 - before;
        if shift == 0 || result.match_row < 0 && result.match_start_col < 0 {
            return result;
        }
        SearchResult {
            match_row: result.match_row + shift,
            ..result
        }
    }

    /// What's left to do of the search, if anything, for a background
    /// thread: run `SearchJob::next` until there's no more, handing each
    /// step to `search_progress`.
    pub fn search_job(&self) -> Option<SearchJob> {
        let term = self.term.lock();
        let rows = self.changes.rows(&term, &self.blocks);
        let look = SearchedTerm {
            term: Arc::clone(&self.term),
            blocks: Arc::clone(&self.blocks),
            changes: Arc::clone(&self.changes),
        };
        self.search.lock().ok()?.job(&rows, look)
    }

    /// Take what a job found, scrolling a first match into view. One from
    /// before the search changed is ignored.
    pub fn search_progress(&self, step: SearchStep) {
        self.mark_force_full_damage();
        let mut term = self.term.lock();
        let rows = self.changes.rows(&term, &self.blocks);
        let Ok(mut search) = self.search.lock() else {
            return;
        };
        if search.progress(&rows, step) {
            let current = search.current_match(&rows);
            Self::reveal_match(&mut term, current, SearchResult::no_match());
        }
    }

    /// Whether the current search's matches are still to be counted:
    /// `search_stats` says nothing until a job has.
    pub fn search_counting(&self) -> bool {
        self.search.lock().is_ok_and(|search| search.counting())
    }

    /// Match count, as last counted, and position for the current search.
    pub fn search_stats(&self) -> SearchStats {
        let term = self.term.lock();
        let rows = self.changes.rows(&term, &self.blocks);
        self.search
            .lock()
            .map(|search| search.stats(&rows))
            .unwrap_or_default()
    }

    /// Clear the current search state.
    pub fn search_clear(&self) {
        self.mark_force_full_damage();
        if let Ok(mut search) = self.search.lock() {
            search.clear();
        }
    }
}

impl Drop for TerminalBackend {
    fn drop(&mut self) {
        // Jobs still counting stop.
        self.search_clear();
        self.shutdown();
    }
}

fn convert_mode(mode: TermMode) -> TerminalMode {
    let mut flags = TerminalMode::empty();
    if mode.contains(TermMode::SHOW_CURSOR) {
        flags |= TerminalMode::SHOW_CURSOR;
    }
    if mode.contains(TermMode::APP_CURSOR) {
        flags |= TerminalMode::APP_CURSOR;
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        flags |= TerminalMode::APP_KEYPAD;
    }
    if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
        flags |= TerminalMode::MOUSE_REPORT_CLICK;
    }
    if mode.contains(TermMode::MOUSE_MOTION) {
        flags |= TerminalMode::MOUSE_MOTION;
    }
    if mode.contains(TermMode::MOUSE_DRAG) {
        flags |= TerminalMode::MOUSE_DRAG;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        flags |= TerminalMode::MOUSE_SGR;
    }
    if mode.contains(TermMode::BRACKETED_PASTE) {
        flags |= TerminalMode::BRACKETED_PASTE;
    }
    if mode.contains(TermMode::FOCUS_IN_OUT) {
        flags |= TerminalMode::FOCUS_IN_OUT;
    }
    if mode.contains(TermMode::ALT_SCREEN) {
        flags |= TerminalMode::ALT_SCREEN;
    }
    if mode.contains(TermMode::LINE_WRAP) {
        flags |= TerminalMode::LINE_WRAP;
    }
    for (kitty, bit) in [
        (
            TermMode::DISAMBIGUATE_ESC_CODES,
            TerminalMode::KITTY_DISAMBIGUATE,
        ),
        (
            TermMode::REPORT_EVENT_TYPES,
            TerminalMode::KITTY_EVENT_TYPES,
        ),
        (
            TermMode::REPORT_ALTERNATE_KEYS,
            TerminalMode::KITTY_ALTERNATE_KEYS,
        ),
        (
            TermMode::REPORT_ALL_KEYS_AS_ESC,
            TerminalMode::KITTY_ALL_KEYS,
        ),
        (TermMode::REPORT_ASSOCIATED_TEXT, TerminalMode::KITTY_TEXT),
    ] {
        if mode.contains(kitty) {
            flags |= bit;
        }
    }
    flags
}

/// Convert a frontend viewport coordinate into alacritty's grid coordinate.
fn viewport_point<T>(term: &Term<T>, col: usize, row: usize) -> alacritty_terminal::index::Point {
    let display_offset = term.grid().display_offset() as i32;
    alacritty_terminal::index::Point::new(
        alacritty_terminal::index::Line(row as i32 - display_offset),
        alacritty_terminal::index::Column(col),
    )
}

fn shell_name_from_path(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Strip ASCII control characters (except tab and newline) from a shell-set
/// title so embedded NULs don't silently truncate strings on the Swift side,
/// and cap its length.
fn sanitize_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| *c == '\t' || *c == '\n' || (*c >= ' ' && *c != '\x7f'))
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// Convert alacritty cell flags to our CellFlags.
fn convert_flags(flags: AlacFlags) -> CellFlags {
    let mut result = CellFlags::empty();
    if flags.contains(AlacFlags::BOLD) {
        result |= CellFlags::BOLD;
    }
    if flags.contains(AlacFlags::ITALIC) {
        result |= CellFlags::ITALIC;
    }
    if flags.contains(AlacFlags::UNDERLINE) {
        result |= CellFlags::UNDERLINE;
    }
    if flags.contains(AlacFlags::STRIKEOUT) {
        result |= CellFlags::STRIKETHROUGH;
    }
    if flags.contains(AlacFlags::DIM) {
        result |= CellFlags::DIM;
    }
    if flags.contains(AlacFlags::INVERSE) {
        result |= CellFlags::INVERSE;
    }
    if flags.contains(AlacFlags::HIDDEN) {
        result |= CellFlags::HIDDEN;
    }
    if flags.contains(AlacFlags::WIDE_CHAR) {
        result |= CellFlags::WIDE_CHAR;
    }
    if flags.contains(AlacFlags::WIDE_CHAR_SPACER) {
        result |= CellFlags::WIDE_CHAR_SPACER;
    }
    if flags.contains(AlacFlags::DOUBLE_UNDERLINE) {
        result |= CellFlags::DOUBLE_UNDERLINE;
    }
    if flags.contains(AlacFlags::UNDERCURL) {
        result |= CellFlags::UNDERCURL;
    }
    if flags.contains(AlacFlags::DOTTED_UNDERLINE) {
        result |= CellFlags::DOTTED_UNDERLINE;
    }
    if flags.contains(AlacFlags::DASHED_UNDERLINE) {
        result |= CellFlags::DASHED_UNDERLINE;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        apply_minimum_contrast, collect_term_damage, contrast_ratio, flush_pending_input,
        queue_input, send_wakeup, BackendMsg, ConfiguredColors, EventProxy, EventSink, Replies,
        TermSize, WakeNotifier, MAX_PENDING_REPLIES,
    };
    use crate::config::{TerminalColors, TerminalConfig};
    use crate::event::TerminalEvent;
    use crate::grid::RgbColor;
    use alacritty_terminal::event::{Event as AlacEvent, EventListener};
    use alacritty_terminal::vte::ansi::NamedColor;
    use std::collections::VecDeque;
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};

    struct FlakyWriter {
        output: Vec<u8>,
        calls: usize,
    }

    impl FlakyWriter {
        fn new() -> Self {
            Self {
                output: Vec::new(),
                calls: 0,
            }
        }
    }

    impl Write for FlakyWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.calls += 1;
            match self.calls {
                1 => {
                    let count = buf.len().min(3);
                    self.output.extend_from_slice(&buf[..count]);
                    Ok(count)
                }
                2 => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                3 => Err(io::Error::from(io::ErrorKind::Interrupted)),
                _ => {
                    let count = buf.len().min(4);
                    self.output.extend_from_slice(&buf[..count]);
                    Ok(count)
                }
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct ZeroWriter;

    impl Write for ZeroWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Ok(0)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn answers_to_queries_stop_queueing_while_the_program_reads_nothing() {
        let mut pending = VecDeque::new();
        for _ in 0..100_000 {
            queue_input(&mut pending, b"\x1b[?62;22c".to_vec(), true);
        }
        assert!(pending.len() <= MAX_PENDING_REPLIES);
        // One long answer goes to a program that has read everything.
        let mut empty = VecDeque::new();
        queue_input(&mut empty, vec![b'c'; MAX_PENDING_REPLIES * 2], true);
        assert_eq!(empty.len(), MAX_PENDING_REPLIES * 2);
        queue_input(&mut empty, b"\x1b[?62;22c".to_vec(), true);
        assert_eq!(empty.len(), MAX_PENDING_REPLIES * 2);
        // What the user types still goes in.
        let before = pending.len();
        queue_input(&mut pending, vec![b'x'; 100_000], false);
        assert_eq!(pending.len(), before + 100_000);
    }

    #[test]
    fn flush_pending_input_preserves_bytes_across_would_block() {
        let mut writer = FlakyWriter::new();
        let mut pending = VecDeque::from(Vec::from(&b"large paste payload"[..]));

        flush_pending_input(&mut writer, &mut pending).unwrap();
        assert_eq!(writer.output, b"lar");
        assert_eq!(pending.len(), b"ge paste payload".len());

        flush_pending_input(&mut writer, &mut pending).unwrap();
        assert_eq!(writer.output, b"large paste payload");
        assert!(pending.is_empty());
    }

    #[test]
    fn flush_pending_input_reports_write_zero() {
        let mut writer = ZeroWriter;
        let mut pending = VecDeque::from(Vec::from(&b"payload"[..]));
        let err = flush_pending_input(&mut writer, &mut pending).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    }

    /// Where a program's answers go, and what was sent there.
    fn test_replies() -> (Replies, impl Fn() -> Vec<String>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let sent = move || {
            rx.try_iter()
                .filter_map(|msg| match msg {
                    BackendMsg::Reply(bytes) => Some(String::from_utf8(bytes).unwrap()),
                    _ => None,
                })
                .collect()
        };
        (Replies(tx), sent)
    }

    fn test_sink() -> (EventSink, crossbeam_channel::Receiver<TerminalEvent>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let sink = EventSink {
            tx,
            notifier: Arc::new(WakeNotifier::new()),
        };
        (sink, rx)
    }

    #[test]
    fn wake_notifier_fires_once_per_arm() {
        use std::sync::atomic::AtomicUsize;
        let (sink, _rx) = test_sink();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        *sink.notifier.callback.lock().unwrap() = Some(Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }));

        sink.send(TerminalEvent::Bell);
        sink.send(TerminalEvent::Bell);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "coalesced until re-armed");

        sink.notifier.arm();
        sink.send(TerminalEvent::Bell);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Removing the callback stops further calls.
        *sink.notifier.callback.lock().unwrap() = None;
        sink.notifier.arm();
        sink.send(TerminalEvent::Bell);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn resizes_in_a_row_become_the_last_one() {
        use super::{next_command, BackendMsg};
        let (tx, rx) = crossbeam_channel::unbounded();
        let resize = |cols| BackendMsg::Resize {
            cols,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        };
        let input = |text: &str| BackendMsg::Input(text.into());
        for msg in [
            resize(1),
            resize(2),
            input("a"),
            input("b"),
            resize(3),
            resize(4),
            resize(5),
            BackendMsg::Shutdown,
        ] {
            tx.send(msg).unwrap();
        }
        let mut held = None;
        let order: Vec<String> = std::iter::from_fn(|| next_command(&rx, &mut held))
            .map(|msg| match msg {
                BackendMsg::Resize { cols, .. } => cols.to_string(),
                BackendMsg::Input(text) => String::from_utf8(text).unwrap(),
                BackendMsg::Shutdown => "end".into(),
                BackendMsg::Reply(_) => unreachable!(),
            })
            .collect();
        assert_eq!(order, ["2", "a", "b", "5", "end"]);
        assert!(held.is_none());
    }

    #[test]
    fn an_urgent_event_wakes_once_more_before_the_poll() {
        let (sink, _rx) = test_sink();
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        *sink.notifier.callback.lock().unwrap() =
            Some(Box::new(move |urgent| seen.lock().unwrap().push(urgent)));

        sink.send(TerminalEvent::Wakeup);
        sink.send(TerminalEvent::PromptStart);
        sink.send(TerminalEvent::CommandEnd(0));
        sink.send(TerminalEvent::Wakeup);
        assert_eq!(*calls.lock().unwrap(), [false, true]);

        // Urgent from the start, it's one wake.
        sink.notifier.arm();
        sink.send(TerminalEvent::Exit);
        sink.send(TerminalEvent::Wakeup);
        assert_eq!(*calls.lock().unwrap(), [false, true, true]);
    }

    #[test]
    fn send_wakeup_coalesces_until_pending_flag_is_cleared() {
        let (tx, rx) = test_sink();
        let pending = AtomicBool::new(false);

        send_wakeup(&tx, &pending);
        send_wakeup(&tx, &pending);

        assert_eq!(rx.try_iter().count(), 1);
        assert!(pending.load(Ordering::Acquire));

        pending.store(false, Ordering::Release);
        send_wakeup(&tx, &pending);

        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn contrast_ratio_extremes() {
        let black = RgbColor::new(0, 0, 0);
        let white = RgbColor::new(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.01);
    }

    #[test]
    fn minimum_contrast_fixes_dark_on_dark() {
        // The lazygit case: Harbor's dark green text on its indigo selection
        // bar (~1.2:1) must be raised to at least the configured ratio.
        let green = RgbColor::new(0x09, 0x5c, 0x34);
        let indigo = RgbColor::new(0x39, 0x59, 0xa6);
        let adjusted = apply_minimum_contrast(green, indigo, 3.0);
        assert!(contrast_ratio(adjusted, indigo) >= 3.0);
    }

    #[test]
    fn minimum_contrast_preserves_compliant_and_hidden_text() {
        let ink = RgbColor::new(0x22, 0x29, 0x35);
        let cream = RgbColor::new(0xf8, 0xfa, 0xfd);
        // Already compliant — untouched.
        assert_eq!(apply_minimum_contrast(ink, cream, 4.5), ink);
        // fg == bg is intentional hiding — untouched.
        assert_eq!(apply_minimum_contrast(cream, cream, 4.5), cream);
        // Ratio 1.0 disables the feature.
        let red = RgbColor::new(200, 60, 60);
        assert_eq!(apply_minimum_contrast(red, cream, 1.0), red);
    }

    #[test]
    fn minimum_contrast_preserves_hue_in_oklch() {
        // Low-contrast saturated green on dark indigo: stepping OKLCH lightness
        // raises contrast cleanly while keeping the perceptual hue within a
        // small angle (no muddy gray/brown shift).
        let green = RgbColor::new(0x09, 0x5c, 0x34);
        let indigo = RgbColor::new(0x39, 0x59, 0xa6);
        let adjusted = apply_minimum_contrast(green, indigo, 4.5);
        assert!(contrast_ratio(adjusted, indigo) >= 4.5);
        let before = super::Oklch::from_rgb(green);
        let after = super::Oklch::from_rgb(adjusted);
        let mut hue_diff = (before.h - after.h).abs();
        if hue_diff > std::f64::consts::PI {
            hue_diff = 2.0 * std::f64::consts::PI - hue_diff;
        }
        assert!(
            hue_diff < 0.08,
            "expected OKLCH hue preserved, got diff {hue_diff} rad ({green:?} -> {adjusted:?})"
        );
        assert!(after.c > 0.05, "expected chroma preserved, got {}", after.c);

        // Light background: low-contrast yellow text darkens in OKLCH while
        // keeping its hue.
        let yellow = RgbColor::new(0xe8, 0xd4, 0x4d);
        let paper = RgbColor::new(0xf8, 0xfa, 0xfd);
        let darkened = apply_minimum_contrast(yellow, paper, 4.5);
        assert!(contrast_ratio(darkened, paper) >= 4.5);
        let before_y = super::Oklch::from_rgb(yellow);
        let after_y = super::Oklch::from_rgb(darkened);
        let mut hue_diff_y = (before_y.h - after_y.h).abs();
        if hue_diff_y > std::f64::consts::PI {
            hue_diff_y = 2.0 * std::f64::consts::PI - hue_diff_y;
        }
        assert!(
            hue_diff_y < 0.08,
            "expected OKLCH hue preserved on light bg, got diff {hue_diff_y} rad ({yellow:?} -> {darkened:?})"
        );
    }

    #[test]
    fn osc12_cursor_query_replies_with_cursor_color() {
        use alacritty_terminal::vte::ansi::Processor;

        let cursor = RgbColor::new(0x7a, 0xa2, 0xf7);
        let foreground = RgbColor::new(0xc0, 0xca, 0xf5);
        let config = TerminalConfig {
            colors: TerminalColors {
                foreground,
                cursor,
                ..TerminalColors::default()
            },
            ..TerminalConfig::default()
        };
        let colors = ConfiguredColors::from_config(&config);
        assert_eq!(colors.palette[NamedColor::Cursor as usize], cursor);
        assert_ne!(colors.palette[NamedColor::Cursor as usize], foreground);

        let (tx, _rx) = test_sink();
        let (replies, replied) = test_replies();
        let proxy = EventProxy {
            event_tx: tx,
            replies,
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new(colors.palette)),
        };
        let mut term = term_with_scrollback(100, 20, 5, proxy);
        let mut processor: Processor = Processor::new();

        // OSC 12;? queries the cursor color; alacritty replies with 16-bit
        // per-channel hex (each byte doubled, e.g. 0x7a -> 7a7a).
        processor.advance(&mut term, b"\x1b]12;?\x07");

        let expected = format!(
            "\x1b]12;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x07",
            cursor.r, cursor.g, cursor.b
        );
        assert_eq!(replied(), [expected]);
    }

    #[test]
    fn color_request_replies_with_configured_palette() {
        let config = TerminalConfig::default();
        let colors = ConfiguredColors::from_config(&config);
        let (tx, _rx) = test_sink();
        let (replies, replied) = test_replies();
        let proxy = EventProxy {
            event_tx: tx,
            replies,
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new(colors.palette)),
        };

        // OSC 11 (background) arrives as a request for NamedColor::Background.
        let index = NamedColor::Background as usize;
        proxy.send_event(AlacEvent::ColorRequest(
            index,
            Arc::new(|rgb| format!("11;rgb:{:02x}/{:02x}/{:02x}", rgb.r, rgb.g, rgb.b)),
        ));

        let bg = config.colors.background;
        assert_eq!(
            replied(),
            [format!("11;rgb:{:02x}/{:02x}/{:02x}", bg.r, bg.g, bg.b)]
        );
    }

    #[test]
    fn configured_colors_dims_bright_palette_without_overflow() {
        let config = TerminalConfig {
            colors: TerminalColors {
                foreground: RgbColor::new(255, 255, 255),
                background: RgbColor::new(0, 0, 0),
                cursor: RgbColor::new(255, 255, 255),
                palette: [RgbColor::new(255, 240, 224); 16],
                is_light: None,
            },
            ..TerminalConfig::default()
        };

        let colors = ConfiguredColors::from_config(&config);

        let dim_red = alacritty_terminal::vte::ansi::NamedColor::DimBlack as usize + 1;
        assert_eq!(colors.palette[dim_red].r, 191);
        assert_eq!(colors.palette[dim_red].g, 180);
        assert_eq!(colors.palette[dim_red].b, 168);
    }

    #[test]
    fn kitty_keyboard_flags_reach_the_mode() {
        use super::convert_mode;
        use crate::grid::TerminalMode;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::Term;
        use alacritty_terminal::vte::ansi::Processor;

        let size = TermSize {
            columns: 20,
            screen_lines: 5,
        };
        let config = TerminalConfig::default().to_alacritty_config();
        let mut term = Term::new(config, &size, VoidListener);
        let mut processor: Processor = Processor::new();

        // Push disambiguate + report all keys (1 | 8).
        processor.advance(&mut term, b"\x1b[>9u");
        let mode = convert_mode(*term.mode());
        assert!(mode.contains(TerminalMode::KITTY_DISAMBIGUATE));
        assert!(mode.contains(TerminalMode::KITTY_ALL_KEYS));
        assert!(!mode.contains(TerminalMode::KITTY_EVENT_TYPES));
        assert_eq!(mode.bits() >> 11, 9, "flags keep the protocol's bit order");

        // Pop: back to legacy keys.
        processor.advance(&mut term, b"\x1b[<u");
        assert_eq!(convert_mode(*term.mode()).bits() >> 11, 0);
    }

    #[test]
    fn block_rows_follow_text_when_a_resize_rewraps_it() {
        use super::resize_term;
        use crate::blocks::CommandBlockTracker;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        use std::sync::Mutex;

        let size = |columns| TermSize {
            columns,
            screen_lines: 10,
        };
        let mut term = Term::new(Config::default(), &size(20), VoidListener);
        let mut processor: Processor = Processor::new();
        // Row 0 the prompt, rows 1-2 one long line wrapped, row 3 the next prompt.
        processor.advance(&mut term, b"$ long\r\n");
        processor.advance(&mut term, "a".repeat(30).as_bytes());
        processor.advance(&mut term, b"\r\n$ next");

        let blocks = Mutex::new(CommandBlockTracker::new());
        {
            let mut blocks = blocks.lock().unwrap();
            blocks.prompt_marked(0);
            blocks.command_started(Some(1));
            blocks.command_ended(0, Some(3));
            blocks.prompt_marked(3);
        }
        let rows = |blocks: &Mutex<CommandBlockTracker>| {
            let blocks = blocks.lock().unwrap();
            let block = blocks.iter_blocks().next().unwrap().clone();
            (
                block.prompt_row,
                block.output_row,
                block.end_row,
                blocks.pending_prompt_row(),
            )
        };

        // Narrower: the long line takes three rows, pushing the prompt down.
        resize_term(&mut term, &blocks, &test_images(), size(10), 10_000);
        assert_eq!(rows(&blocks), (Some(0), Some(1), Some(4), Some(4)));

        // Wider: it fits on one row, pulling the prompt up.
        resize_term(&mut term, &blocks, &test_images(), size(40), 10_000);
        assert_eq!(rows(&blocks), (Some(0), Some(1), Some(2), Some(2)));
    }

    #[test]
    fn block_rows_follow_text_in_the_scrollback_too() {
        use super::{absolute_cursor_row, resize_term};
        use crate::blocks::CommandBlockTracker;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        use std::sync::Mutex;

        let size = |columns| TermSize {
            columns,
            screen_lines: 4,
        };
        let mut term = Term::new(Config::default(), &size(20), VoidListener);
        let mut processor: Processor = Processor::new();
        for i in 0..6 {
            processor.advance(&mut term, format!("line {i}\r\n").as_bytes());
        }
        processor.advance(&mut term, "b".repeat(50).as_bytes());
        processor.advance(&mut term, b"\r\nout\r\n");
        let blocks = Mutex::new(CommandBlockTracker::new());
        blocks
            .lock()
            .unwrap()
            .prompt_marked(absolute_cursor_row(&term, 0));
        // Rows 0-5 the short lines, 6-8 the long one, 9 "out", 10 the prompt —
        // most of it scrolled into history on a four-line screen.
        assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(10));

        resize_term(&mut term, &blocks, &test_images(), size(10), 10_000);
        // The long line now takes five rows.
        assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(12));
        resize_term(&mut term, &blocks, &test_images(), size(80), 10_000);
        assert_eq!(blocks.lock().unwrap().pending_prompt_row(), Some(8));
    }

    #[test]
    fn collect_term_damage_reports_written_rows_and_resets() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let size = TermSize {
            columns: 20,
            screen_lines: 5,
        };
        let mut term = Term::new(Config::default(), &size, VoidListener);

        // A fresh term starts fully damaged.
        assert!(collect_term_damage(&mut term).is_none());

        // After a reset, plain output damages only the written row (plus the
        // cursor row, which is the same here).
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, b"hello");
        let rows = collect_term_damage(&mut term).expect("expected partial damage");
        assert!(rows.contains(&0), "row 0 should be damaged, got {rows:?}");
        assert!(rows.iter().all(|&r| r < 5));

        // Damage was reset: with no changes, only the cursor row reports.
        let rows = collect_term_damage(&mut term).expect("expected partial damage");
        assert!(rows.iter().all(|&r| r < 5));
    }

    /// A term with the scrollback Impulse configures: `max` lines plus the
    /// headroom it trims back.
    fn term_with_scrollback<T: EventListener>(
        max: usize,
        columns: usize,
        screen_lines: usize,
        listener: T,
    ) -> alacritty_terminal::term::Term<T> {
        let mut config = TerminalConfig::default().to_alacritty_config();
        config.scrolling_history = max + super::SCROLLBACK_HEADROOM;
        let size = TermSize {
            columns,
            screen_lines,
        };
        alacritty_terminal::term::Term::new(config, &size, listener)
    }

    #[test]
    fn rows_move_when_the_scrollback_is_cleared_or_the_screen_changes() {
        use super::{GridChanges, OutputPipeline};
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use alacritty_terminal::event::VoidListener;
        use std::sync::Mutex;

        let mut term = term_with_scrollback(50, 20, 5, VoidListener);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let (sink, _rx) = test_sink();
        let changes = Arc::new(GridChanges::default());
        let mut pipeline =
            OutputPipeline::new(None, 50, test_replies().0).with_changes(Arc::clone(&changes));
        let mut moved = |bytes: &[u8]| {
            let before = changes.rows(&term, &blocks);
            let context = CommandHistoryContext::default();
            pipeline.process(&mut term, bytes, &blocks, &history, &context, &sink);
            let after = changes.rows(&term, &blocks);
            (after.epoch != before.epoch, after.screen - before.screen)
        };
        // Output scrolls them, past the scrollback's end too, and no more.
        assert_eq!(moved(&b"line\r\n".repeat(44)), (false, 40));
        assert_eq!(moved(&b"line\r\n".repeat(3000)), (false, 3000));
        assert_eq!(moved(b"\x1b[2Ktext\x1b[H"), (false, 0));
        assert!(moved(b"\x1b[3J").0);
        assert!(moved(b"\x1b[?1049h").0);
        assert!(!moved(b"text").0);
        assert!(moved(b"\x1b[?1049l").0);
    }

    /// The text of a grid line (0 is the top of the screen, negative lines
    /// are scrollback), without trailing blanks.
    fn test_images() -> std::sync::Mutex<crate::graphics::ImageStore> {
        std::sync::Mutex::new(crate::graphics::ImageStore::new(Arc::new(|| {})))
    }

    #[test]
    fn graphics_commands_place_images_and_answer() {
        use super::OutputPipeline;
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use alacritty_terminal::grid::Dimensions;
        use base64::Engine as _;
        use std::sync::Mutex;

        let (sink, _rx) = test_sink();
        let (replies, replied) = test_replies();
        let proxy = EventProxy {
            event_tx: sink.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
        };
        let mut term = term_with_scrollback(100, 20, 5, proxy);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let context = CommandHistoryContext::default();
        let mut pipeline = OutputPipeline::new(None, 100, replies);
        pipeline
            .cell_pixels
            .store(super::pack_cell(10, 20), Ordering::Relaxed);
        let images = Arc::clone(&pipeline.images);
        let enabled = Arc::clone(&pipeline.images_enabled);
        let mut process = |term: &mut _, bytes: &[u8]| {
            pipeline.process(term, bytes, &blocks, &history, &context, &sink)
        };
        // 25×30 pixels in 10×20 cells: 3 columns, 2 rows, placed after
        // "ab"; the cursor goes to the right of its last row.
        let data = base64::engine::general_purpose::STANDARD.encode(vec![9u8; 25 * 30 * 3]);
        let command = format!("ab\x1b_Ga=T,f=24,s=25,v=30,i=1;{data}\x1b\\cd");
        process(&mut term, command.as_bytes());
        assert_eq!(replied(), ["\x1b_Gi=1;OK\x1b\\"]);
        assert_eq!(row_text(&term, 1), "     cd");
        let layer = |term: &alacritty_terminal::term::Term<_>| {
            let images = images.lock().unwrap();
            let top = images.row_base() + term.grid().history_size() as i64;
            images.layer(false, top, 0, 5)
        };
        let placed = layer(&term).placements;
        assert_eq!((placed.len(), placed[0].row, placed[0].col), (1, 0, 2));

        // Scrolled up a line by output, it moves with its text.
        process(&mut term, b"\r\n\r\n\r\n\r\n");
        assert_eq!(layer(&term).placements[0].row, -1);

        // The cell size, for programs that ask.
        process(&mut term, b"\x1b[16t");
        assert_eq!(replied(), ["\x1b[6;20;10t"]);

        // Erasing the screen takes the image with it.
        process(&mut term, b"\x1b[2J");
        assert!(layer(&term).placements.is_empty());

        // Turned off: a query is refused and nothing is stored.
        enabled.store(false, Ordering::Relaxed);
        process(&mut term, b"\x1b_Ga=q,i=5,s=1,v=1,f=24;AAAA\x1b\\");
        process(&mut term, b"\x1b_Ga=T,i=6,s=1,v=1,f=24;AAAA\x1b\\");
        assert_eq!(replied(), ["\x1b_Gi=5;EINVAL:images are turned off\x1b\\"]);
        assert!(images.lock().unwrap().image(6).is_none());
    }

    #[test]
    fn device_attributes_are_answered_once() {
        use super::OutputPipeline;
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use std::sync::Mutex;

        let (sink, _rx) = test_sink();
        let (replies, replied) = test_replies();
        let proxy = EventProxy {
            event_tx: sink.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
        };
        let mut term = term_with_scrollback(100, 20, 5, proxy);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let context = CommandHistoryContext::default();
        let mut pipeline = OutputPipeline::new(None, 100, replies);
        pipeline.process(
            &mut term,
            b"x\x1b[cy\x1b[>c",
            &blocks,
            &history,
            &context,
            &sink,
        );
        let replies = replied();
        // Impulse's answer to the primary request; alacritty's own to the
        // secondary one.
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0], super::DEVICE_ATTRIBUTES);
        assert!(replies[1].starts_with("\x1b[>"), "{replies:?}");
        assert_eq!(row_text(&term, 0), "xy");
    }

    #[test]
    fn color_scheme_mode_2031_queries_reset_and_live_notifications() {
        use super::{
            GridChanges, OutputPipeline, ReaderState, ShellProcess, TerminalBackend, TerminalSearch,
        };
        use crate::blocks::CommandBlockTracker;
        use crate::graphics::ImageStore;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use alacritty_terminal::sync::FairMutex;
        use std::sync::atomic::{AtomicU32, AtomicU64};
        use std::sync::Mutex;

        let dark_config = TerminalConfig {
            colors: TerminalColors {
                background: RgbColor::new(31, 31, 40),
                is_light: Some(false),
                ..TerminalColors::default()
            },
            ..TerminalConfig::default()
        };
        let dark_config_2 = TerminalConfig {
            colors: TerminalColors {
                background: RgbColor::new(20, 22, 28),
                is_light: Some(false),
                ..TerminalColors::default()
            },
            ..TerminalConfig::default()
        };
        let light_config = TerminalConfig {
            colors: TerminalColors {
                background: RgbColor::new(245, 245, 245),
                is_light: Some(true),
                ..TerminalColors::default()
            },
            ..TerminalConfig::default()
        };
        let light_config_2 = TerminalConfig {
            colors: TerminalColors {
                background: RgbColor::new(250, 248, 240),
                is_light: Some(true),
                ..TerminalColors::default()
            },
            ..TerminalConfig::default()
        };

        let (sink, event_rx) = test_sink();
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let replies = Replies(cmd_tx.clone());
        let replied = || -> Vec<String> {
            cmd_rx
                .try_iter()
                .filter_map(|msg| match msg {
                    BackendMsg::Reply(bytes) => Some(String::from_utf8(bytes).unwrap()),
                    _ => None,
                })
                .collect()
        };

        let colors = ConfiguredColors::from_config(&dark_config);
        let query_colors = Arc::new(RwLock::new(colors.palette));
        let wakeup_pending = Arc::new(AtomicBool::new(false));
        let proxy = EventProxy {
            event_tx: sink.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::clone(&wakeup_pending),
            query_colors: Arc::clone(&query_colors),
        };
        let term = Arc::new(FairMutex::new(term_with_scrollback(100, 20, 5, proxy)));
        let blocks = Arc::new(Mutex::new(CommandBlockTracker::new()));
        let history = Arc::new(Mutex::new(CommandHistoryStore::new()));
        let images = Arc::new(Mutex::new(ImageStore::new(Arc::new(|| {}))));
        let images_enabled = Arc::new(AtomicBool::new(true));
        let cell_pixels = Arc::new(AtomicU32::new(super::pack_cell(8, 16)));
        let color_scheme_reporting = Arc::new(AtomicBool::new(false));
        let is_light = Arc::new(AtomicBool::new(dark_config.colors.is_light()));

        let mut backend = TerminalBackend {
            term: Arc::clone(&term),
            cmd_tx,
            poller: None,
            event_rx,
            read_thread: Mutex::new(None),
            reader_state: ReaderState::default(),
            cols: 20,
            rows: 5,
            cell_width: 8,
            cell_height: 16,
            colors,
            query_colors,
            shell: Arc::new(ShellProcess::new()),
            search: Mutex::new(TerminalSearch::new()),
            blocks: Arc::clone(&blocks),
            history: Arc::clone(&history),
            wakeup_pending,
            password_input: Arc::new(AtomicBool::new(false)),
            force_full_damage: AtomicBool::new(true),
            extra_row: AtomicBool::new(false),
            changes: Arc::new(GridChanges::default()),
            damage_version: AtomicU64::new(0),
            notifier: Arc::clone(&sink.notifier),
            images,
            images_enabled,
            cell_pixels,
            color_scheme_reporting: Arc::clone(&color_scheme_reporting),
            is_light: Arc::clone(&is_light),
        };

        let context = CommandHistoryContext::default();
        let mut pipeline = OutputPipeline::new(None, 100, replies)
            .with_color_scheme(color_scheme_reporting, is_light);
        let mut process = |bytes: &[u8]| {
            let mut guard = term.lock();
            pipeline.process(&mut guard, bytes, &blocks, &history, &context, &sink);
        };

        // Mode 2031 off: DSR 996 still replies (dark), DECRQM replies reset (2)
        // with no double-reply from alacritty, and surrounding text renders.
        process(b"a\x1b[?996nb\x1b[?2031$pc");
        assert_eq!(replied(), ["\x1b[?997;1n", "\x1b[?2031;2$y"]);
        assert_eq!(row_text(&term.lock(), 0), "abc");

        // Mode 2031 off: polarity changes do NOT emit live notifications,
        // though DSR 996 reflects the updated polarity.
        backend.set_colors(&light_config);
        assert!(replied().is_empty());
        process(b"\x1b[?996n");
        assert_eq!(replied(), ["\x1b[?997;2n"]);

        // Enable Mode 2031 (combined with alt-screen 1049): DECRQM now replies set (1).
        process(b"\x1b[?1049;2031h\x1b[?2031$p\x1b[?996n");
        assert_eq!(replied(), ["\x1b[?2031;1$y", "\x1b[?997;2n"]);

        // Same polarity (light -> different light): NO notification.
        backend.set_colors(&light_config_2);
        assert!(replied().is_empty());

        // Polarity flip light -> dark: emits dark notification.
        backend.set_colors(&dark_config);
        assert_eq!(replied(), ["\x1b[?997;1n"]);

        // Same polarity (dark -> different dark): NO notification.
        backend.set_colors(&dark_config_2);
        assert!(replied().is_empty());

        // Polarity flip dark -> light: emits light notification.
        backend.set_colors(&light_config);
        assert_eq!(replied(), ["\x1b[?997;2n"]);

        // ESC c (FullReset) disables Mode 2031: DECRQM replies 2 and flips don't emit.
        process(b"\x1bc\x1b[?2031$p");
        assert_eq!(replied(), ["\x1b[?2031;2$y"]);
        backend.set_colors(&dark_config);
        assert!(replied().is_empty());

        // Re-enable and explicitly disable with CSI ? 2031 l.
        process(b"\x1b[?2031h");
        backend.set_colors(&light_config);
        assert_eq!(replied(), ["\x1b[?997;2n"]);
        process(b"\x1b[?2031l\x1b[?2031$p");
        assert_eq!(replied(), ["\x1b[?2031;2$y"]);
        backend.set_colors(&dark_config);
        assert!(replied().is_empty());
    }

    #[test]
    fn images_leave_with_the_alternate_screen() {
        use super::OutputPipeline;
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use std::sync::Mutex;

        let (sink, _rx) = test_sink();
        let (replies, _replied) = test_replies();
        let proxy = EventProxy {
            event_tx: sink.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
        };
        let mut term = term_with_scrollback(100, 20, 5, proxy);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let context = CommandHistoryContext::default();
        let mut pipeline = OutputPipeline::new(None, 100, replies);
        let images = Arc::clone(&pipeline.images);
        let mut process = |term: &mut _, bytes: &[u8]| {
            pipeline.process(term, bytes, &blocks, &history, &context, &sink)
        };
        process(
            &mut term,
            b"\x1b_Ga=T,f=24,s=1,v=1,i=1,q=2;AAAA\x1b\\\x1b[?1049h\x1b_Ga=p,i=1,q=2\x1b\\",
        );
        assert!(images.lock().unwrap().has_placements(true));
        process(&mut term, b"\x1b[?1049l");
        let images = images.lock().unwrap();
        assert!(!images.has_placements(true));
        assert!(images.has_placements(false));
    }

    fn row_text<T>(term: &alacritty_terminal::term::Term<T>, line: i64) -> String {
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::index::{Column, Line};
        let row = &term.grid()[Line(line as i32)];
        let text: String = (0..term.grid().columns())
            .map(|column| row[Column(column)].c)
            .collect();
        text.trim_end().to_string()
    }

    #[test]
    fn block_rows_stay_on_their_text_once_the_scrollback_is_full() {
        use super::OutputPipeline;
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use std::sync::Mutex;

        let max = 20;
        let mut session = Vec::new();
        for i in 0..40 {
            session.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        session.extend_from_slice(b"\x1b]133;A\x07$ build\r\n\x1b]133;C\x07");
        // One line, ten rows on a 20-column screen: counting newlines took it
        // for one, so every block row above it drifted.
        session.extend(std::iter::repeat_n(b'x', 200));
        session.extend_from_slice(b"\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");

        // All in one read (marks after evictions in the same read), and in
        // reads that split everything.
        for read_size in [session.len(), 7] {
            let mut term = term_with_scrollback(max, 20, 5, VoidListener);
            let blocks = Mutex::new(CommandBlockTracker::new());
            let history = Mutex::new(CommandHistoryStore::new());
            let context = CommandHistoryContext::default();
            let (sink, _rx) = test_sink();
            let mut pipeline = OutputPipeline::new(None, max, test_replies().0);
            for read in session.chunks(read_size) {
                pipeline.process(&mut term, read, &blocks, &history, &context, &sink);
            }

            assert_eq!(term.grid().history_size(), max);
            let blocks = blocks.lock().unwrap();
            let line = |abs: i64| abs - blocks.row_base() - max as i64;
            let block = blocks.iter_blocks().next().unwrap();
            assert_eq!(row_text(&term, line(block.prompt_row.unwrap())), "$ build");
            assert_eq!(
                row_text(&term, line(block.output_row.unwrap())),
                "x".repeat(20)
            );
            assert_eq!(row_text(&term, line(block.end_row.unwrap())), "$");
            assert_eq!(
                row_text(&term, line(blocks.pending_prompt_row().unwrap())),
                "$"
            );
        }
    }

    #[test]
    fn an_oversized_osc_never_reaches_the_terminal() {
        use super::OutputPipeline;
        use crate::blocks::CommandBlockTracker;
        use crate::history::{CommandHistoryContext, CommandHistoryStore};
        use crate::osc_scanner::{MAX_CLIPBOARD_OSC_LEN, MAX_TITLE_OSC_LEN};
        use std::sync::Mutex;

        let (sink, rx) = test_sink();
        let (replies, _replied) = test_replies();
        let proxy = EventProxy {
            event_tx: sink.clone(),
            replies: replies.clone(),
            wakeup_pending: Arc::new(AtomicBool::new(false)),
            query_colors: Arc::new(RwLock::new([RgbColor::new(0, 0, 0); 269])),
        };
        let mut term = term_with_scrollback(100, 20, 5, proxy);
        let blocks = Mutex::new(CommandBlockTracker::new());
        let history = Mutex::new(CommandHistoryStore::new());
        let context = CommandHistoryContext::default();
        let mut pipeline = OutputPipeline::new(None, 100, replies);
        let mut process = |term: &mut _, bytes: &[u8]| {
            pipeline.process(term, bytes, &blocks, &history, &context, &sink)
        };

        // A title past its limit, then text.
        let mut title = b"\x1b]2;".to_vec();
        title.extend(std::iter::repeat_n(b'T', MAX_TITLE_OSC_LEN + 1));
        title.extend_from_slice(b"\x07ok");
        process(&mut term, &title);
        // A clipboard write past its limit, over many reads, ended by ST.
        let mut clipboard = b"\x1b]52;c;".to_vec();
        clipboard.extend(std::iter::repeat_n(b'A', MAX_CLIPBOARD_OSC_LEN + 8));
        clipboard.extend_from_slice(b"\x1b\\!");
        for read in clipboard.chunks(0x10000) {
            process(&mut term, read);
        }
        // Within their limits they still work.
        process(&mut term, b"\x1b]2;fine\x07\x1b]52;c;aGk=\x07");

        let events: Vec<String> = rx
            .try_iter()
            .filter(|event| !matches!(event, TerminalEvent::Wakeup))
            .map(|event| format!("{event:?}"))
            .collect();
        assert_eq!(
            events,
            [r#"TitleChanged("fine")"#, r#"ClipboardStore("hi")"#],
            "no bell from the dropped OSC's BEL either"
        );
        // What follows each dropped OSC is text again.
        assert_eq!(row_text(&term, 0), "ok!");
    }

    fn summary(id: u64, command: Option<&str>) -> crate::blocks::TerminalCommandBlockSummary {
        crate::blocks::TerminalCommandBlockSummary {
            id: crate::blocks::TerminalBlockId(id),
            command: command.map(str::to_string),
            cwd: None,
            started_at_ms: 0,
            ended_at_ms: None,
            exit_code: None,
            output_start_line: 0,
            output_end_line: None,
            has_output: false,
        }
    }

    fn status(key: &str, value: &str) -> TerminalEvent {
        TerminalEvent::SessionStatus([(key.to_string(), value.to_string())].into_iter().collect())
    }

    fn debug(events: &[TerminalEvent]) -> Vec<String> {
        events.iter().map(|event| format!("{event:?}")).collect()
    }

    #[test]
    fn a_poll_passes_one_bell_and_the_latest_state() {
        use super::coalesce_events;
        use TerminalEvent as E;

        let events = vec![
            E::Bell,
            E::TitleChanged("a".into()),
            E::CwdChanged("/a".into()),
            E::Bell,
            status("status", "Working"),
            E::ResetTitle,
            E::PromptStart,
            E::TitleChanged("b".into()),
            status("detail", "x"),
            E::CwdChanged("/b".into()),
            status("status", "Done"),
            E::Bell,
            E::ClipboardLoad,
            E::ClipboardLoad,
        ];
        assert_eq!(
            debug(&coalesce_events(events)),
            [
                "Bell",
                "PromptStart",
                r#"TitleChanged("b")"#,
                r#"CwdChanged("/b")"#,
                "ClipboardLoad",
                r#"SessionStatus({"detail": "x", "status": "Done"})"#,
            ]
        );
    }

    #[test]
    fn session_status_is_not_merged_across_a_command_ending() {
        use super::coalesce_events;
        use TerminalEvent as E;

        // The status set before the command ended is cleared by its end; the
        // one set after stands alone.
        let events = vec![
            status("status", "Working"),
            status("detail", "x"),
            E::CommandBlockEnded(summary(1, Some("claude"))),
            status("indicator", "#ffa500"),
        ];
        assert_eq!(
            debug(&coalesce_events(events)),
            [
                r#"SessionStatus({"detail": "x", "status": "Working"})"#,
                r#"CommandBlockEnded(TerminalCommandBlockSummary { id: TerminalBlockId(1), command: Some("claude"), cwd: None, started_at_ms: 0, ended_at_ms: None, exit_code: None, output_start_line: 0, output_end_line: None, has_output: false })"#,
                r##"SessionStatus({"indicator": "#ffa500"})"##,
            ]
        );
    }

    #[test]
    fn a_poll_passes_the_newest_alerts() {
        use super::{coalesce_events, MAX_ALERTS_PER_POLL};
        use TerminalEvent as E;

        let notification = |i: usize| E::Notification {
            title: "t".into(),
            body: i.to_string(),
        };
        let mut events: Vec<E> = (0..20).map(notification).collect();
        events.extend((0..10).map(|_| E::AttentionRequest("yes".into())));
        events.push(E::AttentionRequest("no".into()));
        let kept = coalesce_events(events);
        let bodies: Vec<&str> = kept
            .iter()
            .filter_map(|event| match event {
                E::Notification { body, .. } => Some(body.as_str()),
                _ => None,
            })
            .collect();
        let newest: Vec<String> = (20 - MAX_ALERTS_PER_POLL..20)
            .map(|i| i.to_string())
            .collect();
        assert_eq!(bodies, newest);
        let attention: Vec<&str> = kept
            .iter()
            .filter_map(|event| match event {
                E::AttentionRequest(value) => Some(value.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(attention.len(), MAX_ALERTS_PER_POLL);
        assert_eq!(attention.last(), Some(&"no"));

        // Nothing carries over between polls: a prompt a second all arrive.
        for _ in 0..5 {
            assert_eq!(coalesce_events(vec![notification(0)]).len(), 1);
        }
    }

    #[test]
    fn a_flood_of_anonymous_blocks_passes_only_the_newest_whole() {
        use super::{coalesce_events, MAX_ANONYMOUS_BLOCKS_PER_POLL};
        use TerminalEvent as E;

        let cycle = |events: &mut Vec<E>, id: u64, command: Option<&str>| {
            events.push(E::PromptStart);
            events.push(E::CommandBlockStarted(summary(id, command)));
            events.push(E::CommandStart);
            events.push(E::CommandBlockEnded(summary(id, command)));
            events.push(E::CommandEnd(0));
        };
        // Marks printed by output: blocks with no command text.
        let mut events = Vec::new();
        for id in 0..1000 {
            cycle(&mut events, id, None);
            if id == 500 {
                cycle(&mut events, 5000, Some("make"));
            }
        }
        let kept = coalesce_events(events);
        let block_ids = |kind: fn(&E) -> Option<u64>| kept.iter().filter_map(kind).collect();
        let started: Vec<u64> = block_ids(|e| match e {
            E::CommandBlockStarted(block) => Some(block.id.0),
            _ => None,
        });
        let ended: Vec<u64> = block_ids(|e| match e {
            E::CommandBlockEnded(block) => Some(block.id.0),
            _ => None,
        });
        // The block with a command always gets through; each anonymous one
        // either whole or not at all.
        let anonymous = MAX_ANONYMOUS_BLOCKS_PER_POLL as u64;
        let expected: Vec<u64> = std::iter::once(5000)
            .chain(1000 - anonymous..1000)
            .collect();
        assert_eq!(started, expected);
        assert_eq!(ended, expected);
        // A dropped block's marks go with it, and the prompts between them
        // become one.
        let marks = |kind: fn(&E) -> bool| kept.iter().filter(|e| kind(e)).count();
        assert_eq!(marks(|e| matches!(e, E::CommandStart)), expected.len());
        assert_eq!(marks(|e| matches!(e, E::CommandEnd(_))), expected.len());
        assert_eq!(
            debug(&kept[..3]),
            debug(&[
                E::PromptStart,
                E::CommandBlockStarted(summary(5000, Some("make"))),
                E::CommandStart
            ])
        );
        assert!(matches!(kept.last(), Some(E::CommandEnd(0))));

        // A pasted script's commands all get through, however many.
        let mut events = Vec::new();
        for id in 0..200 {
            cycle(&mut events, id, Some("echo"));
        }
        assert_eq!(coalesce_events(events).len(), 1000);
    }

    #[test]
    fn luminance_comes_out_as_it_did_before_the_table() {
        use super::relative_luminance;
        // The formula as it was computed per cell.
        fn reference(c: RgbColor) -> f32 {
            fn channel(v: u8) -> f32 {
                let v = v as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            }
            0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
        }
        for v in 0..=255u8 {
            for c in [
                RgbColor::new(v, v, v),
                RgbColor::new(v, 255 - v, v / 2),
                RgbColor::new(0, v, 255),
            ] {
                assert_eq!(relative_luminance(c).to_bits(), reference(c).to_bits());
            }
        }
    }
}
