//! The agent composer (the Swift `AgentComposerView` and
//! `toggleAgentComposer`): over a program that owns the terminal (an
//! agent's TUI), write a prompt with a real editor (several lines, @file
//! mentions from the workspace) and hand it to the program as a paste.
//! ⌘↩ (Ctrl+Return on Linux) sends and presses Return, ⌥⌘↩ (Ctrl+Alt+
//! Return) only pastes, Esc puts focus back in the program; ↑ in an empty
//! composer brings back earlier messages.

use std::cell::RefCell;
use std::sync::Arc;

use gpui_kit::{
    div, prelude::*, px, Context, Entity, EventEmitter, FontWeight, Role, SharedString,
    Subscription, Task, Window,
};
use impulse_kit::chrome::{ChromePalette, Rgba as KitRgba};
use impulse_kit::theme::ResolvedTheme;

use crate::settings::store::SettingsStore;
use crate::terminal::command_editor::{CommandEditor, CommandEditorEvent, EditorKey};
use crate::terminal::view::TerminalView;
use crate::workbench::chrome::{hsla, icon, tooltip};

/// Messages kept for ↑/↓.
const HISTORY_LIMIT: usize = 50;
/// Maximum per-pane drafts kept in memory (LRU eviction).
const DRAFT_LIMIT: usize = 64;
/// Files a mention lists.
const MENTION_LIMIT: usize = 6;

fn is_mention_boundary_before(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | '[')
}

fn is_mention_boundary_after(c: char) -> bool {
    c.is_whitespace() || matches!(c, ')' | ']')
}

/// The byte range of the active `@...` token at `cursor`, returning
/// `(at_start, query_end, token_end)`.
fn mention_span(text: &str, cursor: usize) -> Option<(usize, usize, usize)> {
    let mut at = cursor.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| is_mention_boundary_before(*c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    if !before[start..].starts_with('@') {
        return None;
    }
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| is_mention_boundary_after(*c))
        .map(|(i, _)| at + i)
        .unwrap_or(text.len());
    Some((start, at, end))
}

/// The `@` mention query being typed at `cursor` (after whitespace, `\n`, `(`,
/// `[`, or the start of text).
pub fn mention_query(text: &str, cursor: usize) -> Option<&str> {
    let (start, at, _) = mention_span(text, cursor)?;
    Some(&text[start + 1..at])
}

/// `text` with the active `@` token at `cursor` replaced by `@path `,
/// returning the updated text and the cursor byte offset right after `@path `.
pub fn accept_mention(text: &str, cursor: usize, path: &str) -> Option<(String, usize)> {
    let (start, _, end) = mention_span(text, cursor)?;
    let insertion = format!("@{path} ");
    let new_cursor = start + insertion.len();
    let mut out = String::with_capacity(text.len() - (end - start) + insertion.len());
    out.push_str(&text[..start]);
    out.push_str(&insertion);
    out.push_str(&text[end..]);
    Some((out, new_cursor))
}

/// Messages sent from the composer, oldest first, with ↑/↓ moving through
/// them (the Swift `composerHistory` and `historyIndex`).
#[derive(Default, Debug, PartialEq)]
pub struct History {
    pub items: Vec<String>,
}

impl History {
    /// Remember a sent message (not twice in a row).
    pub fn push(&mut self, message: &str) {
        if self.items.last().map(String::as_str) != Some(message) {
            self.items.push(message.to_string());
            if self.items.len() > HISTORY_LIMIT {
                self.items.remove(0);
            }
        }
    }

    /// ↑: an earlier message, from an empty composer or while already
    /// going back. The new position and its text.
    pub fn back(&self, at: Option<usize>, empty: bool) -> Option<(usize, String)> {
        if self.items.is_empty() || !(empty || at.is_some()) {
            return None;
        }
        let index = at.unwrap_or(self.items.len()).saturating_sub(1);
        Some((index, self.items[index].clone()))
    }

