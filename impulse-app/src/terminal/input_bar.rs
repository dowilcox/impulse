//! The Warp-style input bar under a terminal (the Swift
//! `TerminalContextBarView`, with `TerminalTab`'s input-bar parts and
//! `CompletionPopupView`): a row of context chips (shell, folder, git
//! branch, how the last command ended) above an editor where commands are
//! typed with shell colors. Return runs the command (or sends the line to
//! a command that's running); Up and Down go through history; Tab opens
//! the completion menu (or inserts a lone candidate, or takes the ghost
//! suggestion); Right takes the suggestion, Alt+Right its next word; Escape
//! moves the keyboard to the grid. While the program reads a password the
//! editor masks what's typed.
//!
//! The bar is in the terminal that last had the keyboard; the others keep
//! its space with a quiet stand-in, so moving between split panes never
//! resizes their grids. It hides while a full-screen program, or a running
//! command that asked for raw input, owns the grid (`TerminalView::direct`).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, Anchor, AnyElement, Context, Entity,
    FontWeight, Hsla, MouseButton, Pixels, Role, SharedString, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};
use impulse_kit::completion::engine::{self, CompletionContext};
use impulse_kit::completion::{
    input, shell_completions, CompletionCandidate, CompletionResult, TextSpan,
};
use impulse_kit::shell::integration;
use impulse_kit::shell::quoting;
use impulse_kit::shell::syntax::{self, Verdict};
use impulse_kit::shell::ShellType;

use crate::settings::store::SettingsStore;
use crate::terminal::command_editor::{CommandEditor, CommandEditorEvent, EditorKey};
use crate::terminal::command_history::CommandHistory;
use crate::terminal::view::{format_block_duration, TerminalView, TerminalViewEvent};
use crate::workbench::chrome::{
    abbreviate_home, chrome_button, hsla, icon_button, tooltip, ButtonKind,
};

/// How far the bar is from its top edge to the editor's first line, plus
/// the space under it: padding, the chip row, the gap and the input row's
/// padding and border.
const BAR_CHROME_HEIGHT: f32 = 8.0 + 22.0 + 6.0 + 14.0 + 8.0;
/// Same height when the chip row is collapsed (reclaiming 28px).
const BAR_CHROME_HEIGHT_COMPACT: f32 = 8.0 + 14.0 + 8.0;

/// Workspace-level status shown in the window's status bar, used by
/// `terminal_input_chips = "divergent"` to omit redundant chips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceChipContext {
    pub root: String,
    pub branch: String,
    pub default_shell: String,
    /// Workspace git diff summary: `(changed, added, removed)` when `changed > 0`.
    pub diff: Option<(usize, usize, usize)>,
}

fn normalized_path(path: &str) -> &str {
    if path == "/" {
        "/"
    } else {
        path.trim_end_matches('/')
    }
}

/// Which context chips should be displayed for the given mode and terminal/workspace state.
fn chip_visibility(
    mode: &str,
    shell_name: &str,
    cwd: &str,
    branch: Option<&str>,
    diff: Option<(usize, usize, usize)>,
    ctx: &WorkspaceChipContext,
) -> (bool, bool, bool, bool, bool) {
    match mode {
        "hidden" => (false, false, false, false, false),
        "all" => (true, true, true, true, true),
        // "divergent" (default)
        _ => {
            let show_shell = !ctx.default_shell.is_empty() && shell_name != ctx.default_shell;
            let show_cwd = !cwd.is_empty()
                && (ctx.root.is_empty() || normalized_path(cwd) != normalized_path(&ctx.root));
            let branch = branch.unwrap_or("");
            let show_branch = !branch.is_empty() && branch != ctx.branch;
            let show_diff = diff.is_some() && diff != ctx.diff;
            (show_shell, show_cwd, show_branch, show_diff, true)
        }
    }
}
/// Minimum bar width (px) before the subtle `↵ run` hint hides to keep
/// narrow split terminals uncluttered.
const MIN_RUN_HINT_WIDTH: f32 = 220.0;

/// Right-aligned run hint shown inside the terminal input box when ready to
/// submit, hiding when a command is running, masked, syntax-checking, showing
/// completions or a rejection banner, or in a very narrow pane.
fn run_hint_text(
    running: bool,
    password: bool,
    checking: bool,
    has_completions: bool,
    has_rejection: bool,
    text_lines: usize,
    bar_width: f32,
) -> Option<String> {
    if running
        || password
        || checking
        || has_completions
        || has_rejection
        || (bar_width > 0.0 && bar_width < MIN_RUN_HINT_WIDTH)
    {
        return None;
    }
    if text_lines > 1 {
        Some(format!("{text_lines} lines  \u{21B5} run"))
    } else {
        Some("\u{21B5} run".to_string())
    }
}

/// The editor's tallest, in lines: 30% of the window within these.
const MIN_EDITOR_LINES: usize = 8;
const MAX_EDITOR_LINES: usize = 16;
/// Rows the completion menu shows before scrolling.
const MENU_ROWS: usize = 10;
const MENU_ROW_HEIGHT: f32 = 28.0;
const MENU_WIDTH: f32 = 420.0;

thread_local! {
    /// The terminal that last had the keyboard: the bar lives there.
    static ACTIVE: Cell<Option<gpui_kit::EntityId>> = const { Cell::new(None) };
}

type ShellCache = Arc<Mutex<HashMap<String, (Instant, Vec<CompletionCandidate>)>>>;

/// The bar's state, kept per terminal (its draft is the editor's text).
#[derive(Default)]
pub(crate) struct InputBar {
    /// Index into the recent commands while going through them with Up and
    /// Down; `None` for the live draft.
    history_index: Option<usize>,
    saved_draft: String,
    /// The suggestion is a command from history (taken as it is), not a
    /// completion (already escaped).
    suggestion_from_history: bool,
    suggestion_generation: u64,
    /// Candidates for the token being typed; non-empty while the menu is open.
    completions: Vec<CompletionCandidate>,
    completion_span: Option<TextSpan>,
    /// The typed part of the token's last path segment (shown in bold).
    completion_prefix: String,
    selected: usize,
    completion_generation: u64,
    /// This session's commands and then everything else Impulse has seen.
    history_cache: Option<(u64, u64, Arc<Vec<String>>)>,
    /// Bumped when a command finishes (this session's history changed).
    pub session_revision: u64,
    shell_cache: ShellCache,
    /// The bar's width in the last frame (which chips fit).
    width: Rc<Cell<Pixels>>,
    /// The running command's spinner: its step, whether its timer runs, and
    /// when it was last drawn (the timer stops once it isn't).
    spinner_step: usize,
    spinner_ticking: bool,
    spinner_drawn: Option<Instant>,
    /// The bar's command waits for fish to say it parses, not sent yet
    /// (another Return meanwhile does nothing).
    checking: bool,
    /// fish couldn't parse the command in the bar: its message, over it.
    rejection: Option<Rejection>,
}

/// A command the shell would have kept in its command line unrun
/// (`impulse_kit::shell::syntax`), kept in the bar instead.
pub(crate) struct Rejection {
    command: String,
    message: String,
    /// bash can parse it: offered as Run with bash.
    bash_parses: bool,
    /// What the bar held when the command was put there to show this (a
    /// preview's Run, a start command), given back once it's run or
    /// dismissed. `None`: the command was the bar's own.
    draft: Option<String>,
}

/// The system's monospaced family (SF Mono) as CoreText names it
/// (`NSFont.monospacedSystemFont`'s `familyName`); GPUI finds it by that
/// name as it finds `.SystemUIFont`'s `.AppleSystemUIFont`.
#[cfg(target_os = "macos")]
const SYSTEM_MONO: &str = ".AppleSystemUIFontMonospaced";

