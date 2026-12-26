//! The Problems tab and the status bar's counts (the Swift
//! `ProblemsSurface` and `WindowModel.problemsByPath`): every diagnostic
//! the window's language servers report, open files or not (servers like
//! rust-analyzer report the whole workspace), by file with files holding
//! errors first. Filter by severity or text, click a problem to open its
//! file there, copy them all as a prompt for an agent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, FontWeight, ListAlignment, ListState, SharedString, Subscription, WeakEntity,
    Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba};
use impulse_kit::problems::{self, Problem, ProblemCounts, Severity};

use crate::ui::context_menu::{DropdownMenuButton as _, MenuSpec};
use crate::workbench::chrome::parts::Part;
use crate::workbench::chrome::{abbreviate_home, hsla, icon};
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

/// A problem's row whose message takes one line, about.
const ROW_HEIGHT: gpui_kit::Pixels = px(23.);

const MONO_FONT: &str = "JetBrains Mono";

/// The window's diagnostics: by file, then by the server that sent them,
/// each server's last report replacing its previous one.
#[derive(Default)]
pub struct ProblemStore {
    by_path: HashMap<String, BTreeMap<String, Vec<Problem>>>,
    /// Kept with each change.
    counts: ProblemCounts,
    /// A change waits to be shown (`Workbench::record_problems`).
    waiting: bool,
}

/// How long changed problems wait to be shown: a server checking a project
/// reports its files one after another.
const SHOWN_AFTER: std::time::Duration = std::time::Duration::from_millis(50);

impl ProblemStore {
    /// One server's problems for `path`; false when nothing changed.
    pub fn set(&mut self, path: &str, server: &str, list: Vec<Problem>) -> bool {
        let servers = self.by_path.entry(path.to_string()).or_default();
        if servers.get(server).map_or(&[][..], Vec::as_slice) == list {
            if servers.is_empty() {
                self.by_path.remove(path);
            }
            return false;
        }
        let count = |list: &[Problem]| problems::counts(list);
        let now = count(&list);
        let before = if list.is_empty() {
            servers.remove(server)
        } else {
            servers.insert(server.to_string(), list)
        };
        if servers.is_empty() {
            self.by_path.remove(path);
        }
        let before = count(&before.unwrap_or_default());
        self.counts.errors = self.counts.errors + now.errors - before.errors;
        self.counts.warnings = self.counts.warnings + now.warnings - before.warnings;
        self.counts.others = self.counts.others + now.others - before.others;
        true
    }

    pub fn all(&self) -> Vec<Problem> {
        self.by_path
            .values()
            .flat_map(|servers| servers.values().flatten().cloned())
            .collect()
    }

    pub fn counts(&self) -> ProblemCounts {
        self.counts
    }

    /// The files any server reported on.
    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.by_path.keys()
    }
}

/// A server's diagnostics for `path` as problems (1-based positions, as
/// the server counts columns). One without a severity reads as an error,
/// as LSP leaves that to the client.
pub fn problems_from_diagnostics(
    path: &str,
    diagnostics: &[lsp_types::Diagnostic],
) -> Vec<Problem> {
    use lsp_types::{DiagnosticSeverity as S, NumberOrString};
    diagnostics
        .iter()
        .map(|d| Problem {
            path: path.to_string(),
            line: d.range.start.line as usize + 1,
            column: d.range.start.character as usize + 1,
            severity: match d.severity {
                Some(S::WARNING) => Severity::Warning,
                Some(S::INFORMATION) => Severity::Info,
                Some(S::HINT) => Severity::Hint,
                _ => Severity::Error,
            },
            message: d.message.clone(),
            source: d.source.clone(),
            code: d.code.as_ref().map(|code| match code {
                NumberOrString::Number(n) => n.to_string(),
                NumberOrString::String(s) => s.clone(),
            }),
        })
        .collect()
}

/// `path` under `root` without it; elsewhere, with the home folder as `~`.
fn relative(path: &str, root: &str) -> String {
    if path == root {
        return String::new();
    }
    match path.strip_prefix(root).and_then(|r| r.strip_prefix('/')) {
        Some(rest) if !root.is_empty() => rest.to_string(),
        _ => abbreviate_home(path),
    }
}