    /// ↓: a later message, or past the newest an empty composer again.
    pub fn forward(&self, at: Option<usize>) -> Option<(Option<usize>, String)> {
        let index = at?;
        Some(if index + 1 < self.items.len() {
            (Some(index + 1), self.items[index + 1].clone())
        } else {
            (None, String::new())
        })
    }
}

/// Per-pane drafts (keyed by terminal `agent.id`, bounded LRU) and shared
/// sent-message history.
#[derive(Default)]
struct KeptState {
    drafts: Vec<(String, String)>,
    history: History,
}

impl KeptState {
    fn draft(&self, key: &str) -> String {
        self.drafts
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn set_draft(&mut self, key: &str, text: String) {
        if let Some(pos) = self.drafts.iter().position(|(k, _)| k == key) {
            self.drafts.remove(pos);
        }
        if !text.is_empty() {
            self.drafts.push((key.to_string(), text));
            if self.drafts.len() > DRAFT_LIMIT {
                self.drafts.remove(0);
            }
        }
    }
}

thread_local! {
    /// Per-pane drafts and the shared sent messages, kept while a composer is closed.
    static KEPT: RefCell<KeptState> = RefCell::new(Default::default());
}

pub enum ComposerEvent {
    /// Paste `text` into the program (and press Return with `submit`).
    Send {
        text: String,
        submit: bool,
    },
    Close,
    /// Ctrl+C: interrupt the program.
    Interrupt,
}

impl EventEmitter<ComposerEvent> for AgentComposer {}

pub struct AgentComposer {
    pub editor: Entity<CommandEditor>,
    palette: ChromePalette,
    theme: ResolvedTheme,
    /// Stable terminal `agent.id` used to isolate drafts per pane.
    pane_id: String,
    /// The agent's name, for "Message Claude Code".
    target: String,
    /// The workspace whose files @ mentions.
    root: String,
    trusted: bool,
    mentions: Vec<String>,
    selected: usize,
    files: Option<(String, Arc<Vec<String>>)>,
    /// Position while browsing sent messages with ↑/↓.
    history_index: Option<usize>,
    _index: Option<Task<()>>,
    _subscription: Subscription,
}

impl AgentComposer {
    pub fn new(
        pane_id: String,
        target: String,
        root: String,
        trusted: bool,
        theme: ResolvedTheme,
        palette: ChromePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        let font_size = (SettingsStore::get(cx).terminal_font_size - 1).max(6) as f32;
        let initial_draft = KEPT.with(|k| k.borrow().draft(&pane_id));
        let editor = cx.new(|cx| {
            let mut editor = CommandEditor::new(false, &theme, cx);
            editor.shell_syntax = false;
            editor.return_submits = false;
            editor.placeholder = "Describe the change… (@ mentions a file)".into();
            editor.font = gpui_kit::font(crate::workbench::UI_FONT);
            editor.font_size = px(font_size);
            editor.set_text(initial_draft, cx);
            editor
        });
        let subscription = cx.subscribe(&editor, |composer, _, event, cx| match event {
            CommandEditorEvent::Changed => {
                let text = composer.text(cx);
                let cursor = composer.cursor(cx);
                let pane_id = composer.pane_id.clone();
                KEPT.with(|k| k.borrow_mut().set_draft(&pane_id, text.clone()));
                composer.update_mentions(&text, cursor, cx);
            }
            CommandEditorEvent::CursorMoved => {
                let text = composer.text(cx);
                let cursor = composer.cursor(cx);
                composer.update_mentions(&text, cursor, cx);
            }
            CommandEditorEvent::Submit { .. } => composer.send(true, cx),
            CommandEditorEvent::Key(key) => composer.key(*key, cx),
            CommandEditorEvent::PasteOther => composer.paste_other(cx),
            _ => {}
        });
        AgentComposer {
            editor,
            palette,
            theme,
            pane_id,
            target,
            root,
            trusted,
            mentions: Vec::new(),
            selected: 0,
            files: None,
            history_index: None,
            _index: None,
            _subscription: subscription,
        }
    }

