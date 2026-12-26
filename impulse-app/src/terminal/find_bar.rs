//! Find in a terminal (the Swift `TerminalFindBar` and
//! `MainWindowController+FindBar`): the shared find bar (`find_bar`) over
//! the grid, searching the scrollback. The query becomes the core's regex
//! through `impulse_kit::terminal_find`.

use std::time::Duration;

use gpui_kit::{AnyElement, AppContext as _, Context, Window};
use impulse_kit::terminal_find::TerminalFindQuery;

use crate::editor::find_bar::{FindBar, FindHost};
use crate::terminal::view::TerminalView;

/// How long matches are counted before the bar says so.
const COUNTING_AFTER: Duration = Duration::from_millis(100);

impl FindHost for TerminalView {
    fn find_bar_mut(&mut self) -> Option<&mut FindBar> {
        self.find.as_mut()
    }

    fn find_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.run_find(cx);
    }

    fn find_step(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.step_find(forward, cx);
    }

    fn find_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_find(window, cx);
    }
}

impl TerminalView {
    /// Find: show the bar (seeded from a one-line selection), or hide it.
    pub fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_some() {
            return self.close_find(window, cx);
        }
        let selection = self
            .backend
            .selected_text()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && !t.contains('\n'));
        let mut query = TerminalFindQuery::default();
        if let Some(text) = &self.last_find {
            query = text.clone();
        }
        if let Some(selection) = selection {
            query.text = selection;
        }
        let theme = self.theme.clone();
        let find = FindBar::new(&theme, "Find in terminal", query, false, window, cx);
        find.focus(window, cx);
        self.find = Some(find);
        self.run_find(cx);
    }

    /// Find `text` (the snapshot's `find=`), showing the bar if it's hidden.
    #[cfg(debug_assertions)]
    pub(crate) fn find_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.toggle_find(window, cx);
        }
        if let Some(find) = self.find.as_mut() {
            find.set_query_text(text, cx);
        }
        self.run_find(cx);
    }

    /// Whole words only (the snapshot's `find-word`).
    #[cfg(debug_assertions)]
    pub(crate) fn find_whole_word(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.toggle_find(window, cx);
        }
        if let Some(find) = self.find.as_mut() {
            find.query.whole_word = true;
        }
        self.run_find(cx);
    }

    /// Hide the bar, clear the matches and give the terminal the keyboard.
    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            self.last_find = Some(find.query);
        }
        self.find_count = None;
        self.backend.search_clear();
        self.focus(window, cx);
        cx.notify();
    }

    fn run_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        match find.query.pattern() {
            Some(pattern) => {
                self.part_row = 0.0;
                self.backend.search(&pattern);
            }
            None => self.backend.search_clear(),
        }
        self.find_count = None;
        self.follow_search(cx);
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.query.pattern().is_none() {
            return;
        }
        self.part_row = 0.0;
        if forward {
            self.backend.search_next();
        } else {
            self.backend.search_prev();
        }
        self.follow_search(cx);
    }

    /// Show where the search stands, and do what's left of it in the
    /// background: the first match when it's far away, and the count when
    /// there's none or output has come since.
    fn follow_search(&mut self, cx: &mut Context<Self>) {
        self.show_search_stats(cx);
        if self.find_count.is_some() {
            return;
        }
        let Some(mut job) = self.backend.search_job() else {
            return;
        };
        self.find_count = Some(cx.spawn(async move |this, cx| {
            // The count before stays up while a new one is quick.
            let late = cx.spawn({
                let this = this.clone();
                async move |cx| {
                    cx.background_executor().timer(COUNTING_AFTER).await;
                    let _ = this.update(cx, |view, cx| {
                        let counting = view.backend.search_counting();
                        if let Some(find) = view.find.as_mut().filter(|_| counting) {
                            find.counting = true;
                            cx.notify();
                        }
                    });
                }
            });
            loop {
                let step;
                (step, job) = cx.background_spawn(async move { (job.next(), job) }).await;
                let more = this.update(cx, |view, cx| {
                    let more = step.is_some();
                    match step {
                        Some(step) => view.backend.search_progress(step),
                        None => view.find_count = None,
                    }
                    view.show_search_stats(cx);
                    more
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
            drop(late);
        }));
    }

    fn show_search_stats(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = self.find.as_mut() {
            if !self.backend.search_counting() {
                find.stats = self.backend.search_stats();
                find.counting = false;
            }
        }
        cx.notify();
    }

    pub(crate) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(self.find.as_ref()?.render(&self.palette, cx))
    }
}