/// The bar's monospaced family, its command text's and its chips': SF Mono
/// on macOS, as Swift's bar has it, when GPUI resolves it; else (and on
/// Linux, which has no SF Mono) the terminal's font.
pub(crate) fn mono_family(cx: &gpui_kit::App) -> SharedString {
    #[cfg(target_os = "macos")]
    {
        thread_local! {
            static FOUND: std::cell::OnceCell<bool> = const { std::cell::OnceCell::new() };
        }
        let found = FOUND.with(|found| {
            *found.get_or_init(|| {
                // A family GPUI can't load resolves to a fallback font.
                let text = cx.text_system();
                let id = text.resolve_font(&gpui_kit::font(SYSTEM_MONO));
                text.get_font_for_id(id)
                    .is_some_and(|font| font.family.as_ref() == SYSTEM_MONO)
            })
        });
        if found {
            return SharedString::new_static(SYSTEM_MONO);
        }
    }
    crate::settings::fonts::family(&SettingsStore::get(cx).terminal_font_family)
}

/// The bar's command text: its font, a point smaller than the terminal's
/// (Swift's `inputFontSize`), and its line height as AppKit's
/// `defaultLineHeight` gives it (ascent, descent and leading, rounded up).
fn input_font(window: &Window, cx: &gpui_kit::App) -> (gpui_kit::Font, Pixels, Pixels) {
    let font = gpui_kit::font(mono_family(cx));
    let size = px((SettingsStore::get(cx).terminal_font_size - 1).max(6) as f32);
    let line_height = crate::terminal::view::font_line_height(&font, size, window);
    (font, size, line_height)
}

impl TerminalView {
    /// The bar is on and no program owns the grid.
    pub(crate) fn bar_shown(&self, cx: &gpui_kit::App) -> bool {
        SettingsStore::get(cx).terminal_context_bar && !self.direct && !self.no_bar
    }

    /// The bar is in this terminal (rather than its stand-in).
    pub(crate) fn has_live_bar(&self) -> bool {
        ACTIVE.with(|a| a.get()) == Some(self.entity_id)
    }

    pub(crate) fn note_active(&self) {
        ACTIVE.with(|a| a.set(Some(self.entity_id)));
    }

    /// Whether the chip row needs its own line above the input box.
    pub(crate) fn has_chip_row(&self, cx: &mut gpui_kit::App) -> bool {
        let mode = SettingsStore::get(cx).terminal_input_chips.clone();
        if mode == "all" {
            return true;
        }
        if mode == "hidden" {
            return false;
        }
        let diff = (!self.cwd.is_empty())
            .then(|| {
                crate::git::repository_state::RepositoryStore::summary(
                    std::path::Path::new(&self.cwd),
                    cx,
                )
            })
            .flatten()
            .filter(|r| r.changed > 0)
            .map(|r| (r.changed, r.added, r.removed));
        let (show_shell, show_cwd, show_branch, show_diff, show_exit) = chip_visibility(
            &mode,
            &self.shell_name,
            &self.cwd,
            self.branch.as_deref(),
            diff,
            &self.workspace_context,
        );
        let has_exit = show_exit && !self.command_running && self.last_exit.is_some();
        show_shell || show_cwd || show_branch || show_diff || has_exit
    }

    /// The bar's height with one line of text, so stand-ins match it.
    pub(crate) fn bar_height(&self, window: &mut Window, cx: &mut gpui_kit::App) -> Pixels {
        // A stand-in's editor isn't drawn: it takes the bar's font here,
        // so its line is the bar's.
        let (font, font_size, line_height) = input_font(window, cx);
        self.editor.update(cx, |editor, _| {
            editor.font = font;
            editor.font_size = font_size;
            editor.fixed_line_height = Some(line_height);
        });
        let line = self.editor.read(cx).height(window);
        let chrome = if self.has_chip_row(cx) {
            BAR_CHROME_HEIGHT
        } else {
            BAR_CHROME_HEIGHT_COMPACT
        };
        px(chrome) + line
    }

    /// Text that belongs in the bar (typed in the grid at a prompt, a hint
    /// inserted): it goes in at the cursor and the bar takes the keyboard.
    pub(crate) fn insert_into_bar(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor
            .update(cx, |editor, cx| editor.insert_text(text, cx));
        let handle = self.editor.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
    }

    /// A command picked elsewhere (the palette's history): into the bar,
    /// replacing what's there, or typed at the grid's prompt when the bar
    /// isn't up. Not run.
    pub(crate) fn put_command(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bar_shown(cx) {
            self.set_bar_text(command.to_string(), cx);
            let handle = self.editor.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        } else {
            let bracketed = self
                .backend
                .mode()
                .contains(impulse_terminal::TerminalMode::BRACKETED_PASTE);
            self.backend
                .write(&impulse_kit::key_encoder::paste_bytes(command, bracketed));
            self.focus(window, cx);
        }
    }