    /// Re-apply theme, chrome palette, and editor colors at runtime.
    pub fn set_theme(
        &mut self,
        theme: ResolvedTheme,
        palette: ChromePalette,
        cx: &mut Context<Self>,
    ) {
        let font_size = (SettingsStore::get(cx).terminal_font_size - 1).max(6) as f32;
        let colors = crate::terminal::command_editor::EditorColors::new(&theme);
        self.editor.update(cx, |editor, cx| {
            editor.colors = colors;
            editor.font_size = px(font_size);
            cx.notify();
        });
        self.theme = theme;
        self.palette = palette;
        cx.notify();
    }

    fn text(&self, cx: &gpui_kit::App) -> String {
        self.editor.read(cx).text().to_string()
    }

    fn cursor(&self, cx: &gpui_kit::App) -> usize {
        self.editor.read(cx).cursor()
    }

    pub(crate) fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        let end = text.len();
        self.set_text_at(text, end, cx);
    }

    fn set_text_at(&mut self, text: String, cursor: usize, cx: &mut Context<Self>) {
        let pane_id = self.pane_id.clone();
        KEPT.with(|k| k.borrow_mut().set_draft(&pane_id, text.clone()));
        self.editor
            .update(cx, |e, cx| e.set_text_at(text.clone(), cursor, cx));
        self.update_mentions(&text, cursor, cx);
    }

    fn paste_other(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let shell = impulse_kit::shell::login::default_shell_type();
        if let Some(payload) = crate::terminal::view::clipboard_paths_payload(&item, shell) {
            self.editor
                .update(cx, |editor, cx| editor.insert_text(&payload, cx));
        }
    }