/// At most two of a message's lines, as the Swift row's `lineLimit(2)`.
fn two_lines(message: &str) -> String {
    let lines: Vec<&str> = message.lines().collect();
    if lines.len() <= 2 {
        return message.to_string();
    }
    format!("{}\n{}…", lines[0], lines[1])
}

pub enum ProblemsEvent {
    Open(Problem),
}

/// A row of the list.
#[derive(Clone, PartialEq)]
enum Row {
    File {
        path: String,
        count: usize,
        collapsed: bool,
    },
    Problem(Problem),
}

pub struct ProblemsView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    store: Entity<ProblemStore>,
    /// The workspace folder paths are shown relative to.
    root: String,
    severities: HashSet<Severity>,
    filter: Entity<InputState>,
    collapsed: HashSet<String>,
    /// The rows on show, by file, kept until the problems, the filter or
    /// what's collapsed change (`changed`).
    rows: Rc<Vec<Row>>,
    list: ListState,
    /// The list's width when `hint_heights` last gave its rows heights.
    hinted: Option<gpui_kit::Pixels>,
    changed: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProblemsEvent> for ProblemsView {}

impl ProblemsView {
    pub fn new(
        store: Entity<ProblemStore>,
        root: String,
        palette: ChromePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter")
                // A search field's placeholder, as NSSearchField draws it.
                .placeholder_color(Some(crate::workbench::chrome::hsla(palette.text_secondary)))
                .clean_on_escape()
        });
        let subscriptions = vec![
            cx.observe(&store, |view, _, cx| view.rows_changed(cx)),
            cx.subscribe(&filter, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.rows_changed(cx);
                }
            }),
        ];
        ProblemsView {
            palette,
            focus: cx.focus_handle(),
            store,
            root,
            severities: Severity::ALL.into_iter().collect(),
            filter,
            collapsed: HashSet::new(),
            rows: Default::default(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            hinted: None,
            changed: true,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// The problems the toggles and the filter leave.
    fn visible(&self, cx: &App) -> Vec<Problem> {
        let all = self.store.read(cx).all();
        problems::filter(&all, &self.severities, &self.filter.read(cx).value())
    }

    fn rows_changed(&mut self, cx: &mut Context<Self>) {
        self.changed = true;
        cx.notify();
    }

    /// Make the rows again if something changed. Only those that differ are
    /// spliced, so the list stays where it was scrolled.
    fn sync_rows(&mut self, cx: &App) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        let mut rows = Vec::new();
        for (path, group) in problems::grouped(&self.visible(cx)) {
            let collapsed = self.collapsed.contains(&path);
            rows.push(Row::File {
                path,
                count: group.len(),
                collapsed,
            });
            if !collapsed {
                rows.extend(group.into_iter().map(Row::Problem));
            }
        }
        let same = |a: &[Row], b: &[Row]| a.iter().zip(b).take_while(|(a, b)| a == b).count();
        let prefix = same(&self.rows, &rows);
        let suffix = self.rows[prefix..]
            .iter()
            .rev()
            .zip(rows[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        self.list.splice(
            prefix..self.rows.len() - suffix,
            rows.len() - prefix - suffix,
        );
        self.hinted = None;
        self.rows = Rc::new(rows);
    }

    /// Give the rows not drawn yet a height, so the scrollbar is sized for
    /// all of them. The list forgets it when it's laid out at a new width.
    fn hint_heights(&mut self) {
        let width = self.list.viewport_bounds().size.width;
        if self.hinted != Some(width) {
            self.hinted = Some(width);
            let _ = self.list.clone().with_uniform_item_height(ROW_HEIGHT);
        }
    }

    /// Error, warning, and info (which takes hints along) on or off.
    fn toggle(&mut self, severity: Severity, cx: &mut Context<Self>) {
        let on = self.severities.contains(&severity);
        let mut set = vec![severity];
        if severity == Severity::Info {
            set.push(Severity::Hint);
        }
        for severity in set {
            if on {
                self.severities.remove(&severity);
            } else {
                self.severities.insert(severity);
            }
        }
        self.rows_changed(cx);
    }

    fn severity_toggle(
        &self,
        severity: Severity,
        count: usize,
        name: &'static str,
        color: Rgba,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let on = self.severities.contains(&severity);
        let help: SharedString =
            format!("{} {}s", if on { "Hide" } else { "Show" }, severity.label()).into();
        div()
            .id(severity.label())
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .h(px(22.))
            .rounded(px(4.))
            .when(on, |d| d.bg(hsla(p.raised)))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle(severity, cx)))
            .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
            .child(icon(name, 11., if on { color } else { p.text_tertiary }))
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(hsla(if on { p.text } else { p.text_tertiary }))
                    .child(count.to_string()),
            )
    }

    fn header(
        &self,
        counts: ProblemCounts,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let view = cx.entity().downgrade();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(44.))
            .px(px(14.))
            .bg(hsla(p.panel))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child("Problems"),
            )
            .child(self.severity_toggle(Severity::Error, counts.errors, "circle-x", p.danger, cx))
            .child(self.severity_toggle(
                Severity::Warning,
                counts.warnings,
                "triangle-alert",
                p.warning,
                cx,
            ))
            .child(self.severity_toggle(Severity::Info, counts.others, "info", p.info, cx))
            .child(div().flex_1())
            .child(
                // Swift's plain field with its icon in a 26-high `raised`
                // capsule, 160 for the text.
                crate::workbench::chrome::chrome_text_field(
                    &self.filter,
                    "list-filter",
                    p,
                    window,
                    cx,
                )
                .h(px(26.))
                .w(px(194.))
                .rounded(px(metrics::RADIUS))
                .bg(hsla(p.raised))
                .border_0(),
            )
            .child(
                Button::new("fix-with-agent")
                    .ghost()
                    .compact()
                    .icon(gpui_kit::component::Icon::empty().path("icons/bot.svg"))
                    .label("Fix with Agent")
                    .tooltip("Send to an agent or copy as a prompt")
                    .dropdown(move |window, cx| {
                        // The prompt is only made when it's sent or copied.
                        let empty = view.upgrade().is_none_or(|v| v.read(cx).rows.is_empty());
                        let (sent, copied) = (view.clone(), view.clone());
                        let prompt = |view: &WeakEntity<Self>, cx: &App| {
                            let view = view.upgrade()?;
                            let view = view.read(cx);
                            Some(problems::prompt(&view.visible(cx), Some(&view.root), 100))
                        };
                        crate::agents::send::agent_menu_spec(
                            MenuSpec::new(),
                            "Send to",
                            !empty,
                            Rc::new(move |_, cx| prompt(&sent, cx)),
                            None,
                            window,
                            cx,
                        )
                        .item_enabled(
                            "Copy as Prompt",
                            !empty,
                            move |_, cx| {
                                if let Some(text) = prompt(&copied, cx) {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text))
                                }
                            },
                        )
                    }),
            )
    }

    fn file_header(
        &self,
        path: &str,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let file = Path::new(path);
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder = relative(
            &file
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default(),
            &self.root,
        );
        let key = path.to_string();
        div()
            .id(SharedString::from(format!("problems-file:{path}")))
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(14.))
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.collapsed.remove(&key) {
                    view.collapsed.insert(key.clone());
                }
                view.rows_changed(cx);
            }))
            .child(icon(
                if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                11.,
                p.text_tertiary,
            ))
            .child(icon("file", 12., p.text_secondary))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child(name),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
                    .child(folder),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(MONO_FONT)
                    .text_size(px(10.))
                    .text_color(hsla(p.text_tertiary))
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn problem_row(&self, id: usize, problem: &Problem, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let (name, color) = match problem.severity {
            Severity::Error => ("circle-x", p.danger),
            Severity::Warning => ("triangle-alert", p.warning),
            Severity::Info | Severity::Hint => ("info", p.info),
        };
        let source = problem.source.as_ref().map(|source| {
            [Some(source.as_str()), problem.code.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        });
        let open = problem.clone();
        div()
            .id(("problem", id))
            .w_full()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(8.))
            .pl(px(44.))
            .pr(px(14.))
            .py(px(4.))
            .hover(|s| s.bg(hsla(p.hover)))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ProblemsEvent::Open(open.clone()))))
            .child(div().pt(px(2.)).child(icon(name, 12., color)))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(hsla(p.text))
                    .line_clamp(2)
                    .child(two_lines(&problem.message)),
            )
            .children(source.map(|source| {
                div()
                    .flex_none()
                    .max_w(px(220.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .pt(px(1.))
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
                    .child(source)
            }))
            .child(div().flex_1().min_w(px(8.)))
            .child(
                div()
                    .flex_none()
                    .pt(px(1.))
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(format!("{}:{}", problem.line, problem.column)),
            )
            .into_any_element()
    }

    fn empty(&self, nothing_reported: bool) -> impl IntoElement {
        let p = &self.palette;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(icon("circle-check", 22., p.success))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(p.text_secondary))
                    .child(if nothing_reported {
                        "No problems reported."
                    } else {
                        "Nothing matches the filter."
                    }),
            )
            .when(nothing_reported, |d| {
                d.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_tertiary))
                        .child("Language servers report problems for the files they've checked."),
                )
            })
    }
}