    /// Text waiting in the bar for the user (a restored agent's resume
    /// command): typed, not run, and the keyboard stays where it is.
    pub(crate) fn set_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_bar_text(text.to_string(), cx);
    }

    pub(crate) fn editor_text(&self, cx: &gpui_kit::App) -> String {
        self.editor.read(cx).text().to_string()
    }

    /// Replace the bar's text, as typing would have.
    fn set_bar_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        self.bar_text_changed(cx);
    }

    fn set_suggestion(&mut self, suggestion: Option<String>, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            if editor.suggestion != suggestion {
                editor.suggestion = suggestion;
                cx.notify();
            }
        });
    }

    fn suggestion(&self, cx: &gpui_kit::App) -> Option<String> {
        self.editor.read(cx).suggestion.clone()
    }

    /// The editor said something.
    pub(crate) fn on_editor_event(
        &mut self,
        _: &Entity<CommandEditor>,
        event: &CommandEditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CommandEditorEvent::Changed => self.bar_text_changed(cx),
            CommandEditorEvent::Submit { .. } => self.submit(cx),
            CommandEditorEvent::Key(key) => self.editor_key(*key, window, cx),
            CommandEditorEvent::CopyNothing => {
                if let Some(text) = self.backend.selected_text().filter(|t| !t.is_empty()) {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                }
            }
            CommandEditorEvent::Clicked => {
                if !self.blocks.selection.is_empty() {
                    self.end_block_selection(false, window, cx);
                }
            }
            // Files or an image: their paths, as the terminal pastes them
            // (Swift's bar inserts them too).
            CommandEditorEvent::PasteOther => self.paste_clipboard(window, cx),
            CommandEditorEvent::CursorMoved => {}
        }
    }

    pub(crate) fn bar_text_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if self
            .bar
            .rejection
            .as_ref()
            .is_some_and(|r| command_text(&text).as_deref() != Some(&r.command))
        {
            self.bar.rejection = None;
        }
        if self.bar.history_index.is_some() && Some(text.clone()) != self.current_history_entry(cx)
        {
            self.bar.history_index = None;
        }
        self.update_suggestion(text.clone(), cx);
        // Typing never opens the menu, but narrows it while it's open.
        if !self.bar.completions.is_empty() {
            self.schedule_completions(text, cx);
        }
        self.notify_controls(cx);
    }

    // MARK: Running commands

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if self.password {
            // Verbatim: passwords may carry spaces, and an empty line is an
            // empty password.
            self.send_line(&text);
            self.editor.update(cx, |e, cx| e.set_text("", cx));
            return;
        }
        if !self.bar.completions.is_empty() {
            // Return takes the highlighted candidate (and doesn't open a
            // folder's contents, as Tab does).
            return self.accept_completion(false, cx);
        }
        if self.command_running {
            // The program gets the line as typed; Return on an empty bar
            // answers "Press Enter to continue".
            self.send_line(&text);
            self.agent_key(true, cx);
        } else {
            let Some(command) = command_text(&text) else {
                return;
            };
            return self.run_checked(command, true, cx);
        }
        self.clear_bar(cx);
    }

    /// Return in the bar (the snapshots' `submit`).
    #[cfg(debug_assertions)]
    pub(crate) fn submit_bar(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }

    /// fish's message for the command it refused, if the bar shows one.
    #[cfg(debug_assertions)]
    pub(crate) fn bar_rejection(&self) -> Option<String> {
        self.bar.rejection.as_ref().map(|r| r.message.clone())
    }

    /// Empty the bar after what was in it went to the shell.
    fn clear_bar(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        self.set_suggestion(None, cx);
        self.bar.history_index = None;
        self.bar.saved_draft.clear();
        self.bar.rejection = None;
        self.close_menu(cx);
        cx.notify();
    }

    /// Run a command at the shell's prompt once the shell can parse it.
    /// fish keeps a command it can't parse in its command line, unrun and
    /// without a word to the integration, so it's checked first and, if
    /// fish refuses it, stays in the bar with fish's message instead of
    /// going out. `from_bar`: the command is the bar's text, emptied once
    /// it's sent.
    pub(crate) fn run_checked(&mut self, command: String, from_bar: bool, cx: &mut Context<Self>) {
        self.run_checked_in_order(vec![command], from_bar, cx);
    }

    /// `run_checked` for several commands (a new terminal's start
    /// commands), sent in order; one fish refuses stops those after it.
    pub(crate) fn run_checked_in_order(
        &mut self,
        commands: Vec<String>,
        from_bar: bool,
        cx: &mut Context<Self>,
    ) {
        // The shell this terminal runs, whatever the login shell is now.
        let shell = ShellType::detect(&self.shell_path);
        // Without the bar, fish's own command line shows its error.
        let checked = shell == ShellType::Fish && self.bar_shown(cx);
        if !checked || commands.iter().all(|c| syntax::plainly_parses(c)) {
            for command in &commands {
                self.run_command(command);
            }
            if from_bar {
                self.clear_bar(cx);
            }
            return;
        }
        if from_bar {
            if self.bar.checking {
                return;
            }
            self.bar.checking = true;
        }
        let path = self.shell_path.clone();
        cx.spawn(async move |this, cx| {
            for command in commands {
                let (checked, path) = (command.clone(), path.clone());
                let verdict = cx
                    .background_spawn(async move { syntax::check(shell, &path, &checked) })
                    .await;
                let sent = this
                    .update(cx, |view, cx| {
                        view.take_verdict(command, verdict, from_bar, cx)
                    })
                    .unwrap_or(false);
                if !sent {
                    break;
                }
            }
        })
        .detach();
    }

    /// Send `command` if fish parses it, else keep it in the bar with
    /// fish's message. Whether it was sent.
    fn take_verdict(
        &mut self,
        command: String,
        verdict: Verdict,
        from_bar: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if from_bar {
            self.bar.checking = false;
        }
        let text = self.editor_text(cx);
        let in_bar = command_text(&text).as_deref() == Some(&command);
        let Verdict::Rejected {
            message,
            at,
            bash_parses,
        } = verdict
        else {
            self.run_command(&command);
            if from_bar && in_bar {
                self.clear_bar(cx);
            }
            return true;
        };
        // What the bar held comes back once the command leaves it.
        let draft = (!in_bar).then(|| {
            self.set_bar_text(command.clone(), cx);
            text
        });
        // The bar's text may carry spaces the command lost.
        let lead = self.editor_text(cx).find(command.as_str()).unwrap_or(0);
        if let Some(at) = at {
            self.editor
                .update(cx, |editor, cx| editor.set_cursor(lead + at, cx));
        }
        self.bar.rejection = Some(Rejection {
            command,
            message,
            bash_parses,
            draft,
        });
        cx.notify();
        false
    }

    /// The rejected command, run by bash instead (a bash script pasted at
    /// fish's prompt).
    pub(crate) fn run_with_bash(&mut self, cx: &mut Context<Self>) {
        let Some(rejection) = self.bar.rejection.take() else {
            return;
        };
        let command = format!(
            "bash -c {}",
            quoting::quoted(&rejection.command, ShellType::Fish)
        );
        let in_bar = command_text(&self.editor_text(cx)).as_deref() == Some(&rejection.command);
        self.run_command(&command);
        if in_bar {
            self.clear_bar(cx);
            if let Some(draft) = rejection.draft {
                self.set_bar_text(draft, cx);
            }
        }
        cx.notify();
    }

    /// The rejection panel's ✕: the message goes, and a command put in the
    /// bar to show it gives the bar back what it held.
    pub(crate) fn dismiss_rejection(&mut self, cx: &mut Context<Self>) {
        let Some(rejection) = self.bar.rejection.take() else {
            return;
        };
        let in_bar = command_text(&self.editor_text(cx)).as_deref() == Some(&rejection.command);
        if let (true, Some(draft)) = (in_bar, rejection.draft) {
            self.set_bar_text(draft, cx);
        }
        cx.notify();
    }

    /// Run a command typed in the bar: the shell echoes it into the block.
    pub(crate) fn run_command(&mut self, command: &str) {
        // The shells leave a command typed with a leading space out of their
        // history; so does Impulse.
        self.hidden_pending = command.starts_with(' ');
        self.backend.scroll_to_bottom();
        if command.contains('\n')
            && self
                .backend
                .mode()
                .contains(impulse_terminal::TerminalMode::BRACKETED_PASTE)
        {
            // A multi-line command reaches the line editor as one paste and
            // runs as a whole.
            let body = quoting::without_control_characters(command);
            self.backend
                .write(format!("\x1b[200~{body}\x1b[201~\r").as_bytes());
        } else {
            let shell = ShellType::detect(&self.shell_path);
            let before = integration::before_typing(shell, command);
            self.backend
                .write(format!("{before}{command}\n").as_bytes());
        }
    }

    /// Run a block's command again.
    pub(crate) fn rerun_command(&mut self, command: &str) {
        let shell = ShellType::detect(&self.shell_path);
        self.backend.scroll_to_bottom();
        self.backend
            .write(integration::before_typing(shell, command).as_bytes());
        self.backend.rerun_command(command);
    }

    /// A line for the running program, as the Return key would end it.
    fn send_line(&mut self, text: &str) {
        self.backend.scroll_to_bottom();
        self.backend.write(typed_line(text).as_bytes());
    }

    // MARK: Keys

    fn editor_key(&mut self, key: EditorKey, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.bar.completions.is_empty();
        match key {
            EditorKey::Up if open => self.move_selection(-1, cx),
            EditorKey::Down if open => self.move_selection(1, cx),
            EditorKey::Up | EditorKey::Down if !self.password => {
                self.cycle_history(if key == EditorKey::Up { 1 } else { -1 }, cx)
            }
            EditorKey::Tab if self.password => {}
            EditorKey::Tab if open => self.accept_completion(true, cx),
            EditorKey::Tab => self.request_completions(cx),
            EditorKey::Right => {
                self.accept_suggestion(cx);
            }
            EditorKey::WordRight => self.accept_suggestion_word(cx),
            EditorKey::Escape if open => self.close_menu(cx),
            EditorKey::Escape => window.focus(&self.focus, cx),
            EditorKey::ControlC => self.backend.write(&[0x03]),
            EditorKey::ControlR => cx.emit(TerminalViewEvent::RunCommand("command_history".into())),
            EditorKey::SelectBlock => {
                self.begin_block_selection(window, cx);
            }
            _ => {}
        }
    }

    fn accept_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.editor_text(cx);
        match self.suggestion(cx) {
            Some(s) if !text.is_empty() && s.starts_with(&text) && s != text => {
                self.set_bar_text(s, cx);
                true
            }
            _ => false,
        }
    }

    /// The suggestion's next word, up to and including the next space or `/`.
    fn accept_suggestion_word(&mut self, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        let Some(suggestion) = self.suggestion(cx) else {
            return;
        };
        if text.is_empty() || !suggestion.starts_with(&text) || suggestion == text {
            return;
        }
        let rest: Vec<char> = suggestion[text.len()..].chars().collect();
        let boundary = |c: char| c == ' ' || c == '/';
        let mut end = 0;
        if boundary(rest[0]) {
            end = 1;
        } else {
            while end < rest.len() && !boundary(rest[end]) {
                end += 1;
            }
            if end < rest.len() {
                end += 1;
            }
        }
        let word: String = rest[..end].iter().collect();
        self.set_bar_text(format!("{text}{word}"), cx);
    }

    // MARK: History

    /// Recent commands, newest first: this session's, then Impulse's.
    pub(crate) fn recent_commands(&mut self, limit: usize, cx: &mut Context<Self>) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let session = self.session_commands(limit * 4, cx);
        session
            .into_iter()
            .chain(CommandHistory::recent(cx))
            .filter(|c| seen.insert(c.clone()))
            .take(limit)
            .collect()
    }

    /// This terminal's own commands, newest first and each once, without
    /// hidden ones or anything from before Clear Command History.
    fn session_commands(&mut self, records: usize, cx: &mut Context<Self>) -> Vec<String> {
        let cleared = CommandHistory::cleared_at_ms(cx);
        let mut seen = std::collections::HashSet::new();
        let history = self.backend.command_history();
        history
            .iter()
            .rev()
            .take(records)
            .filter(|r| r.ended_at_ms > cleared && !self.hidden_blocks.contains(&r.block_id))
            .map(|r| r.command.clone())
            .filter(|c| seen.insert(c.clone()))
            .collect()
    }

    /// History for suggestions, rebuilt only when either source changed.
    fn suggestion_history(&mut self, cx: &mut Context<Self>) -> Arc<Vec<String>> {
        let global = CommandHistory::revision(cx);
        if let Some((session, g, commands)) = &self.bar.history_cache {
            if *session == self.bar.session_revision && *g == global {
                return commands.clone();
            }
        }
        let session = self.session_commands(1000, cx);
        let in_session: std::collections::HashSet<String> = session.iter().cloned().collect();
        let commands: Vec<String> = session
            .into_iter()
            .chain(
                CommandHistory::recent(cx)
                    .into_iter()
                    .filter(|c| !in_session.contains(c)),
            )
            .collect();
        let commands = Arc::new(commands);
        self.bar.history_cache = Some((self.bar.session_revision, global, commands.clone()));
        commands
    }

    fn current_history_entry(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let index = self.bar.history_index?;
        self.recent_commands(50, cx).get(index).cloned()
    }

    /// `direction` +1 is older (Up), -1 newer (Down).
    fn cycle_history(&mut self, direction: i32, cx: &mut Context<Self>) {
        let recents = self.recent_commands(50, cx);
        if recents.is_empty() {
            return;
        }
        let next = match (self.bar.history_index, direction) {
            (None, 1) => {
                self.bar.saved_draft = self.editor_text(cx);
                Some(0)
            }
            (Some(i), 1) => Some((i + 1).min(recents.len() - 1)),
            (Some(i), _) => i.checked_sub(1),
            (None, _) => return,
        };
        self.bar.history_index = next;
        let text = match next {
            Some(i) => recents[i].clone(),
            None => self.bar.saved_draft.clone(),
        };
        self.set_bar_text(text, cx);
    }

    // MARK: Suggestions

    /// The ghost suggestion: a history continuation right away, otherwise
    /// word and path completion off the main thread. Meanwhile a suggestion
    /// the typing still follows stays up.
    fn update_suggestion(&mut self, text: String, cx: &mut Context<Self>) {
        self.bar.suggestion_generation += 1;
        if text.is_empty() || self.command_running || self.password {
            return self.set_suggestion(None, cx);
        }
        let history = self.suggestion_history(cx);
        if let Some(found) = input::history_continuation(&text, &history) {
            self.bar.suggestion_from_history = true;
            return self.set_suggestion(Some(found.to_string()), cx);
        }
        if let Some(current) = self.suggestion(cx) {
            if !(current.starts_with(&text) && current != text) {
                self.set_suggestion(None, cx);
            }
        }
        let generation = self.bar.suggestion_generation;
        let cwd = self.cwd_option();
        let shell = self.shell;
        let input = text.clone();
        let task =
            cx.background_spawn(
                async move { input::complete(&input, cwd.as_deref(), &history, shell) },
            );
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.bar.suggestion_generation == generation && view.editor_text(cx) == text {
                    view.bar.suggestion_from_history = false;
                    view.set_suggestion(result, cx);
                }
            });
        })
        .detach();
    }

    fn cwd_option(&self) -> Option<String> {
        (!self.cwd.is_empty()).then(|| self.cwd.clone())
    }

    // MARK: Completion menu

    /// What completion runs with, read now; the result runs off the main
    /// thread.
    fn completion_resolver(
        &self,
        cx: &gpui_kit::App,
    ) -> impl FnOnce(&str) -> CompletionResult + Send {
        let cwd = self.cwd_option();
        let shell_path = impulse_kit::shell::login::default_shell_path();
        let fish = SettingsStore::get(cx).terminal_shell_completions
            && shell_completions::supports(&shell_path);
        let cache = self.bar.shell_cache.clone();
        move |text: &str| completion_candidates(text, cwd, fish.then_some(shell_path), cache)
    }

    /// Tab with the menu closed: two or more candidates open it, a lone one
    /// goes in as a shell's Tab would, and with none the suggestion is taken.
    pub(crate) fn request_completions(&mut self, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if text.is_empty() || self.command_running {
            self.accept_suggestion(cx);
            return;
        }
        self.bar.completion_generation += 1;
        let generation = self.bar.completion_generation;
        let resolve = self.completion_resolver(cx);
        let input = text.clone();
        let task = cx.background_spawn(async move { resolve(&input) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.bar.completion_generation == generation && view.editor_text(cx) == text {
                    view.apply_tab_completions(result, cx);
                }
            });
        })
        .detach();
    }

    fn apply_tab_completions(&mut self, result: CompletionResult, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if result.candidates.is_empty() {
            self.accept_suggestion(cx);
            return;
        }
        if result.candidates.len() == 1 {
            // A history suggestion on screen keeps Tab; a completion one
            // says the same as the candidate, which goes in escaped.
            if let Some(s) = self.suggestion(cx) {
                if self.bar.suggestion_from_history && s.starts_with(&text) && s != text {
                    self.accept_suggestion(cx);
                    return;
                }
            }
            self.bar.completions = result.candidates;
            self.bar.completion_span = Some(result.span);
            self.bar.selected = 0;
            return self.accept_completion(true, cx);
        }
        self.open_menu(&text, result, cx);
    }

    fn open_menu(&mut self, text: &str, result: CompletionResult, cx: &mut Context<Self>) {
        self.bar.completion_prefix = matched_prefix(text, result.span);
        self.bar.completions = result.candidates;
        self.bar.completion_span = Some(result.span);
        self.bar.selected = 0;
        self.notify_controls(cx);
    }

    /// Fetch candidates again shortly (the menu follows typing).
    fn schedule_completions(&mut self, text: String, cx: &mut Context<Self>) {
        self.bar.completion_generation += 1;
        let generation = self.bar.completion_generation;
        if text.is_empty() || self.command_running {
            return self.close_menu(cx);
        }
        let resolve = self.completion_resolver(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
            let current = this
                .update(cx, |view, _| view.bar.completion_generation == generation)
                .unwrap_or(false);
            if !current {
                return;
            }
            let input = text.clone();
            let result = cx
                .background_executor()
                .spawn(async move { resolve(&input) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.bar.completion_generation != generation {
                    return;
                }
                if result.candidates.len() >= 2 {
                    view.open_menu(&text, result, cx);
                } else {
                    view.close_menu(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.bar.completions.is_empty() && self.bar.completion_span.is_none() {
            return;
        }
        self.bar.completions.clear();
        self.bar.completion_span = None;
        self.bar.completion_prefix.clear();
        self.bar.selected = 0;
        self.bar.completion_generation += 1;
        self.notify_controls(cx);
    }

    fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let count = self.bar.completions.len() as i32;
        if count == 0 {
            return;
        }
        self.bar.selected = ((self.bar.selected as i32 + delta).rem_euclid(count)) as usize;
        self.notify_controls(cx);
    }

    /// Put the highlighted candidate in place of the token. A folder (which
    /// ends in `/`) opens the menu again for what's inside when `reopen`;
    /// anything else gets a space after it and closes the menu.
    fn accept_completion(&mut self, reopen: bool, cx: &mut Context<Self>) {
        let (Some(span), Some(candidate)) = (
            self.bar.completion_span,
            self.bar.completions.get(self.bar.selected).cloned(),
        ) else {
            return;
        };
        let text = self.editor_text(cx);
        if span.start > span.end
            || span.end > text.len()
            || !text.is_char_boundary(span.start)
            || !text.is_char_boundary(span.end)
        {
            return self.close_menu(cx);
        }
        // Escaped (a name like `x$(touch y)` stays a name), after a home
        // `~/` it was found under, which still expands.
        let replacement = candidate.insertion(&text[span.start..span.end], self.shell);
        let (prefix, suffix) = (&text[..span.start], &text[span.end..]);
        self.bar.history_index = None;
        if candidate.is_dir {
            let new = format!("{prefix}{replacement}{suffix}");
            if !reopen {
                self.close_menu(cx);
            }
            self.set_bar_text(new.clone(), cx);
            self.set_suggestion(None, cx);
            if reopen {
                self.schedule_completions(new, cx);
            }
        } else {
            self.close_menu(cx);
            self.set_bar_text(format!("{prefix}{replacement} {suffix}"), cx);
            self.set_suggestion(None, cx);
        }
    }

    // MARK: Drawing

    /// The live bar.
    pub(crate) fn input_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.editor.read(cx).focus_handle().is_focused(window);
        if !focused && !self.bar.completions.is_empty() {
            // The menu never lingers detached from the editor.
            self.bar.completions.clear();
            self.bar.completion_span = None;
        }
        // Keep the editor in step with the terminal.
        let running = self.command_running;
        let password = self.password;
        if running && !password {
            self.tick_spinner(window, cx);
        }
        let (font, font_size, line_height) = input_font(window, cx);
        let placeholder: SharedString = if password {
            "Password (input hidden)…".into()
        } else if running {
            "Send input to the running command…".into()
        } else {
            "Run a command…".into()
        };
        // A pasted script shows up to 30% of the window before it scrolls.
        let max_lines = (((window.viewport_size().height * 0.3) / line_height).floor() as usize)
            .clamp(MIN_EDITOR_LINES, MAX_EDITOR_LINES);
        let (masked_changed, needs_editor_sync) = {
            let editor = self.editor.read(cx);
            let cwd_ref = (!self.cwd.is_empty()).then_some(self.cwd.as_str());
            let masked_changed = editor.masked != password;
            let needs_sync = editor.placeholder != placeholder
                || masked_changed
                || editor.font != font
                || editor.font_size != font_size
                || editor.fixed_line_height != Some(line_height)
                || editor.max_lines != max_lines
                || (running && editor.suggestion.is_some())
                || editor.lookup.as_ref().map(|(_, c)| c.as_deref()) != Some(cwd_ref);
            (masked_changed, needs_sync)
        };
        if masked_changed {
            self.bar.history_index = None;
            self.bar.saved_draft.clear();
            self.bar.completions.clear();
            self.bar.completion_span = None;
        }
        if needs_editor_sync {
            let cwd = self.cwd_option();
            let lookup = self.lookup.clone();
            self.editor.update(cx, |editor, cx| {
                let mut changed = false;
                if editor.placeholder != placeholder {
                    editor.placeholder = placeholder;
                    changed = true;
                }
                if editor.masked != password {
                    // Swift drops the draft on both flips: a half-typed command
                    // mustn't go out as the password, nor a half-typed password
                    // show in plain text (or come back with Undo).
                    editor.masked = password;
                    editor.reset(cx);
                    changed = true;
                }
                if editor.font != font
                    || editor.font_size != font_size
                    || editor.fixed_line_height != Some(line_height)
                {
                    editor.font = font;
                    editor.font_size = font_size;
                    editor.fixed_line_height = Some(line_height);
                    changed = true;
                }
                if editor.max_lines != max_lines {
                    editor.max_lines = max_lines;
                    changed = true;
                }
                if running && editor.suggestion.is_some() {
                    editor.suggestion = None;
                    changed = true;
                }
                if editor.lookup.as_ref().map(|(_, c)| c) != Some(&cwd) {
                    editor.lookup = Some((lookup, cwd));
                }
                if changed {
                    cx.notify();
                }
            });
        }

        let text_lines = {
            let text = self.editor.read(cx).text();
            text.trim_end().lines().count()
        };
        let p = &self.palette;
        let width = self.bar.width.clone();
        let bar_width = f32::from(self.bar.width.get());
        let run_hint = run_hint_text(
            running,
            password,
            self.bar.checking,
            !self.bar.completions.is_empty(),
            self.bar.rejection.is_some(),
            text_lines,
            bar_width,
        );
        let chip_row = self.chip_row(cx);
        let inline_history = chip_row.is_none();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .bg(hsla(p.panel))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .child(
                canvas(move |b, _, _| width.set(b.size.width), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(chip_row)
            .when_some(self.rejection_panel(cx), |d, panel| d.child(panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(metrics::RADIUS))
                    .bg(hsla(p.chrome))
                    .border_1()
                    .border_color(hsla(if focused { p.accent } else { p.hairline_strong }))
                    .child(self.leading_glyph())
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(self.editor.clone())
                            .when_some(self.completion_menu(cx), |d, menu| d.child(menu)),
                    )
                    .when(running, |d| {
                        d.child(
                            div()
                                .id("stop")
                                .role(Role::Button)
                                .aria_label("Stop command")
                                .size(px(20.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(hsla(p.hover)))
                                .tooltip(tooltip("Stop command (Ctrl+C)"))
                                // SF Symbols' stop.fill at 11 points.
                                .child(div().size(px(9.)).rounded(px(1.5)).bg(hsla(p.danger)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.backend.write(&[0x03]);
                                    }),
                                ),
                        )
                    })
                    .when_some(run_hint, |d, hint| {
                        d.child(
                            div()
                                .flex_none()
                                .whitespace_nowrap()
                                .font_family(crate::workbench::UI_FONT)
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_tertiary))
                                .child(hint),
                        )
                    })
                    .when(inline_history, |d| d.child(self.history_button(cx))),
            )
            .into_any_element()
    }

    /// Step the spinner eight times a second, as the macOS one turns, while
    /// the command runs, the window is active, Reduce Motion is off, and the
    /// bar is drawn: a notify only per step rather than an animation's every
    /// frame, since a dev server can run for hours.
    fn tick_spinner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bar.spinner_drawn = Some(Instant::now());
        if self.bar.spinner_ticking
            || !window.is_window_active()
            || crate::settings::display_options::reduce_motion()
        {
            return;
        }
        self.bar.spinner_ticking = true;
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(125))
                .await;
            let go_on = this.update_in(cx, |view, window, cx| {
                let drawn = view
                    .bar
                    .spinner_drawn
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(500));
                if !view.command_running
                    || view.password
                    || !drawn
                    || !window.is_window_active()
                    || crate::settings::display_options::reduce_motion()
                {
                    view.bar.spinner_ticking = false;
                    return false;
                }
                view.bar.spinner_step = view.bar.spinner_step.wrapping_add(1);
                view.notify_controls(cx);
                true
            });
            if !matches!(go_on, Ok(true)) {
                break;
            }
        })
        .detach();
    }

    /// fish's message for the command it refused, over the editor: what's
    /// wrong, the line and a caret under the spot, as fish prints them.
    fn rejection_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rejection = self.bar.rejection.as_ref()?;
        let p = &self.palette;
        let red = p.danger;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(red))
                    .child("fish can't run this, so it wasn't sent"),
            )
            .when(rejection.bash_parses, |d| {
                d.child(
                    chrome_button(
                        "rejection-bash",
                        "Run with bash",
                        None,
                        ButtonKind::Secondary,
                        false,
                        p,
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.run_with_bash(cx);
                    })),
                )
            })
            .child(
                icon_button("rejection-dismiss", "x", "Dismiss", 22., 12., false, p).on_click(
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.dismiss_rejection(cx);
                    }),
                ),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(hsla(red.opacity(0.08)))
                .border_1()
                .border_color(hsla(red.opacity(0.35)))
                .child(header)
                .child(
                    div()
                        .id("rejection-message")
                        .min_w_0()
                        .w_full()
                        .overflow_x_scroll()
                        .whitespace_nowrap()
                        .font_family(mono_family(cx))
                        .text_size(px(12.))
                        .text_color(hsla(p.text))
                        .child(rejection.message.clone()),
                )
                .into_any_element(),
        )
    }

    fn leading_glyph(&self) -> AnyElement {
        let p = &self.palette;
        let glyph = if self.password {
            crate::workbench::chrome::icon("eye-off", 12., p.warning).into_any_element()
        } else if self.command_running {
            crate::workbench::chrome::spinner(p.text, 13., self.bar.spinner_step).into_any_element()
        } else {
            prompt_chevron(p.accent)
        };
        div()
            .w(px(14.))
            .flex_none()
            .flex()
            .justify_center()
            .child(glyph)
            .into_any_element()
    }

    fn history_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        div()
            .id("command-history")
            .role(gpui_kit::Role::Button)
            .aria_label("Command History")
            .size(px(20.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .tooltip(crate::workbench::chrome::tooltip(
                "Command History (Ctrl+R)",
            ))
            .hover(|s| s.bg(hsla(p.hover)))
            .child(crate::workbench::chrome::icon(
                "history",
                13.,
                p.text_secondary,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(TerminalViewEvent::RunCommand("command_history".into()));
                }),
            )
            .into_any_element()
    }

    /// Shell, folder, branch and the last command's status, as many as fit,
    /// with the history button at the end. Returns `None` when collapsed
    /// (in `"divergent"` with no differences or `"hidden"`), so the history
    /// button moves inline beside the input box.
    fn chip_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if SettingsStore::get(cx).terminal_input_chips == "hidden" {
            return None;
        }
        let p = &self.palette;
        let review = (!self.cwd.is_empty())
            .then(|| {
                crate::git::repository_state::RepositoryStore::summary(
                    std::path::Path::new(&self.cwd),
                    cx,
                )
            })
            .flatten()
            .filter(|r| r.changed > 0);
        let diff = review.as_ref().map(|r| (r.changed, r.added, r.removed));
        let mode = &SettingsStore::get(cx).terminal_input_chips;
        let (show_shell, show_cwd, show_branch, show_diff, show_exit) = chip_visibility(
            mode,
            &self.shell_name,
            &self.cwd,
            self.branch.as_deref(),
            diff,
            &self.workspace_context,
        );

        let mut chips: Vec<(Option<&'static str>, String, bool, Option<bool>)> = Vec::new();
        if show_shell {
            chips.push((
                Some("square-terminal"),
                self.shell_name.clone(),
                false,
                None,
            ));
        }
        if show_cwd && !self.cwd.is_empty() {
            chips.push((Some("folder"), abbreviate_home(&self.cwd), false, None));
        }
        if show_branch {
            if let Some(branch) = self.branch.as_ref().filter(|b| !b.is_empty()) {
                chips.push((Some("split"), branch.clone(), true, None));
            }
        }
        // The repository's changes (Swift's ReviewChip), opening Review.
        let review_at = if show_diff {
            review.as_ref().map(|r| {
                chips.push((
                    Some("file"),
                    format!("{} \u{2022} +{} -{}", r.changed, r.added, r.removed),
                    false,
                    None,
                ));
                chips.len() - 1
            })
        } else {
            None
        };
        if show_exit {
            if let (false, Some(code)) = (self.command_running, self.last_exit) {
                let mut parts = Vec::new();
                if code != 0 {
                    parts.push(format!("exit {code}"));
                }
                if let Some(ms) = self.last_duration_ms {
                    parts.push(format_block_duration(ms));
                }
                let text = if parts.is_empty() {
                    "ok".to_string()
                } else {
                    parts.join(" · ")
                };
                chips.push((None, text, false, Some(code != 0)));
            }
        }
        if mode != "all" && chips.is_empty() {
            return None;
        }
        // Chips that don't fit drop off the end whole.
        let available = f32::from(self.bar.width.get()) - 24. - 22. - 6.;
        let char_width = 11. * 0.6;
        let mut used = 0.;
        let mut shown = 0;
        for (icon, text, chevron, status) in &chips {
            let width =
                (16. + if icon.is_some() || status.is_some() {
                    15.
                } else {
                    0.
                } + text.chars().count() as f32 * char_width
                    + if *chevron { 11. } else { 0. })
                .min(280.);
            let gap = if shown > 0 { 6. } else { 0. };
            if available > 0. && used + gap + width > available {
                break;
            }
            used += gap + width;
            shown += 1;
        }
        let mono = mono_family(cx);
        let chip_bg = hsla(p.hover);
        let chip_hover = hsla(p.pressed);
        let row = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .gap(px(6.))
            .children(chips.into_iter().take(shown).enumerate().map(
                |(index, (icon, text, chevron, status))| {
                    if let (true, Some(r)) = (Some(index) == review_at, review.as_ref()) {
                        let mono = mono.clone();
                        let part = |text: String, color: KitRgba| {
                            div().text_color(hsla(color)).child(text)
                        };
                        return div()
                            .id("review-chip")
                            .role(Role::Button)
                            .aria_label("Review uncommitted changes")
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .h(px(20.))
                            .rounded(px(10.))
                            .bg(chip_bg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(chip_hover))
                            .tooltip(tooltip("Review uncommitted changes"))
                            .font_family(mono)
                            .text_size(px(11.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    Box::new(crate::workbench::commands::RunCommand::new(
                                        "review_changes",
                                    )),
                                    cx,
                                )
                            })
                            .child(crate::workbench::chrome::icon("file", 11., p.text_tertiary))
                            .child(part(r.changed.to_string(), p.text_secondary))
                            .child(part("\u{2022}".into(), p.text_tertiary))
                            .child(part(format!("+{}", r.added), p.git_added))
                            .child(part(format!("-{}", r.removed), p.git_deleted))
                            .into_any_element();
                    }
                    let leading = match status {
                        // A filled circle with the mark cut out (SF Symbols'
                        // checkmark.circle.fill and xmark.circle.fill).
                        Some(failed) => {
                            let bg = if failed { p.danger } else { p.success };
                            Some(
                                div()
                                    .size(px(10.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(hsla(bg))
                                    .child(crate::workbench::chrome::icon(
                                        if failed { "x" } else { "check" },
                                        7.,
                                        bg.readable_text(),
                                    ))
                                    .into_any_element(),
                            )
                        }
                        None => icon.map(|i| {
                            crate::workbench::chrome::icon(i, 11., p.text_tertiary)
                                .into_any_element()
                        }),
                    };
                    div()
                        .id(("chip", index))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .h(px(20.))
                        .max_w(px(280.))
                        .rounded(px(10.))
                        .bg(chip_bg)
                        // The branch chip opens the branch switcher (Swift's
                        // context bar).
                        .when(chevron, |d| {
                            d.role(Role::Button)
                                .aria_label("Switch branch")
                                .cursor_pointer()
                                .hover(move |s| s.bg(chip_hover))
                                .tooltip(tooltip("Switch branch"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(
                                        Box::new(crate::workbench::commands::RunCommand::new(
                                            "switch_branch",
                                        )),
                                        cx,
                                    )
                                })
                        })
                        // SF Symbols' images are wider than their glyphs:
                        // the text starts about 1.5pt further in.
                        .when_some(leading, |d, icon| {
                            d.child(div().flex_none().ml(px(0.5)).mr(px(1.)).child(icon))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono.clone())
                                .text_size(px(11.))
                                .text_color(hsla(p.text_secondary))
                                .child(text),
                        )
                        .when(chevron, |d| {
                            d.child(crate::workbench::chrome::icon(
                                "chevrons-up-down",
                                7.,
                                p.text_tertiary,
                            ))
                        })
                        .into_any_element()
                },
            ));
        Some(
            div()
                .flex()
                .items_center()
                .h(px(22.))
                .gap(px(6.))
                .child(row)
                .child(self.history_button(cx))
                .into_any_element(),
        )
    }

    /// The menu above the editor, while it's open.
    fn completion_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.bar.completions.is_empty() {
            return None;
        }
        let p = &self.palette;
        let count = self.bar.completions.len();
        let first = self
            .bar
            .selected
            .saturating_sub(MENU_ROWS / 2)
            .min(count.saturating_sub(MENU_ROWS));
        let prefix = self.bar.completion_prefix.clone();
        let mono = crate::settings::fonts::family(&SettingsStore::get(cx).terminal_font_family);
        let rows = self
            .bar
            .completions
            .iter()
            .enumerate()
            .skip(first)
            .take(MENU_ROWS)
            .map(|(index, candidate)| {
                let selected = index == self.bar.selected;
                let (icon, color) = candidate_icon(candidate, p);
                let (matched, rest) = match candidate.display.strip_prefix(prefix.as_str()) {
                    Some(rest) if !prefix.is_empty() => (prefix.clone(), rest.to_string()),
                    _ => (String::new(), candidate.display.clone()),
                };
                let (label, label_color) = trailing_label(candidate, p);
                div()
                    .id(("completion", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .h(px(MENU_ROW_HEIGHT))
                    .rounded(px(5.))
                    .when(selected, |d| d.bg(hsla(p.selection)))
                    .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(16.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .child(crate::workbench::chrome::icon(icon, 12., color)),
                    )
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(12.5))
                            .when(!matched.is_empty(), |d| {
                                d.child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(hsla(p.accent))
                                        .child(matched),
                                )
                            })
                            .child(div().text_color(hsla(p.text)).child(rest)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(180.))
                            .truncate()
                            .text_size(px(10.5))
                            .when(candidate.kind == "path", |d| d.font_family(mono.clone()))
                            .text_color(label_color)
                            .child(label),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.bar.selected = index;
                            view.accept_completion(true, cx);
                        }),
                    )
            });
        let menu = div()
            .id("completion-menu")
            .occlude()
            .w(px(MENU_WIDTH))
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .rounded(px(10.))
            .border_1()
            .border_color(hsla(p.hairline_strong))
            .bg(hsla(p.overlay))
            .shadow_lg()
            .children(rows);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .child(
                    deferred(
                        // Its bottom on the field's top edge, as Swift's: the
                        // editor is the field's 6pt padding and 1pt border
                        // below it.
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .offset(point(px(0.), px(-6.)))
                            .snap_to_window()
                            .child(menu),
                    )
                    .with_priority(1),
                )
                .into_any_element(),
        )
    }

    /// Where the bar sits in a terminal that doesn't have it: the bar's
    /// background and top border, with a faint prompt mark.
    pub(crate) fn bar_placeholder(&self, height: Pixels) -> AnyElement {
        let p = &self.palette;
        div()
            .relative()
            .flex_none()
            .h(height)
            .bg(hsla(p.panel))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .absolute()
                    .left(px(26.))
                    .bottom(px(25. - 9.))
                    .h(px(18.))
                    .text_size(px(13.))
                    .text_color(hsla(p.text_tertiary))
                    .child("›"),
            )
            .into_any_element()
    }
}