    fn key(&mut self, key: EditorKey, cx: &mut Context<Self>) {
        let listing = !self.mentions.is_empty();
        match key {
            EditorKey::AlternateSubmit => self.send(false, cx),
            EditorKey::Escape if listing => {
                self.mentions.clear();
                self.editor
                    .update(cx, |e, _| e.capture_vertical_arrows = false);
            }
            EditorKey::Escape => cx.emit(ComposerEvent::Close),
            EditorKey::Up if listing => {
                self.selected = (self.selected + self.mentions.len() - 1) % self.mentions.len()
            }
            EditorKey::Down if listing => self.selected = (self.selected + 1) % self.mentions.len(),
            EditorKey::Up => {
                let empty = self.text(cx).is_empty();
                let back = KEPT.with(|k| k.borrow().history.back(self.history_index, empty));
                if let Some((index, text)) = back {
                    self.history_index = Some(index);
                    self.set_text(text, cx);
                }
            }
            EditorKey::Down => {
                let forward = KEPT.with(|k| k.borrow().history.forward(self.history_index));
                if let Some((index, text)) = forward {
                    self.history_index = index;
                    self.set_text(text, cx);
                }
            }
            EditorKey::Tab => {
                if let Some(path) = self.mentions.get(self.selected).cloned() {
                    self.accept(&path, cx);
                }
            }
            EditorKey::ControlC => cx.emit(ComposerEvent::Interrupt),
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn send(&mut self, submit: bool, cx: &mut Context<Self>) {
        let message = self.text(cx).trim().to_string();
        if message.is_empty() {
            return;
        }
        KEPT.with(|k| k.borrow_mut().history.push(&message));
        self.history_index = None;
        self.set_text(String::new(), cx);
        cx.emit(ComposerEvent::Send {
            text: message,
            submit,
        });
    }

    // MARK: @ mentions

    fn update_mentions(&mut self, text: &str, cursor: usize, cx: &mut Context<Self>) {
        let Some(query) = mention_query(text, cursor).map(str::to_string) else {
            self.mentions.clear();
            self.editor
                .update(cx, |e, _| e.capture_vertical_arrows = false);
            return cx.notify();
        };
        if self.root.is_empty() {
            return;
        }
        let files = match &self.files {
            Some((root, files)) if *root == self.root => files.clone(),
            Some(_) | None => {
                self.files = Some((self.root.clone(), Arc::default()));
                let (root, trusted) = (self.root.clone(), self.trusted);
                let listing = cx.background_executor().spawn(async move {
                    impulse_git::file_index::files(
                        &root,
                        impulse_git::file_index::DEFAULT_LIMIT,
                        trusted,
                    )
                });
                self._index = Some(cx.spawn(async move |this, cx| {
                    let files = listing.await;
                    let _ = this.update(cx, |composer, cx| {
                        composer.files = Some((composer.root.clone(), Arc::new(files)));
                        let text = composer.text(cx);
                        let cursor = composer.cursor(cx);
                        composer.update_mentions(&text, cursor, cx);
                    });
                }));
                return;
            }
        };
        self.mentions = impulse_kit::fuzzy::rank(&files, &query, MENTION_LIMIT, true, |f| f)
            .into_iter()
            .map(|(path, _)| path.clone())
            .collect();
        self.selected = 0;
        let has_mentions = !self.mentions.is_empty();
        self.editor
            .update(cx, |e, _| e.capture_vertical_arrows = has_mentions);
        cx.notify();
    }

    fn accept(&mut self, path: &str, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let cursor = self.cursor(cx);
        if let Some((updated, new_cursor)) = accept_mention(&text, cursor, path) {
            self.set_text_at(updated, new_cursor, cx);
        }
        self.mentions.clear();
        self.editor
            .update(cx, |e, _| e.capture_vertical_arrows = false);
        cx.notify();
    }

    fn mention_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .p(px(4.))
            .rounded(px(6.))
            .bg(hsla(p.raised))
            .children(self.mentions.iter().enumerate().map(|(index, path)| {
                let chosen = path.clone();
                let selected = index == self.selected;
                div()
                    .id(("mention", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(22.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .when(selected, |d| d.bg(hsla(p.selection)))
                    .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .cursor_pointer()
                    .on_click(cx.listener(move |composer, _, _, cx| composer.accept(&chosen, cx)))
                    .child(icon("file", 11., p.text_tertiary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .whitespace_nowrap()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(hsla(p.text))
                            .child(path.clone()),
                    )
            }))
    }
}

/// The Swift `KeyHint`: a shortcut in a hairline box (3 of padding: GPUI
/// adds the border to the width, SwiftUI doesn't).
pub(crate) fn key_hint(text: &str, p: &ChromePalette) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(3.))
        .h(px(16.))
        .rounded(px(3.))
        .border_1()
        .border_color(hsla(p.hairline_strong))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(p.text_tertiary))
        .child(text.to_string())
}

/// The composer's shortcuts as the platform writes them.
fn hints() -> [&'static str; 3] {
    if cfg!(target_os = "macos") {
        ["⌘↩", "⌥⌘↩", "esc"]
    } else {
        ["Ctrl+↩", "Ctrl+Alt+↩", "Esc"]
    }
}

impl Render for AgentComposer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let c = KitRgba::from_hex;
        let theme = &self.theme;
        let [send, paste, escape] = hints();
        let title: SharedString = if self.target.is_empty() {
            "Message".into()
        } else {
            format!("Message {}", self.target).into()
        };
        let caption = |text: &'static str| {
            div()
                .text_size(px(10.5))
                .text_color(hsla(p.text_tertiary))
                .child(text)
        };
        let has_text = !self.text(cx).trim().is_empty();
        let hover_bg = hsla(p.hover);
        let send_button = div()
            .id("composer-send")
            .role(Role::Button)
            .aria_label("Send message")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .py(px(1.))
            .rounded(px(4.))
            .when(!has_text, |d| {
                d.opacity(0.6).tooltip(tooltip("Type a message to send"))
            })
            .when(has_text, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(tooltip(format!("Send message ({send})")))
                    .on_click(cx.listener(|composer, _, _, cx| composer.send(true, cx)))
            })
            .child(key_hint(send, &p))
            .child(caption("send"));
        let paste_button = div()
            .id("composer-paste")
            .role(Role::Button)
            .aria_label("Paste without sending")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .py(px(1.))
            .rounded(px(4.))
            .when(!has_text, |d| {
                d.opacity(0.6).tooltip(tooltip("Type a message to paste"))
            })
            .when(has_text, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(tooltip(format!(
                        "Paste into terminal without submitting ({paste})"
                    )))
                    .on_click(cx.listener(|composer, _, _, cx| composer.send(false, cx)))
            })
            .child(key_hint(paste, &p))
            .child(caption("paste"));
        let close_button = div()
            .id("composer-close")
            .role(Role::Button)
            .aria_label("Close composer")
            .flex()
            .flex_none()
            .items_center()
            .px(px(3.))
            .py(px(1.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .tooltip(tooltip(format!("Close composer ({escape})")))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::Close)))
            .child(key_hint(escape, &p));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .min_w_0()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .bg(hsla(c(&theme.bg_dark)))
            .border_t_1()
            .border_color(hsla(c(&theme.border)))
            .font_family(crate::workbench::UI_FONT)
            .when(!self.mentions.is_empty(), |d| {
                d.child(self.mention_list(cx))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .overflow_hidden()
                    .child(div().flex_none().child(icon("bot", 12., p.accent)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text_secondary))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .child(send_button)
                            .child(paste_button)
                            .child(close_button),
                    ),
            )
            .child(
                div()
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(hsla(c(&theme.bg)))
                    .border_1()
                    .border_color(hsla(p.accent.opacity(0.6)))
                    .child(self.editor.clone()),
            )
    }
}

