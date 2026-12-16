//! The sidebar's project search (the Swift `SidebarSearchBar` and
//! `SearchResultsList`): a field searching file contents as you type
//! (Return searches at once), Match Case, a Replace row whose matches show
//! struck through with the replacement after them, and Replace All, which
//! asks first, leaves files with unsaved edits alone, and can be undone
//! while the files still hold what it wrote.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    div, prelude::*, px, uniform_list, Context, Entity, EventEmitter, FontWeight, ScrollStrategy,
    SharedString, StyledText, Subscription, Task, TextRun, UniformListScrollHandle, Window,
};
use impulse_git::search::{SearchResult, StopOnDrop};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::project_replace::{self, Segment};

use crate::workbench_chrome::{hsla, icon, system_secondary, system_tertiary};

/// How many results the list shows (the Swift content search limit).
const LIMIT: usize = 500;

/// A result's height: its name, its line's text, and the space around them.
const ROW_HEIGHT: f32 = 40.;

pub enum SearchPanelEvent {
    Open(PathBuf, Option<u32>),
    /// Close Search: back to the file tree.
    Close,
    ReplaceAll {
        query: String,
        replacement: String,
        case_sensitive: bool,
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
        let guard = StopOnDrop::default();
        let stop = guard.0.clone();
        let (sender, receiver) = async_channel::unbounded();
        cx.background_executor()
            .spawn(async move {
                impulse_git::search::search_contents_until(
                    &root,
                    &query,
                    limit,
                    case_sensitive,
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
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    pub case_sensitive: bool,
    replace_visible: bool,
    pub results: Vec<SearchResult>,
    searching: bool,
    searched: String,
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
        ];
        SearchPanel {
            root: String::new(),
            query,
            replacement,
            case_sensitive: false,
            replace_visible: false,
            results: Vec::new(),
            searching: false,
            searched: String::new(),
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

    /// The search field has the keyboard.
    pub fn is_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        use gpui_kit::Focusable as _;
        self.query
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

    /// Search again after `delay` (typing coalesces).
    pub fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.query_text(cx);
        if query.trim().is_empty() || self.root.is_empty() {
            self.results.clear();
            self.searching = false;
            self.searched.clear();
            self._search = None;
            cx.notify();
            return;
        }
        let (root, case_sensitive) = (self.root.clone(), self.case_sensitive);
        self.searching = true;
        cx.notify();
        self._search = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // The last search's results stay until this one has some. Typing
            // on drops this task, and the search with it.
            let (found, _search) =
                SearchResults::start(root, query.clone(), LIMIT, case_sensitive, cx);
            let mut first = true;
            while let Some(mut results) = found.next().await {
                let updated = this.update(cx, |panel, cx| {
                    if std::mem::take(&mut first) {
                        panel.results.clear();
                        panel.searched = query.clone();
                        panel.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    panel.results.append(&mut results);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |panel, cx| {
                if first {
                    panel.results.clear();
                }
                panel.searching = false;
                panel.searched = query;
                cx.notify();
            });
        }));
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let query = self.query_text(cx);
        // Still looking: the files listed aren't all there, or are the last
        // search's.
        if self.searching
            || query.is_empty()
            || !self.results.iter().any(|r| r.match_type == "content")
        {
            return;
        }
        cx.emit(SearchPanelEvent::ReplaceAll {
            query,
            replacement: self.replacement.read(cx).value().to_string(),
            case_sensitive: self.case_sensitive,
        });
    }

    /// The line with each match struck through and the replacement after it.
    fn preview(&self, line: &str, replacement: &str) -> StyledText {
        let p = &self.palette;
        let secondary = system_secondary(p.is_light);
        let segments =
            project_replace::preview(line, &self.searched, replacement, self.case_sensitive);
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
    /// Result `index`: the file and line, and the line's text (with
    /// `replacement` in it while replacing). All of one height, for the list.
    fn row(
        &self,
        index: usize,
        replacement: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let p = &self.palette;
        let secondary = system_secondary(p.is_light);
        let result = self.results.get(index)?;
        let path = PathBuf::from(&result.path);
        let line = result.line_number;
        let content = result.line_content.as_deref().map(str::trim).unwrap_or("");
        let row = div()
            .id(("result", index))
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .py(px(5.))
            .hover(|s| s.bg(hsla(p.hover)))
            .on_click(
                cx.listener(move |_, _, _, cx| cx.emit(SearchPanelEvent::Open(path.clone(), line))),
            )
            .child(
                div()
                    .flex()
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(result.name.clone()),
                    )
                    .when_some(line, |d, line| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(secondary))
                                .child(format!(":{line}")),
                        )
                    }),
            )
            .when(!content.is_empty(), |d| {
                d.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family("JetBrains Mono")
                        .font_features(gpui_kit::FontFeatures::disable_ligatures())
                        .text_size(px(11.))
                        .line_height(px(13.))
                        .text_color(hsla(secondary))
                        .child(match replacement {
                            Some(replacement) => {
                                self.preview(content, replacement).into_any_element()
                            }
                            None => SharedString::from(content.to_string()).into_any_element(),
                        }),
                )
            });
        Some(row.into_any_element())
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        // The Swift panel's `.secondary` and `.tertiary`: the system's label
        // colors, not the chrome's.
        let (secondary, tertiary) = (system_secondary(p.is_light), system_tertiary(p.is_light));
        let replacing = self.replace_visible;
        let can_replace = !self.searching && self.results.iter().any(|r| r.match_type == "content");
        let toggle = |id: &'static str, on: bool| {
            div()
                .id(id)
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .font_family("JetBrains Mono")
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(if on { p.accent } else { secondary }))
                .when(on, |d| d.bg(hsla(p.accent.opacity(0.15))))
        };
        let empty = self.query_is_empty(cx);
        // The count stays above the results while they scroll (Swift's
        // SearchResultsList).
        let mut count = None;
        let mut list = div().into_any_element();
        if self.searching && self.results.is_empty() {
            list = div()
                .p(px(12.))
                .text_size(px(12.))
                .text_color(hsla(tertiary))
                .child("Searching…")
                .into_any_element();
        } else if self.results.is_empty() && !self.searched.is_empty() {
            list = div()
                .flex()
                .justify_center()
                .p(px(16.))
                .text_size(px(12.))
                .text_color(hsla(secondary))
                .child("No results")
                .into_any_element();
        } else if !self.results.is_empty() {
            count = Some(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(hsla(tertiary))
                    .child(format!("{} results", self.results.len())),
            );
            // Only the rows on screen are built.
            list = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "search-results",
                        self.results.len(),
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
            .flex()
            .flex_col()
            .when(!empty, |d| d.flex_1().min_h_0())
            .when(empty, |d| d.flex_none())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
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