/// A command as the bar sends it (`TerminalTab.commandText`): no control
/// characters, trimmed, but with one leading space kept when it was typed
/// with one (the shells leave those out of their history). `None` when
/// there's nothing to run.
pub fn command_text(command: &str) -> Option<String> {
    let clean: String = command
        .chars()
        .filter(|&ch| matches!(ch, '\t' | '\n' | '\r') || !quoting::is_control(ch))
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(if clean.starts_with([' ', '\t']) {
        format!(" {trimmed}")
    } else {
        trimmed.to_string()
    })
}

/// The prompt mark: Lucide's `chevron-right` at 14pt, cached in the SVG sprite atlas.
fn prompt_chevron(color: KitRgba) -> AnyElement {
    crate::workbench::chrome::icon("chevron-right", 14., color).into_any_element()
}

/// A line as the Return key would end it (`TerminalTab.typedLine`): every
/// line end becomes one CR, plus the final Return.
pub fn typed_line(text: &str) -> String {
    format!("{}\r", text.replace("\r\n", "\n").replace('\n', "\r"))
}

/// The typed part of the token's last path segment.
fn matched_prefix(input: &str, span: TextSpan) -> String {
    let Some(token) = input.get(span.start..span.end) else {
        return String::new();
    };
    match token.rfind('/') {
        Some(slash) => token[slash + 1..].to_string(),
        None => token.to_string(),
    }
}