impl TerminalView {
    /// Open the composer over the program (an agent's TUI), unless one is
    /// open already. `root` is the workspace @ mentions list files from.
    pub(crate) fn open_composer_at(&mut self, root: String, trusted: bool, cx: &mut Context<Self>) {
        if self.agent.composer.is_some() {
            self.agent.composer_focus_pending = true;
            return cx.notify();
        }
        let pane_id = self.agent.id.clone();
        let target = self
            .agent
            .agent
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        let (theme, palette) = (self.theme.clone(), self.palette.clone());
        let composer =
            cx.new(|cx| AgentComposer::new(pane_id, target, root, trusted, theme, palette, cx));
        cx.subscribe(
            &composer,
            |view, composer, event: &ComposerEvent, cx| match event {
                ComposerEvent::Send { text, submit } => {
                    let sent = view.paste_into_program(text, *submit, cx);
                    if !sent {
                        // Refused (e.g. agent is blocked on an input prompt):
                        // restore the draft and keep the composer open.
                        composer.update(cx, |c, cx| c.set_text(text.clone(), cx));
                        let agent = view.agent.agent.as_ref().map(|a| a.display_name.clone());
                        cx.emit(crate::agents::tracker::AgentSignal::ReturnHeld(
                            agent.unwrap_or_default(),
                        ));
                    } else if *submit {
                        view.close_composer(cx);
                    }
                }
                ComposerEvent::Close => view.close_composer(cx),
                ComposerEvent::Interrupt => view.backend.write(&[0x03]),
            },
        )
        .detach();
        self.agent.composer = Some(composer);
        self.agent.composer_focus_pending = true;
        cx.notify();
    }

    /// Open the composer at the terminal's own folder (the agent asked for
    /// input and the setting says to).
    pub(crate) fn open_composer(&mut self, cx: &mut Context<Self>) {
        if self.direct {
            let root = self.cwd.clone();
            self.open_composer_at(root, false, cx);
        }
    }

    /// Close it; the program gets the keyboard back at the next frame.
    pub(crate) fn close_composer(&mut self, cx: &mut Context<Self>) {
        if self.agent.composer.take().is_some() {
            self.agent.composer_focus_pending = true;
            cx.notify();
        }
    }