impl Render for ProblemsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_rows(cx);
        self.hint_heights();
        let counts = self.store.read(cx).counts();
        let body = if self.rows.is_empty() {
            self.empty(counts.total() == 0).into_any_element()
        } else {
            let rows = self.rows.clone();
            div()
                .id("problems-list")
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    gpui_kit::list(
                        self.list.clone(),
                        cx.processor(move |view, index: usize, _, cx| match rows.get(index) {
                            Some(Row::File {
                                path,
                                count,
                                collapsed,
                            }) => view.file_header(path, *count, *collapsed, cx),
                            Some(Row::Problem(problem)) => view.problem_row(index, problem, cx),
                            None => div().into_any_element(),
                        }),
                    )
                    .flex_1()
                    .py(px(6.)),
                )
                .vertical_scrollbar(&self.list)
                .into_any_element()
        };
        div()
            .id("problems")
            .track_focus(&self.focus)
            .key_context("Problems")
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(self.palette.content))
            .child(self.header(counts, window, cx))
            .child(body)
    }
}

impl Workbench {
    /// A language server's diagnostics for one file, kept for Problems and
    /// the status bar, shown together with what comes right after it.
    pub(crate) fn record_problems(
        &mut self,
        server: &str,
        params: &lsp_types::PublishDiagnosticsParams,
        cx: &mut Context<Self>,
    ) {
        let path = impulse_kit::uri::uri_to_file_path(params.uri.as_str());
        let list = problems_from_diagnostics(&path, &params.diagnostics);
        let waits = self.problems.update(cx, |store, _| {
            store.set(&path, server, list) && !std::mem::replace(&mut store.waiting, true)
        });
        if !waits {
            return;
        }
        cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(SHOWN_AFTER).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.problems.update(cx, |store, cx| {
                    store.waiting = false;
                    cx.notify();
                });
                workbench.refresh_part(Part::StatusBar, cx);
            });
        })
        .detach();
    }

    /// The window's language-server diagnostics as a tab (one per
    /// workspace).
    pub(crate) fn show_problems(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::Problems(view)) =
            self.reveal_tool(|s| matches!(s, Surface::Problems(_)), window, cx)
        {
            view.update(cx, |view, cx| view.focus(window, cx));
            return;
        }
        let (store, palette) = (self.problems.clone(), self.palette.clone());
        let root = self.workspace().root.to_string_lossy().into_owned();
        let view = cx.new(|cx| ProblemsView::new(store, root, palette, window, cx));
        cx.subscribe_in(
            &view,
            window,
            |workbench, _, event, window, cx| match event {
                ProblemsEvent::Open(problem) => {
                    workbench.open_file(&PathBuf::from(&problem.path), window, cx);
                    if let Some(editor) = workbench.active_editor().cloned() {
                        let position = lsp_types::Position::new(
                            problem.line.saturating_sub(1) as u32,
                            problem.column.saturating_sub(1) as u32,
                        );
                        editor.update(cx, |editor, cx| editor.go_to(position, window, cx));
                    }
                }
            },
        )
        .detach();
        let index = self.active;
        self.add_tab(index, Surface::Problems(view), window, cx);
    }

    /// The status bar's error and warning counts, when there are problems:
    /// a click shows them.
    pub(crate) fn problems_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let counts = self.problems.read(cx).counts();
        if counts.total() == 0 {
            return None;
        }
        let p = &self.palette;
        let help: SharedString = format!(
            "Problems: {} errors, {} warnings",
            counts.errors, counts.warnings
        )
        .into();
        let errors = counts.errors > 0;
        Some(
            div()
                .id("status-problems")
                .flex()
                .items_center()
                .gap(px(5.))
                .text_color(hsla(if errors { p.danger } else { p.text_secondary }))
                .on_click(
                    cx.listener(|workbench, _, window, cx| workbench.show_problems(window, cx)),
                )
                .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                .child(icon(
                    if errors { "circle-x" } else { "triangle-alert" },
                    metrics::ICON_SMALL,
                    if errors { p.danger } else { p.text_secondary },
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .font_family(MONO_FONT)
                        .child(counts.errors.to_string())
                        .child({
                            let color = if counts.warnings > 0 {
                                p.warning
                            } else {
                                p.text_tertiary
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .text_color(hsla(color))
                                .child(icon("triangle-alert", 10., color))
                                .child(counts.warnings.to_string())
                        }),
                )
                .into_any_element(),
        )
    }

    /// The files whose diagnostics are current: open with a server, or
    /// reported on.
    pub(crate) fn checked_files(&self, cx: &App) -> Vec<String> {
        let mut files: HashSet<String> = self.problems.read(cx).paths().cloned().collect();
        files.extend(
            self.workspaces
                .iter()
                .flat_map(|w| w.all_surfaces())
                .filter_map(Surface::editor)
                .filter(|e| !e.read(cx).server_names().is_empty())
                .map(|e| e.read(cx).path.to_string_lossy().into_owned()),
        );
        files.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range};

    fn diagnostic(line: u32, severity: Option<DiagnosticSeverity>, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range::new(Position::new(line, 4), Position::new(line, 9)),
            severity,
            message: message.into(),
            ..Default::default()
        }
    }

    #[test]
    fn diagnostics_become_one_based_problems() {
        let mut with_code = diagnostic(0, Some(DiagnosticSeverity::WARNING), "unused");
        with_code.source = Some("rustc".into());
        with_code.code = Some(NumberOrString::Number(42));
        let list = problems_from_diagnostics(
            "/r/a.rs",
            &[
                with_code,
                diagnostic(9, None, "no severity"),
                diagnostic(2, Some(DiagnosticSeverity::HINT), "hint"),
            ],
        );
        assert_eq!((list[0].line, list[0].column), (1, 5));
        assert_eq!(list[0].severity, Severity::Warning);
        assert_eq!(list[0].code.as_deref(), Some("42"));
        assert_eq!(list[0].source.as_deref(), Some("rustc"));
        assert_eq!(list[1].severity, Severity::Error);
        assert_eq!(list[2].severity, Severity::Hint);
        assert!(list.iter().all(|p| p.path == "/r/a.rs"));
    }

    #[test]
    fn each_server_replaces_its_own_report() {
        let mut store = ProblemStore::default();
        let a = problems_from_diagnostics("/r/a.rs", &[diagnostic(0, None, "x")]);
        let b = problems_from_diagnostics(
            "/r/a.rs",
            &[diagnostic(1, Some(DiagnosticSeverity::WARNING), "y")],
        );
        assert!(store.set("/r/a.rs", "rust-analyzer", a.clone()));
        assert!(!store.set("/r/a.rs", "rust-analyzer", a));
        assert!(store.set("/r/a.rs", "clippy", b));
        assert_eq!(
            store.counts(),
            ProblemCounts {
                errors: 1,
                warnings: 1,
                others: 0
            }
        );
        assert!(store.set("/r/a.rs", "rust-analyzer", Vec::new()));
        assert_eq!(store.all().len(), 1);
        assert_eq!((store.counts().errors, store.counts().warnings), (0, 1));
        assert!(store.set("/r/a.rs", "clippy", Vec::new()));
        assert_eq!(store.counts(), ProblemCounts::default());
        assert_eq!(store.paths().count(), 0);
        assert!(!store.set("/r/b.rs", "clippy", Vec::new()));
    }

    #[test]
    fn messages_keep_two_lines() {
        assert_eq!(two_lines("a"), "a");
        assert_eq!(two_lines("a\nb"), "a\nb");
        assert_eq!(two_lines("a\nb\nc"), "a\nb…");
    }

    #[test]
    fn folders_show_relative_to_the_workspace() {
        assert_eq!(relative("/r/src", "/r"), "src");
        assert_eq!(relative("/r", "/r"), "");
        assert_eq!(relative("/rx/src", "/r"), "/rx/src");
    }
}