/// Menu candidates for `text` (`TerminalTab.completionResolver`): commands,
/// subcommands, options and spec'd values, else paths, with fish's own
/// answers when asked for. Runs git and fish: call off the main thread.
fn completion_candidates(
    text: &str,
    cwd: Option<String>,
    fish: Option<String>,
    cache: ShellCache,
) -> CompletionResult {
    if text.is_empty() {
        return CompletionResult::default();
    }
    let dir = cwd.clone();
    let git = move |args: &[&str]| -> Vec<String> {
        let Some(dir) = &dir else { return Vec::new() };
        impulse_git::cli::run(
            args,
            dir,
            impulse_git::cli::RunOptions {
                timeout: Some(Duration::from_secs(5)),
                ..Default::default()
            },
        )
        .ok()
        .map(|o| {
            o.stdout
                .lines()
                .map(str::to_string)
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
    };
    let git_branches = git.clone();
    let git_remotes = git.clone();
    let git_tags = git;
    let mut context = CompletionContext::new(cwd.as_deref())
        .git_branches(move || {
            git_branches(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        })
        .git_remotes(move || git_remotes(&["remote"]))
        .git_tags(move || git_tags(&["tag"]));
    if let Some(fish_path) = fish {
        let cwd = cwd.clone();
        context = context.shell_completions(move |line| {
            let key = format!("{}\0{line}", cwd.as_deref().unwrap_or(""));
            if let Some((at, hit)) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
                if at.elapsed() < Duration::from_secs(5) {
                    return hit;
                }
            }
            let found = shell_completions::fish(
                line,
                cwd.as_deref(),
                &fish_path,
                shell_completions::FISH_TIMEOUT,
            );
            if let Ok(mut c) = cache.lock() {
                if c.len() > 64 {
                    c.clear();
                }
                c.insert(key, (Instant::now(), found.clone()));
            }
            found
        });
    }
    engine::candidates(text, &context, engine::DEFAULT_LIMIT)
}

/// The icon and its color for a candidate (`CompletionPopupView.icon`).
fn candidate_icon(candidate: &CompletionCandidate, p: &ChromePalette) -> (&'static str, KitRgba) {
    if candidate.kind == "path" {
        return if candidate.is_dir {
            ("folder", p.accent)
        } else {
            ("file", p.text_secondary)
        };
    }
    let icon = match candidate.kind.as_str() {
        "command" => "square-terminal",
        "subcommand" => "chevron-right",
        "option" => "flag",
        "branch" => "split",
        "tag" => "tag",
        "remote" | "host" => "globe",
        "script" => "play",
        "target" | "recipe" => "zap",
        _ => "code",
    };
    let color = if candidate.kind == "option" {
        p.text_secondary
    } else {
        p.accent
    };
    (icon, color)
}

/// The text at a candidate's right: its git status or kind for paths, its
/// description otherwise.
fn trailing_label(candidate: &CompletionCandidate, p: &ChromePalette) -> (String, Hsla) {
    let comment = hsla(p.text_tertiary);
    if candidate.kind != "path" {
        return (
            candidate.detail.clone().unwrap_or(candidate.kind.clone()),
            comment,
        );
    }
    if let Some(status) = candidate.git_status.as_ref().filter(|s| !s.is_empty()) {
        let color = match status.as_str() {
            "?" | "A" => p.git_added,
            "M" => p.git_modified,
            "D" => p.git_deleted,
            "R" => p.git_renamed,
            _ => p.text_tertiary,
        };
        return (status.clone(), hsla(color));
    }
    (
        if candidate.is_dir { "dir" } else { "file" }.to_string(),
        comment,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_text_trims_but_keeps_one_leading_space() {
        assert_eq!(command_text("  ls -la  "), Some(" ls -la".into()));
        assert_eq!(command_text("ls\u{15}\n"), Some("ls".into()));
        assert_eq!(command_text("\techo hi"), Some(" echo hi".into()));
        assert_eq!(command_text(" \n "), None);
        assert_eq!(command_text("echo \u{1b}[31m"), Some("echo [31m".into()));
    }

    #[test]
    fn typed_line_ends_every_line_with_return() {
        assert_eq!(typed_line(""), "\r");
        assert_eq!(typed_line("a\r\nb\nc"), "a\rb\rc\r");
    }

    #[test]
    fn matched_prefix_is_the_last_path_segment() {
        let span = |s, e| TextSpan { start: s, end: e };
        assert_eq!(matched_prefix("ls src/ma", span(3, 9)), "ma");
        assert_eq!(matched_prefix("git che", span(4, 7)), "che");
        assert_eq!(matched_prefix("x", span(3, 9)), "");
    }

    #[test]
    fn divergent_chip_visibility_hides_matching_workspace_context() {
        let ctx = WorkspaceChipContext {
            root: "/repo".into(),
            branch: "main".into(),
            default_shell: "zsh".into(),
            diff: Some((3, 10, 2)),
        };
        // Exact match with workspace: all redundant chips hidden.
        assert_eq!(
            chip_visibility(
                "divergent",
                "zsh",
                "/repo",
                Some("main"),
                Some((3, 10, 2)),
                &ctx
            ),
            (false, false, false, false, true)
        );
        // Trailing slash normalized.
        assert_eq!(
            chip_visibility(
                "divergent",
                "zsh",
                "/repo/",
                Some("main"),
                Some((3, 10, 2)),
                &ctx
            ),
            (false, false, false, false, true)
        );
        // Subdirectory & different branch/diff/shell show only what diverged.
        assert_eq!(
            chip_visibility(
                "divergent",
                "fish",
                "/repo/sub",
                Some("feat"),
                Some((1, 2, 0)),
                &ctx
            ),
            (true, true, true, true, true)
        );
        // "all" shows everything; "hidden" hides everything.
        assert_eq!(
            chip_visibility("all", "zsh", "/repo", Some("main"), Some((3, 10, 2)), &ctx),
            (true, true, true, true, true)
        );
        assert_eq!(
            chip_visibility(
                "hidden",
                "fish",
                "/repo/sub",
                Some("feat"),
                Some((1, 2, 0)),
                &ctx
            ),
            (false, false, false, false, false)
        );
    }

    #[test]
    fn run_hint_visibility_handles_ready_multiline_and_collisions() {
        // Ready empty or single-line input shows `↵ run`.
        assert_eq!(
            run_hint_text(false, false, false, false, false, 0, 600.0).as_deref(),
            Some("↵ run")
        );
        assert_eq!(
            run_hint_text(false, false, false, false, false, 1, 600.0).as_deref(),
            Some("↵ run")
        );
        // Before first layout (width == 0), hint still renders cleanly.
        assert_eq!(
            run_hint_text(false, false, false, false, false, 1, 0.0).as_deref(),
            Some("↵ run")
        );
        // Multi-line input keeps line count paired with `↵ run`.
        assert_eq!(
            run_hint_text(false, false, false, false, false, 3, 600.0).as_deref(),
            Some("3 lines  ↵ run")
        );
        // Hidden when running, password-masked, checking, completions open,
        // rejection banner open, or pane too narrow.
        assert_eq!(
            run_hint_text(true, false, false, false, false, 1, 600.0),
            None
        );
        assert_eq!(
            run_hint_text(false, true, false, false, false, 1, 600.0),
            None
        );
        assert_eq!(
            run_hint_text(false, false, true, false, false, 1, 600.0),
            None
        );
        assert_eq!(
            run_hint_text(false, false, false, true, false, 1, 600.0),
            None
        );
        assert_eq!(
            run_hint_text(false, false, false, false, true, 1, 600.0),
            None
        );
        assert_eq!(
            run_hint_text(false, false, false, false, false, 1, 180.0),
            None
        );
    }
}