    /// The composer's element, giving it the keyboard when it just opened.
    /// Only over a program that owns the terminal: at a prompt the input
    /// bar is the place to type.
    pub(crate) fn composer_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let composer = self.agent.composer.clone().filter(|_| self.direct)?;
        if std::mem::take(&mut self.agent.composer_focus_pending) {
            let handle = composer.read(cx).editor.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
        Some(composer.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_work_at_cursor_across_lines_and_delimiters() {
        assert_eq!(mention_query("look at @src/ma", 15), Some("src/ma"));
        assert_eq!(mention_query("@", 1), Some(""));
        assert_eq!(mention_query("look at src", 11), None);
        // After newline, (, [, or start of text.
        assert_eq!(mention_query("a\n@b", 4), Some("b"));
        assert_eq!(mention_query("see (@src/ma)", 12), Some("src/ma"));
        assert_eq!(mention_query("see [@src/ma]", 12), Some("src/ma"));
        // Email address / mid-word @ does not trigger.
        assert_eq!(mention_query("user@example.com", 16), None);
        assert_eq!(mention_query("@a done ", 8), None);
        // Mid-text editing: cursor sits on an earlier mention while more text follows.
        let mid = "fix @ma and check tests";
        assert_eq!(mention_query(mid, 7), Some("ma"));
        assert_eq!(mention_query(mid, 11), None);
        assert_eq!(
            accept_mention("fix @ma", 7, "src/main.rs"),
            Some(("fix @src/main.rs ".into(), 17))
        );
        assert_eq!(
            accept_mention("fix @ma\nnext line", 7, "src/main.rs"),
            Some(("fix @src/main.rs \nnext line".into(), 17))
        );
        assert_eq!(
            accept_mention("see (@ma)", 8, "src/main.rs"),
            Some(("see (@src/main.rs )".into(), 18))
        );
        assert_eq!(
            accept_mention(
                "fix @ma|in.rs rest".replace('|', "").as_str(),
                7,
                "src/main.rs"
            ),
            Some(("fix @src/main.rs  rest".into(), 17))
        );
        assert_eq!(accept_mention("fix", 3, "src/main.rs"), None);
    }

    #[test]
    fn kept_drafts_are_isolated_per_pane_and_bounded() {
        let mut kept = KeptState::default();
        kept.set_draft("pane-a", "draft a".into());
        kept.set_draft("pane-b", "draft b".into());
        assert_eq!(kept.draft("pane-a"), "draft a");
        assert_eq!(kept.draft("pane-b"), "draft b");
        assert_eq!(kept.draft("pane-c"), "");
        // Clearing removes the entry.
        kept.set_draft("pane-a", String::new());
        assert_eq!(kept.draft("pane-a"), "");
        assert_eq!(kept.draft("pane-b"), "draft b");
        // Bounded LRU eviction.
        for i in 0..(DRAFT_LIMIT + 10) {
            kept.set_draft(&format!("pane-{i}"), format!("text-{i}"));
        }
        assert_eq!(kept.drafts.len(), DRAFT_LIMIT);
        assert_eq!(kept.draft("pane-0"), "");
        assert_eq!(
            kept.draft(&format!("pane-{}", DRAFT_LIMIT + 9)),
            format!("text-{}", DRAFT_LIMIT + 9)
        );
    }

    #[test]
    fn history_goes_back_from_an_empty_composer() {
        let mut history = History::default();
        assert_eq!(history.back(None, true), None);
        history.push("one");
        history.push("two");
        history.push("two");
        assert_eq!(history.items, vec!["one", "two"]);
        // Typing something: ↑ moves the cursor, not through history.
        assert_eq!(history.back(None, false), None);
        assert_eq!(history.back(None, true), Some((1, "two".into())));
        assert_eq!(history.back(Some(1), false), Some((0, "one".into())));
        assert_eq!(history.back(Some(0), false), Some((0, "one".into())));
        assert_eq!(history.forward(Some(0)), Some((Some(1), "two".into())));
        assert_eq!(history.forward(Some(1)), Some((None, String::new())));
        assert_eq!(history.forward(None), None);
        for n in 0..60 {
            history.push(&n.to_string());
        }
        assert_eq!(history.items.len(), HISTORY_LIMIT);
        assert_eq!(history.items.last().map(String::as_str), Some("59"));
    }
}
