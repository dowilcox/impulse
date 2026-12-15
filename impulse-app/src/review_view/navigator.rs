//! Review's file list (the Swift `ReviewNavigatorView`): a filter field
//! (T or / puts the cursor there, Return goes to the first match), a bar of
//! how much is viewed, and the files under their folders, each with its
//! viewed checkbox, status, name, a dot when it changed since viewed, its
//! comment count and line stats. The file at the top of the diff is
//! highlighted and kept in view. Only the rows on screen are built.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{v_virtual_list, VirtualListScrollHandle};
use gpui_kit::{
    div, prelude::*, px, size, AnyElement, Context, FontWeight, Pixels, ScrollStrategy, Size,
    Window,
};

use super::{stat, status_letter, viewed_checkbox, ReviewView, NAVIGATOR_WIDTH};
use crate::workbench_chrome::hsla;

const FILE_HEIGHT: f32 = 24.;
const FOLDER_HEIGHT: f32 = 21.;
/// Room under the last file.
const END_HEIGHT: f32 = 12.;

#[derive(Clone, Debug, PartialEq)]
enum NavRow {
    /// Above the files in it.
    Folder(String),
    /// A file, by index.
    File(usize),
    End,
}

impl NavRow {
    fn height(&self) -> f32 {
        match self {
            NavRow::Folder(_) => FOLDER_HEIGHT,
            NavRow::File(_) => FILE_HEIGHT,
            NavRow::End => END_HEIGHT,
        }
    }
}

/// The navigator's rows, kept until the files or the filter change.
pub(super) struct Navigator {
    /// What the filter held for `rows`; `None`: they're to be made again.
    query: Option<String>,
    rows: Vec<NavRow>,
    heights: Rc<Vec<Size<Pixels>>>,
    scroll: VirtualListScrollHandle,
    /// The file last scrolled to (the one at the top of the diff).
    top: Option<usize>,
}

impl Default for Navigator {
    fn default() -> Self {
        Navigator {
            query: None,
            rows: Vec::new(),
            heights: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            top: None,
        }
    }
}

impl Navigator {
    /// The files changed.
    pub(super) fn files_changed(&mut self) {
        self.query = None;
    }

    /// Brings the rows up to date with the files' `paths` and the filter.
    fn update<'a>(&mut self, paths: impl Iterator<Item = &'a str>, query: &str) {
        if self.query.as_deref() == Some(query) {
            return;
        }
        // Another filter: the current file is looked for again.
        if self.query.is_some() {
            self.top = None;
        }
        self.query = Some(query.to_string());
        self.rows = rows(paths, query);
        let heights = self.rows.iter().map(|r| size(px(0.), px(r.height())));
        self.heights = Rc::new(heights.collect());
    }

    /// Scrolls to file `current` when it's another one than before.
    fn follow(&mut self, current: Option<usize>) {
        if current.is_none() || current == self.top {
            return;
        }
        let row = self
            .rows
            .iter()
            .position(|r| matches!(r, NavRow::File(f) if Some(*f) == current));
        if let Some(row) = row {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            self.top = current;
        }
    }
}

/// The files `query` (lowercase) lets through, each folder's under its name.
fn rows<'a>(paths: impl Iterator<Item = &'a str>, query: &str) -> Vec<NavRow> {
    let mut rows = Vec::new();
    let mut last = "";
    for (index, path) in paths.enumerate() {
        if !query.is_empty() && !path.to_lowercase().contains(query) {
            continue;
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if folder != last && !folder.is_empty() {
            rows.push(NavRow::Folder(folder.to_string()));
        }
        last = folder;
        rows.push(NavRow::File(index));
    }
    rows.push(NavRow::End);
    rows
}

impl ReviewView {
    /// The filter field, made with the first render (it needs the window).
    fn nav_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Entity<InputState> {
        if let Some(filter) = &self.nav_filter {
            return filter.clone();
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files (T)"));
        self._nav_filter_events = Some(cx.subscribe_in(
            &filter,
            window,
            |view, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    if let Some(first) = view.first_match(cx) {
                        view.reveal_file(first, cx);
                    }
                }
                _ => {}
            },
        ));
        self.nav_filter = Some(filter.clone());
        filter
    }

    /// T or /: the cursor into the filter.
    pub(super) fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.nav_filter(window, cx);
        filter.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The filter's text, as it's matched.
    fn nav_query(&self, cx: &gpui_kit::App) -> String {
        let filter = self.nav_filter.as_ref();
        filter.map_or_else(String::new, |f| f.read(cx).value().trim().to_lowercase())
    }

    /// Brings the navigator's rows up to date.
    fn update_navigator(&mut self, cx: &gpui_kit::App) {
        let query = self.nav_query(cx);
        let paths = self.files.iter().map(|f| f.change.path.as_str());
        self.navigator.update(paths, &query);
    }

    /// The first file the filter lets through.
    fn first_match(&mut self, cx: &gpui_kit::App) -> Option<usize> {
        self.update_navigator(cx);
        self.navigator.rows.iter().find_map(|row| match row {
            NavRow::File(index) => Some(*index),
            _ => None,
        })
    }

    pub(super) fn navigator(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter = self.nav_filter(window, cx);
        let p = self.palette.clone();
        // Swift's `model.current`: the file the diff is scrolled to.
        let current = self.top_file();
        let viewed = self.files.iter().filter(|f| f.viewed).count();
        let fraction = if self.files.is_empty() {
            0.
        } else {
            viewed as f32 / self.files.len() as f32
        };
        self.update_navigator(cx);
        self.navigator.follow(current);
        let list = v_virtual_list(
            cx.entity(),
            "review-navigator",
            self.navigator.heights.clone(),
            move |view, range: Range<usize>, _, cx| {
                range
                    .map(|row| view.navigator_row(row, current, cx))
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&self.navigator.scroll);
        div()
            .flex()
            .flex_col()
            .flex_none()
            // Swift's 250 navigator and its 1 pt divider beside it.
            .w(px(NAVIGATOR_WIDTH + 1.))
            .h_full()
            .bg(hsla(p.panel))
            .border_r_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .p(px(8.))
                    .child(crate::workbench_chrome::chrome_text_field(
                        &filter, "search", &p, window, cx,
                    )),
            )
            .child(
                div()
                    .mx(px(10.))
                    .mb(px(6.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(hsla(p.hairline))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(gpui_kit::relative(fraction))
                            .bg(hsla(p.git_added)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .vertical_scrollbar(&self.navigator.scroll),
            )
            .font_weight(FontWeight::NORMAL)
    }
    /// Row `row`; `current`: the file the diff is scrolled to.
    fn navigator_row(
        &self,
        row: usize,
        current: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette.clone();
        let index = match self.navigator.rows.get(row) {
            Some(NavRow::File(index)) if *index < self.files.len() => *index,
            Some(NavRow::Folder(folder)) => {
                return div()
                    .w_full()
                    .h(px(FOLDER_HEIGHT))
                    .px(px(12.))
                    .pt(px(6.))
                    .pb(px(2.))
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .child(impulse_kit::hidden_text::revealed(folder))
                    .into_any_element()
            }
            _ => return div().into_any_element(),
        };
        let file = &self.files[index];
        let name = file.change.path.rsplit('/').next().unwrap_or_default();
        let name = impulse_kit::hidden_text::revealed(name);
        let selected = current == Some(index);
        let is_viewed = file.viewed;
        let lines = file
            .diff
            .as_ref()
            .filter(|d| !d.is_binary)
            .map(|d| (d.added, d.removed));
        // The list gives a row its width, margins and all.
        div()
            .w_full()
            .h(px(FILE_HEIGHT))
            .px(px(6.))
            .child(
                div()
                    .id(("nav", index))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(8.))
                    .pr(px(6.))
                    .size_full()
                    .rounded(px(5.))
                    .when(selected, |d| d.bg(hsla(p.accent_soft)))
                    .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(move |view, _, _, cx| view.reveal_file(index, cx)))
                    .child(
                        viewed_checkbox(is_viewed, &p)
                            .id(("nav-viewed", index))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.set_viewed(index, !is_viewed, cx);
                            })),
                    )
                    .child(status_letter(file.change.status, &p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(px(12.))
                            .text_color(hsla(if is_viewed { p.text_tertiary } else { p.text }))
                            .child(name),
                    )
                    .when(file.changed_since_viewed, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(hsla(p.warning)))
                    })
                    .children(self.navigator_count(index))
                    .children(lines.map(|(added, removed)| stat(added, removed, &p))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_listed_under_their_folders_and_filtered() {
        let paths = ["README.md", "src/a.rs", "src/b.rs", "src/ui/c.rs", "z.txt"];
        let folder = |name: &str| NavRow::Folder(name.into());
        let mut navigator = Navigator::default();
        navigator.update(paths.iter().copied(), "");
        assert_eq!(
            navigator.rows,
            [
                NavRow::File(0),
                folder("src"),
                NavRow::File(1),
                NavRow::File(2),
                folder("src/ui"),
                NavRow::File(3),
                NavRow::File(4),
                NavRow::End
            ]
        );
        assert_eq!(navigator.heights.len(), navigator.rows.len());
        navigator.follow(Some(3));
        assert_eq!(navigator.top, Some(3));
        // A filter that hides the current file: followed again after it.
        navigator.update(paths.iter().copied(), "b.rs");
        assert_eq!(
            navigator.rows,
            [folder("src"), NavRow::File(2), NavRow::End]
        );
        navigator.follow(Some(3));
        assert_eq!(navigator.top, None);
        // Other files: the rows are made again, the scroll stays.
        navigator.follow(Some(2));
        navigator.files_changed();
        navigator.update(["b.rs"].into_iter(), "b.rs");
        assert_eq!(navigator.rows, [NavRow::File(0), NavRow::End]);
        assert_eq!(navigator.top, Some(2));
    }
}
