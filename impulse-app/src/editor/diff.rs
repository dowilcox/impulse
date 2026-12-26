//! Diff View (Toggle Diff View; Monaco's diff editor in the Swift app): the
//! file's index version against the buffer, under a bar with the file, the
//! summary, ↑ ↓ through the changes, Inline or Side by Side, and Done.
//! Side by side, the index version sits read-only on the left, and the
//! shorter side of each change is padded with a hatched view zone, as
//! Monaco's diff editor aligns them, so the two sides are the same height
//! line for line and scroll together at one offset. Inline, the removed
//! lines sit above the lines that replaced them in one read-only document.
//! Changed lines are tinted on both, following edits. Long runs of
//! unchanged lines hide (GPUI Kit's hidden ranges) behind a "12 hidden
//! lines" view zone a click opens, on both sides (Monaco's
//! `hideUnchangedRegions`, three lines of context).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Editor, EditorState, Position, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, TabSize, ViewZone, ViewZoneContext, ViewZoneId,
};
use gpui_kit::component::{ActiveTheme as _, RopeExt as _, Sizable as _};
use gpui_kit::{
    canvas, div, fill, point, prelude::*, px, AnyElement, Bounds, Context, Entity, EntityId,
    FontFeatures, FontWeight, Hsla, Pixels, Window,
};
use impulse_kit::chrome::metrics;
use impulse_kit::git::diff_view;
use impulse_kit::git::editor_marks::{line_hunks, LineHunk};
use impulse_kit::text_file::LineEnding;

use crate::editor::tab::EditorTab;
use crate::git::repository_state::RepositoryStore;
use crate::workbench::chrome::{abbreviate_home, hsla};

/// How long typing rests before the Diff View marks again.
pub(crate) const DIFF_DELAY: Duration = Duration::from_millis(200);

/// What a side tints under its text (gpui-base's line backgrounds and
/// range fills, so the text keeps its colors): whole lines, and on top
/// the words that changed within them (Monaco's line and character
/// changes). Rows are 0-based, end exclusive.
#[derive(Clone, Default)]
struct Tints {
    /// The rows, their color and the sign beside their numbers.
    rows: Vec<(std::ops::Range<u32>, Hsla, &'static str)>,
    /// Rows changed whole (nothing on the other side lines up with them),
    /// in the word color across the editor, as Monaco's whole-line
    /// character changes.
    whole: Vec<(std::ops::Range<u32>, Hsla)>,
    /// Byte ranges in the side's text.
    words: Vec<(std::ops::Range<usize>, Hsla)>,
}

impl Tints {
    /// The line backgrounds: the line tints, the whole-line ones over them.
    fn backgrounds(&self) -> Vec<(std::ops::Range<usize>, Hsla)> {
        let rows = |r: &std::ops::Range<u32>| r.start as usize..r.end as usize;
        self.rows
            .iter()
            .map(|(r, color, _)| (rows(r), *color))
            .chain(self.whole.iter().map(|(r, color)| (rows(r), *color)))
            .collect()
    }

    /// Set them on `state`: the line backgrounds, and the words in
    /// `words`, a collection made the first time.
    fn apply(
        &self,
        state: &Entity<EditorState>,
        words: &mut Option<RangeDecorationCollection>,
        cx: &mut gpui_kit::App,
    ) {
        let backgrounds = self.backgrounds();
        state.update(cx, |state, cx| state.set_line_backgrounds(backgrounds, cx));
        let fills: Vec<RangeDecoration> = self
            .words
            .iter()
            .map(|(range, color)| {
                RangeDecoration::new(range.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(*color)
            })
            .collect();
        match words {
            Some(collection) => collection.set(fills, cx),
            None => {
                *words = Some(state.update(cx, |state, cx| {
                    state.create_range_decorations_collection(fills, cx)
                }))
            }
        }
    }
}

/// The gutter's room right of the line numbers in the Diff View, where the
/// − and + sit against the code (Monaco's diff editor: its default
/// `lineDecorationsWidth`, folding off).
const DIFF_DECORATIONS: f32 = 10.5;

/// The overview ruler at the Diff View's right edge (Monaco's diff
/// overview, two lanes of 15 px).
const RULER_WIDTH: f32 = 30.;

/// The Diff View's other editor and its marks.
pub(crate) struct DiffView {
    base: Entity<EditorState>,
    base_text: String,
    /// A new base (staged or committed since) for the base editor, set at
    /// the next frame (it needs the window).
    base_pending: Option<String>,
    base_tints: Tints,
    own_tints: Tints,
    /// The changed words' fills on each side.
    base_words: Option<RangeDecorationCollection>,
    own_words: Option<RangeDecorationCollection>,
    /// The base's bracket pair colors and guides, as the buffer has them
    /// (`editor_git::bracket_marks`), worked out once per base text:
    /// `base_generation` counts the base texts, `base_marked` is the one
    /// the marks are for.
    base_brackets: crate::editor::brackets::Brackets,
    base_bracket_marks: Option<gpui_kit::component::input::TextDecorationCollection>,
    base_generation: u64,
    base_marked: Option<u64>,
    hunks: Vec<LineHunk>,
    /// Precomputed `align_lines` pairs for each hunk (computed off the UI thread
    /// in `refresh_diff` so `sync_diff_zones` never allocates DP tables per frame).
    aligned_hunks: Vec<Vec<(usize, usize)>>,
    /// Inline: the combined document, rebuilt as the buffer changes.
    inline: Option<InlineView>,
    /// The last scroll position the sync set on either side, so a side
    /// that can't scroll that far isn't asked again every frame.
    synced: Rc<Cell<Option<f32>>>,
    /// Buffer rows whose unchanged runs stay shown.
    revealed: Vec<std::ops::Range<usize>>,
    /// Side by side: the unchanged runs hidden, on both sides.
    hidden: Vec<Hidden>,
    /// Side by side: the zones and hidden lines the two editors have, and
    /// what they were made for.
    zones: SideZones,
    _refresh: Option<gpui_kit::Task<()>>,
}

/// A run of unchanged lines hidden behind one row.
#[derive(Clone, Debug, PartialEq)]
struct Hidden {
    /// The rows it hides: the buffer's (the inline document's, inline),
    /// and the base's (side by side).
    rows: std::ops::Range<usize>,
    base_rows: std::ops::Range<usize>,
    /// The buffer rows it stands for (what a click reveals).
    buffer_rows: std::ops::Range<usize>,
    /// The symbol around its last line, as Monaco's row names it.
    label: Option<String>,
}

type SideZoneKey = (Vec<(bool, usize, usize)>, Vec<Hidden>);

/// The view zones and hidden ranges set on the editors side by side.
#[derive(Default)]
struct SideZones {
    /// What they were made for: each zone's side (true: the buffer), line
    /// and height in lines (0 for a hidden run's row), and the runs.
    key: Option<SideZoneKey>,
    own: Vec<ViewZoneId>,
    base: Vec<ViewZoneId>,
}

impl DiffView {
    /// Inline: one read-only document shows in place of the buffer.
    pub(crate) fn is_inline(&self) -> bool {
        self.inline.is_some()
    }
}

struct InlineView {
    state: Entity<EditorState>,
    tints: Tints,
    rows: diff_view::InlineDiff,
    /// The unchanged runs hidden (in the document's rows).
    hidden: Vec<Hidden>,
    /// The text to show at the next render (setting it needs the window).
    pending: Option<String>,
    /// The hidden runs the document's zones and hidden ranges are for, and
    /// the zones.
    applied: Option<Vec<Hidden>>,
    zones: Vec<ViewZoneId>,
}

impl EditorTab {
    /// Toggle Diff View, in the layout it last had. An error message when
    /// the file isn't in a repository.
    pub fn toggle_diff_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.diff.is_some() {
            self.close_diff_view(window, cx);
            return Ok(());
        }
        // The file's git base, as the change marks have it: its index
        // version (what's staged, else HEAD's).
        // A file git doesn't track yet is all new.
        let base_text = impulse_git::base_content(&self.path.to_string_lossy())
            .map(|b| LineEnding::normalize(&b))
            .or_else(|| self.git.root.is_some().then(String::new))
            .ok_or_else(|| "This file isn't in a git repository.".to_string())?;
        if self.preview == Some(false) {
            self.set_preview(None, cx);
        }
        self.git.peek = None;
        let base = self.read_only_state(base_text.clone(), window, cx);
        self.diff = Some(DiffView {
            base,
            base_text,
            base_pending: None,
            base_tints: Tints::default(),
            own_tints: Tints::default(),
            base_words: None,
            own_words: None,
            base_brackets: Default::default(),
            base_bracket_marks: None,
            base_generation: 0,
            base_marked: None,
            hunks: Vec::new(),
            aligned_hunks: Vec::new(),
            inline: None,
            synced: Rc::default(),
            revealed: Vec::new(),
            hidden: Vec::new(),
            zones: SideZones::default(),
            _refresh: None,
        });
        // Monaco's diff gutter: the − and + against the code, no chevrons.
        self.state.update(cx, |state, cx| {
            state.set_line_decorations_width(Some(px(DIFF_DECORATIONS)), cx)
        });
        if self.diff_inline {
            self.set_diff_inline(true, window, cx);
        }
        self.refresh_diff(Duration::ZERO, cx);
        cx.notify();
        Ok(())
    }

    /// Done: back to the editor, the cursor where it was.
    fn close_diff_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut diff) = self.diff.take() {
            self.clear_side_zones(&mut diff, cx);
            // The buffer's editor as it was: its tints and gutter.
            if let Some(words) = diff.own_words.take() {
                words.dispose(cx);
            }
            self.state.update(cx, |state, cx| {
                state.set_line_backgrounds(Vec::new(), cx);
                state.set_line_decorations_width(None, cx);
            });
        }
        let focus = self.state.clone();
        focus.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// An editor like the buffer's, read-only, holding `text`.
    fn read_only_state(
        &self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let settings = crate::settings::store::SettingsStore::get(cx).clone();
        let grammar = crate::settings::base_rules::editor_grammar(crate::editor::tab::grammar_for(
            &self.language,
            &self.path,
        ))
        .to_string();
        let (tab_size, use_spaces) = (self.tab_size, self.use_spaces);
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(grammar)
                .line_number(settings.show_line_numbers)
                .folding(settings.folding)
                .indent_guides(settings.indent_guides)
                .soft_wrap(settings.word_wrap)
                .tab_size(TabSize {
                    tab_size,
                    hard_tabs: !use_spaces,
                })
                .default_value(text);
            state.set_readonly(true, cx);
            crate::editor::tab::apply_editor_options(&mut state, &settings, cx);
            state.set_line_decorations_width(Some(px(DIFF_DECORATIONS)), cx);
            state
        })
    }

    /// Switch between side by side and inline (remembered for the tab).
    pub(crate) fn set_diff_inline(
        &mut self,
        inline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_inline = inline;
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        if !inline {
            diff.inline = None;
            let focus = self.state.clone();
            focus.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
            return;
        }
        if diff.inline.is_some() {
            return;
        }
        let text = self.state.read(cx).value().to_string();
        let rows = diff_view::inline(&text, &diff.hunks);
        let hidden = inline_hidden(&rows, &text, &diff.revealed, self.tab_size);
        // The cursor's line, where it now is, or the first line after the
        // run hiding it.
        let cursor = self.state.read(cx).cursor_position().line as usize;
        let at = rows
            .buffer_rows
            .iter()
            .position(|r| *r == Some(cursor))
            .map(|row| {
                hidden
                    .iter()
                    .find(|h| h.rows.contains(&row))
                    .map_or(row, |h| h.rows.end)
            });
        let shown = rows.text.clone();
        let state = self.read_only_state(shown, window, cx);
        // The buffer's own zones and hidden lines go while it's not shown.
        let mut diff = self.diff.take();
        if let Some(diff) = diff.as_mut() {
            self.clear_side_zones(diff, cx);
            diff.inline = Some(InlineView {
                state: state.clone(),
                tints: Tints::default(),
                rows,
                hidden,
                pending: None,
                applied: None,
                zones: Vec::new(),
            });
        }
        self.diff = diff;
        self.sync_diff_zones(window, cx);
        match at {
            Some(row) => center(&state, row, window, cx),
            None => state.update(cx, |state, cx| state.focus(window, cx)),
        }
        self.refresh_diff(Duration::ZERO, cx);
        cx.notify();
    }

    /// Re-apply editor options, settings, diff tints and base bracket colors
    /// to any open Diff View editors (`base` and `inline`) when settings,
    /// theme or contrast change.
    pub(crate) fn apply_diff_settings(
        &mut self,
        settings: &impulse_kit::settings::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let tab = TabSize {
            tab_size: self.tab_size,
            hard_tabs: !self.use_spaces,
        };
        let update_state =
            |state: &Entity<EditorState>, window: &mut Window, cx: &mut Context<Self>| {
                state.update(cx, |state, cx| {
                    state.set_line_number(settings.show_line_numbers, window, cx);
                    state.set_folding(settings.folding, window, cx);
                    state.set_indent_guides(settings.indent_guides, window, cx);
                    state.set_soft_wrap(settings.word_wrap, window, cx);
                    crate::editor::tab::apply_editor_options(state, settings, cx);
                    state.set_tab_size(tab, cx);
                });
            };
        let base = diff.base.clone();
        let inline = diff.inline.as_ref().map(|v| v.state.clone());
        diff.base_marked = None;
        update_state(&base, window, cx);
        if let Some(inline_state) = inline {
            update_state(&inline_state, window, cx);
        }
        self.refresh_diff(Duration::ZERO, cx);
    }

    /// Mark the changed lines again, after `delay`.
    pub(crate) fn refresh_diff(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let old = diff.base_text.clone();
        let new = self.state.read(cx).value().to_string();
        let revealed = diff.revealed.clone();
        let tab_size = self.tab_size;
        // The base's bracket colors, unless it has them already.
        let generation = diff.base_generation;
        let scan_base = (diff.base_marked != Some(generation)).then(|| {
            let on = crate::settings::store::SettingsStore::get(cx).bracket_pair_colorization;
            (self.language.clone(), self.tab_size, on)
        });
        diff._refresh = Some(cx.spawn(async move |tab, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let (
                hunks,
                aligned_hunks,
                removed,
                added,
                (inline, inline_hidden, hidden),
                (removed_words, added_words, removed_whole, added_whole),
                base_brackets,
            ) = cx
                .background_executor()
                .spawn(async move {
                    let base_brackets = scan_base.map(|(language, tab_size, on)| {
                        let scanned =
                            crate::editor::git::scan_brackets(&old, &language, tab_size, on);
                        (old.clone(), scanned)
                    });
                    let hunks = line_hunks(&old, &new);
                    let new_all_lines: Vec<&str> = new.lines().collect();
                    let aligned_hunks: Vec<Vec<(usize, usize)>> = hunks
                        .iter()
                        .map(|hunk| {
                            let start = hunk.new_start.saturating_sub(1);
                            let end = (start + hunk.new_count).min(new_all_lines.len());
                            let new_slice: Vec<String> = new_all_lines[start..end]
                                .iter()
                                .map(|s| (*s).to_string())
                                .collect();
                            align_lines(&hunk.old_lines, &new_slice)
                        })
                        .collect();
                    let rows = |start: usize, len: usize| {
                        let start = start.saturating_sub(1) as u32;
                        start..start + len as u32
                    };
                    let removed: Vec<_> = hunks
                        .iter()
                        .filter(|h| !h.old_lines.is_empty())
                        .map(|h| rows(h.old_start, h.old_lines.len()))
                        .collect();
                    let added: Vec<_> = hunks
                        .iter()
                        .filter(|h| h.new_count > 0)
                        .map(|h| rows(h.new_start, h.new_count))
                        .collect();
                    let inline = diff_view::inline(&new, &hunks);
                    let inline_hidden = inline_hidden(&inline, &inline.text, &revealed, tab_size);
                    let hidden = side_hidden(&old, &new, &hunks, &revealed, tab_size);
                    let words = changed_words(&old, &new, &hunks);
                    (
                        hunks,
                        aligned_hunks,
                        removed,
                        added,
                        (inline, inline_hidden, hidden),
                        words,
                        base_brackets,
                    )
                })
                .await;
            let _ = tab.update(cx, |tab, cx| {
                let Some(diff) = tab.diff.as_mut() else {
                    return;
                };
                // Colored only once the base editor holds the text scanned
                // (a new base is set at the next frame, which refreshes).
                if let Some((scanned_text, scanned)) = base_brackets {
                    if diff.base_generation == generation
                        && diff.base.read(cx).value().as_ref() == scanned_text.as_str()
                    {
                        let (decorations, painted) = match scanned {
                            Some(scanned) => crate::editor::git::bracket_marks(scanned, cx),
                            None => (Vec::new(), Default::default()),
                        };
                        diff.base_brackets = painted;
                        let base = diff.base.clone();
                        let marks = diff.base_bracket_marks.get_or_insert_with(|| {
                            base.update(cx, |state, cx| {
                                state.create_decorations_collection(Vec::new(), cx)
                            })
                        });
                        marks.set(decorations, cx);
                        diff.base_marked = Some(generation);
                    }
                }
                diff.hunks = hunks;
                diff.aligned_hunks = aligned_hunks;
                diff.hidden = hidden;
                let diff_colors = DiffColors::from_app(cx);
                let red = diff_colors.removed_bg;
                let green = diff_colors.added_bg;
                let red_word = diff_colors.removed_word;
                let green_word = diff_colors.added_word;
                let whole = |rows: Vec<std::ops::Range<u32>>, color: Hsla| {
                    rows.into_iter().map(|r| (r, color)).collect()
                };
                diff.base_tints = Tints {
                    words: removed_words.into_iter().map(|r| (r, red_word)).collect(),
                    whole: whole(removed_whole, red_word),
                    ..tints(removed, red, "−")
                };
                diff.own_tints = Tints {
                    words: added_words.into_iter().map(|r| (r, green_word)).collect(),
                    whole: whole(added_whole, green_word),
                    ..tints(added, green, "+")
                };
                diff.base_tints
                    .apply(&diff.base.clone(), &mut diff.base_words, cx);
                let own = tab.state.clone();
                diff.own_tints.apply(&own, &mut diff.own_words, cx);
                if let Some(view) = diff.inline.as_mut() {
                    if view.rows.text != inline.text {
                        view.pending = Some(inline.text.clone());
                    }
                    let mut all = tints(inline.removed.clone(), red, "−");
                    all.rows
                        .extend(tints(inline.added.clone(), green, "+").rows);
                    view.tints = all;
                    view.rows = inline;
                    view.hidden = inline_hidden;
                    let backgrounds = view.tints.backgrounds();
                    view.state
                        .update(cx, |state, cx| state.set_line_backgrounds(backgrounds, cx));
                }
                cx.notify();
            });
        }));
    }

    /// The file's git base changed (staged, committed, checked out): the
    /// Diff View compares against the new one.
    pub(crate) fn diff_base_changed(&mut self, base: &str, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        if diff.base_text == base {
            return;
        }
        diff.base_text = base.to_string();
        diff.base_pending = Some(base.to_string());
        diff.base_generation += 1;
        self.refresh_diff(Duration::ZERO, cx);
        cx.notify();
    }

    /// The inline document's new text, once there's a window to set it in.
    pub(crate) fn apply_inline_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut new_base = false;
        if let Some(diff) = self.diff.as_mut() {
            if let Some(text) = diff.base_pending.take() {
                diff.base
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                // Its zones and hidden lines are set again for the new text.
                diff.zones.key = None;
                new_base = true;
            }
        }
        if new_base {
            // Its bracket colors, now that it holds the text.
            self.refresh_diff(Duration::ZERO, cx);
        }
        let Some(view) = self.diff.as_mut().and_then(|d| d.inline.as_mut()) else {
            return;
        };
        if let Some(text) = view.pending.take() {
            view.state
                .update(cx, |state, cx| state.set_value(text, window, cx));
            view.applied = None;
        }
    }

    /// Show the unchanged buffer rows `rows` (a hidden run's).
    fn reveal_hidden(&mut self, rows: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        diff.revealed.push(rows);
        self.refresh_diff(Duration::ZERO, cx);
    }

    /// Show the first hidden run (the snapshot's `diff-reveal`).
    pub(crate) fn reveal_first_hidden(&mut self, cx: &mut Context<Self>) {
        let first = self.diff.as_ref().and_then(|d| {
            match &d.inline {
                Some(view) => view.hidden.first(),
                None => d.hidden.first(),
            }
            .map(|h| h.buffer_rows.clone())
        });
        if let Some(rows) = first {
            self.reveal_hidden(rows, cx);
        }
    }

    /// Take the Diff View's zones and hidden lines off the buffer's
    /// editor and the base's.
    fn clear_side_zones(&mut self, diff: &mut DiffView, cx: &mut Context<Self>) {
        let zones = std::mem::take(&mut diff.zones);
        self.state.update(cx, |state, cx| {
            state.replace_view_zones(&zones.own, Vec::new(), cx);
            state.set_hidden_ranges(Vec::new(), cx);
        });
        diff.base.update(cx, |state, cx| {
            state.replace_view_zones(&zones.base, Vec::new(), cx);
            state.set_hidden_ranges(Vec::new(), cx);
        });
    }

    /// Keep the editors' view zones and hidden lines in step with the
    /// changes (run before each render): side by side, each change's
    /// shorter side padded to the longer one's height in rows, as Monaco
    /// aligns them, and each hidden run's row on both sides; inline, the
    /// hidden runs' rows. Set again only when they change.
    pub(crate) fn sync_diff_zones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut diff) = self.diff.take() else {
            return;
        };
        let tab = cx.entity().downgrade();
        if let Some(view) = diff.inline.as_mut() {
            // Again when an edit moved them (the document's text is
            // replaced as the buffer changes).
            let stale = {
                let state = view.state.read(cx);
                let expected: Vec<_> = view.hidden.iter().map(|h| h.rows.clone()).collect();
                state.hidden_ranges() != expected.as_slice()
                    || view.zones.iter().zip(&view.hidden).any(|(id, h)| {
                        state.display_map().view_zone(*id).map(|z| z.before_line)
                            != Some(h.rows.start)
                    })
            };
            if view.pending.is_none() && (stale || view.applied.as_ref() != Some(&view.hidden)) {
                let zones = view
                    .hidden
                    .iter()
                    .map(|h| hidden_zone(&tab, h.rows.start, h.buffer_rows.start, true))
                    .collect();
                let ranges = view.hidden.iter().map(|h| h.rows.clone()).collect();
                let old = std::mem::take(&mut view.zones);
                view.zones = view.state.update(cx, |state, cx| {
                    state.set_hidden_ranges(ranges, cx);
                    state.replace_view_zones(&old, zones, cx)
                });
                view.applied = Some(view.hidden.clone());
            }
            self.diff = Some(diff);
            return;
        }
        // Each change's rows on each side (wrapped lines count each row).
        let wrap = crate::settings::store::SettingsStore::get(cx).word_wrap;
        let rows = |state: &EditorState, lines: std::ops::Range<usize>| -> usize {
            if !wrap {
                return lines.len();
            }
            let map = state.display_map();
            lines
                .map(|line| map.visible_wrap_row_count_for_buffer_line(line).max(1))
                .sum()
        };
        let (own, base) = (self.state.read(cx), diff.base.read(cx));
        let mut places: Vec<(bool, usize, usize)> = Vec::new();
        for (hunk_idx, hunk) in diff.hunks.iter().enumerate() {
            let old_start = hunk.old_start.saturating_sub(1);
            let new_start = hunk.new_start.saturating_sub(1);
            // Reuse precomputed line alignments from `refresh_diff`.
            let matches: &[(usize, usize)] = diff
                .aligned_hunks
                .get(hunk_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let (mut old_at, mut new_at) = (old_start, new_start);
            let ends = matches
                .iter()
                .map(|&(o, n)| (old_start + o, new_start + n))
                .chain(std::iter::once((
                    old_start + hunk.old_lines.len(),
                    new_start + hunk.new_count,
                )));
            for (old_end, new_end) in ends {
                let old_rows = rows(base, old_at..old_end);
                let new_rows = rows(own, new_at..new_end);
                if old_rows > new_rows {
                    places.push((true, new_end, old_rows - new_rows));
                } else if new_rows > old_rows {
                    places.push((false, old_end, new_rows - old_rows));
                }
                // Past the matched pair, which may wrap differently.
                if old_end < old_start + hunk.old_lines.len() {
                    let (o, n) = (
                        rows(base, old_end..old_end + 1),
                        rows(own, new_end..new_end + 1),
                    );
                    if o > n {
                        places.push((true, new_end + 1, o - n));
                    } else if n > o {
                        places.push((false, old_end + 1, n - o));
                    }
                }
                (old_at, new_at) = (old_end + 1, new_end + 1);
            }
        }
        let key = (places, diff.hidden.clone());
        // Again when an edit moved them (a reload replaces the whole text).
        let stale = |state: &EditorState, zones: &[ViewZoneId], own: bool| {
            let lines = key
                .0
                .iter()
                .filter(|(side, _, _)| *side == own)
                .map(|&(_, line, _)| line)
                .chain(
                    key.1
                        .iter()
                        .map(|h| if own { h.rows.start } else { h.base_rows.start }),
                );
            let hidden: Vec<_> = key
                .1
                .iter()
                .map(|h| {
                    if own {
                        h.rows.clone()
                    } else {
                        h.base_rows.clone()
                    }
                })
                .collect();
            state.hidden_ranges() != hidden.as_slice()
                || zones.len() != lines.clone().count()
                || zones.iter().zip(lines).any(|(id, line)| {
                    state.display_map().view_zone(*id).map(|z| z.before_line) != Some(line)
                })
        };
        let stale = diff.zones.key.is_some()
            && (stale(own, &diff.zones.own, true) || stale(base, &diff.zones.base, false));
        if stale || diff.zones.key.as_ref() != Some(&key) {
            let pad = |side: bool| -> Vec<ViewZone> {
                key.0
                    .iter()
                    .filter(|(own, _, _)| *own == side)
                    .map(|&(_, line, lines)| {
                        ViewZone::new(line)
                            .lines(lines as f32)
                            .element(|zone, _, _| hatch(zone))
                    })
                    .chain(key.1.iter().map(|h| {
                        let at = if side {
                            h.rows.start
                        } else {
                            h.base_rows.start
                        };
                        hidden_zone(&tab, at, h.buffer_rows.start, side)
                    }))
                    .collect()
            };
            let (own_zones, base_zones) = (pad(true), pad(false));
            let own_hidden = key.1.iter().map(|h| h.rows.clone()).collect();
            let base_hidden = key.1.iter().map(|h| h.base_rows.clone()).collect();
            let old = std::mem::take(&mut diff.zones);
            let own = self.state.update(cx, |state, cx| {
                state.set_hidden_ranges(own_hidden, cx);
                state.replace_view_zones(&old.own, own_zones, cx)
            });
            let base = diff.base.update(cx, |state, cx| {
                state.set_hidden_ranges(base_hidden, cx);
                state.replace_view_zones(&old.base, base_zones, cx)
            });
            // A cursor in a hidden run goes to the first line after it, as
            // Monaco's does.
            let cursor = self.state.read(cx).cursor_position().line as usize;
            if let Some(run) = key.1.iter().find(|h| h.rows.contains(&cursor)) {
                let line = run.rows.end as u32;
                self.state.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(line, 0), window, cx)
                });
            }
            diff.zones = SideZones {
                key: Some(key),
                own,
                base,
            };
        }
        self.diff = Some(diff);
    }

    /// A hidden run's row, for the zone above its first line: "12 hidden
    /// lines" and the symbol it's in, the chevrons in the gutter (Monaco's
    /// unchanged region widget). A click shows the run.
    fn hidden_row(
        &self,
        first: usize,
        side: bool,
        zone: ViewZoneContext,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let diff = self.diff.as_ref()?;
        let hidden = match &diff.inline {
            Some(view) => &view.hidden,
            None => &diff.hidden,
        };
        let run = hidden
            .iter()
            .find(|h| h.buffer_rows.start == first)?
            .clone();
        let count = if side {
            run.rows.len()
        } else {
            run.base_rows.len()
        };
        let theme = cx.theme();
        let (text, symbol, hover) =
            if let Some(chrome) = cx.try_global::<crate::editor::find_bar::ChromeTheme>() {
                let p = &chrome.palette;
                (
                    crate::workbench::chrome::hsla(p.text_secondary),
                    crate::workbench::chrome::hsla(p.info),
                    crate::workbench::chrome::hsla(p.text),
                )
            } else {
                (theme.muted_foreground, theme.info, theme.foreground)
            };
        let background = cx
            .try_global::<crate::settings::kit_theme::EditorBackdrop>()
            .map_or(theme.background, |b| b.background);
        // The chevrons sit in the middle of the whole gutter, the editor's
        // inset included (the zone starts inside it).
        let font_size = crate::settings::store::SettingsStore::get(cx).font_size as f32;
        let inset = match &diff.inline {
            Some(view) => diff_inset(&view.state, false, font_size, cx),
            None if side => diff_inset(&self.state, false, font_size, cx),
            None => diff_inset(&diff.base, true, font_size, cx),
        };
        let top = if side {
            run.rows.start == 0
        } else {
            run.base_rows.start == 0
        };
        let rows = run.buffer_rows.clone();
        let row = div()
            .id(("diff-hidden", first * 2 + side as usize))
            .relative()
            .w_full()
            .h(px(HIDDEN_ROW))
            .flex()
            .items_center()
            // The label sits a little above the row's middle, as Monaco's,
            // but for the first row's, a little below it.
            .map(|d| {
                if top {
                    d.pt(px(2.))
                } else {
                    d.pb(px(HIDDEN_LIFT * 2.))
                }
            })
            .bg(background)
            .text_size(px(12.5))
            .font_family(crate::workbench::UI_FONT)
            .text_color(text)
            .cursor_pointer()
            .hover(move |d| d.text_color(hover))
            .child(shadows(inset))
            .child(
                div()
                    .ml(-inset)
                    .w(zone.text_left + inset)
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(
                        gpui_kit::svg()
                            .path("icons/chevrons-up-down.svg")
                            .size(px(14.))
                            .text_color(text),
                    ),
            )
            .child(format!("{count} hidden lines"))
            .when_some(run.label, |d, label| {
                d.child(div().px(px(6.)).child("|"))
                    .child(
                        gpui_kit::svg()
                            .path("icons/symbol-variable.svg")
                            .size(px(14.))
                            .mr(px(4.))
                            .text_color(symbol),
                    )
                    .child(label)
            })
            .on_click(cx.listener(move |tab, _, _, cx| tab.reveal_hidden(rows.clone(), cx)));
        // Above the first line, the editor's top padding under it.
        Some(
            div()
                .size_full()
                .bg(background)
                .child(row)
                .into_any_element(),
        )
    }

    /// ↑ ↓: the previous or next change, wrapping around.
    fn diff_go(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_ref() else {
            return;
        };
        if let Some(view) = &diff.inline {
            let row = view.state.read(cx).cursor_position().line as usize;
            let mut starts: Vec<usize> = view
                .rows
                .removed
                .iter()
                .chain(&view.rows.added)
                .map(|r| r.start as usize)
                .collect();
            starts.sort_unstable();
            starts.dedup();
            // A change is its removed lines and the added ones under them.
            starts.retain(|&s| {
                !view.rows.added.iter().any(|a| a.start as usize == s)
                    || !view.rows.removed.iter().any(|r| r.end as usize == s)
            });
            let target = if forward {
                starts.iter().find(|&&s| s > row).or(starts.first())
            } else {
                starts.iter().rev().find(|&&s| s < row).or(starts.last())
            };
            if let Some(&target) = target {
                center(&view.state.clone(), target, window, cx);
            }
            return;
        }
        let row = self.state.read(cx).cursor_position().line as usize;
        if let Some(target) = diff_view::next_change(&diff.hunks, row, forward) {
            center(&self.state.clone(), target, window, cx);
        }
    }

    /// The bar and the two sides (or the inline document), and the
    /// overview ruler at the right edge.
    pub(crate) fn diff_element(&self, editor: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let Some(diff) = self.diff.as_ref() else {
            return editor;
        };
        let settings = crate::settings::store::SettingsStore::get(cx).clone();
        let font_size = settings.font_size as f32;
        let styled = |state: &Entity<EditorState>, glyph_margin: bool| {
            let mut editor = Editor::new(state)
                .size_full()
                // No inset above line 1, as Monaco has none.
                .xsmall()
                .font_family(crate::settings::fonts::family(&settings.font_family))
                .text_size(px(font_size))
                .pl(diff_inset(state, glyph_margin, font_size, cx))
                .bordered(false);
            if settings.editor_line_height > 0 {
                editor = editor.line_height(px(settings.editor_line_height as f32));
            }
            editor.font_features(if settings.font_ligatures {
                gpui_kit::FontFeatures::default()
            } else {
                gpui_kit::FontFeatures::disable_ligatures()
            })
        };
        let border = cx.theme().border;
        let signs = Signs {
            font: gpui_kit::font(crate::settings::fonts::family(&settings.font_family)),
            size: px(font_size),
            color: cx
                .theme()
                .highlight_theme
                .style
                .editor_line_number
                .unwrap_or(cx.theme().muted_foreground),
        };
        let background = cx
            .try_global::<crate::settings::kit_theme::EditorBackdrop>()
            .map(|b| b.background)
            .unwrap_or(cx.theme().background);
        let diff_colors = DiffColors::from_app(cx);
        let ruler_colors = RulerColors {
            background,
            // Monaco's diff overview viewport: the theme's
            // `scrollbarSlider.background` (its comment color), as light
            // as it shows in the Swift app.
            viewport: signs.color.opacity(0.19),
            removed: diff_colors.removed.opacity(0.45),
            added: diff_colors.added.opacity(0.45),
        };
        let body = match &diff.inline {
            Some(view) => {
                let removed: Vec<_> = view
                    .tints
                    .rows
                    .iter()
                    .filter(|(_, _, sign)| *sign == "−")
                    .map(|(r, _, _)| r.clone())
                    .collect();
                let added: Vec<_> = view
                    .tints
                    .rows
                    .iter()
                    .filter(|(_, _, sign)| *sign == "+")
                    .map(|(r, _, _)| r.clone())
                    .collect();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().h_full().child(side(
                        styled(&view.state, false),
                        &view.state,
                        &view.tints,
                        background,
                        &signs,
                        None,
                    )))
                    .child(ruler(
                        (view.state.clone(), removed),
                        (view.state.clone(), added),
                        ruler_colors,
                    ))
                    .into_any_element()
            }
            None => {
                let base_brackets = (!diff.base_brackets.pairs.is_empty()).then(|| {
                    (
                        diff.base_brackets.clone(),
                        crate::editor::brackets::BracketColors::from_app(cx),
                    )
                });
                let sync = scroll_sync(self.state.clone(), diff.base.clone(), diff.synced.clone());
                let rows = |tints: &Tints| -> Vec<std::ops::Range<u32>> {
                    tints.rows.iter().map(|(r, _, _)| r.clone()).collect()
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .child(div().flex_1().min_w_0().h_full().child(side(
                        styled(&diff.base, true),
                        &diff.base,
                        &diff.base_tints,
                        background,
                        &signs,
                        base_brackets,
                    )))
                    .child(div().w(px(1.)).h_full().bg(border))
                    .child(div().flex_1().min_w_0().h_full().child(side(
                        editor,
                        &self.state,
                        &diff.own_tints,
                        background,
                        &signs,
                        None,
                    )))
                    .child(ruler(
                        (diff.base.clone(), rows(&diff.base_tints)),
                        (self.state.clone(), rows(&diff.own_tints)),
                        ruler_colors,
                    ))
                    .child(sync)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.diff_bar(&diff.hunks, diff.inline.is_some(), cx))
            .child(body)
            .into_any_element()
    }

    fn diff_bar(&self, hunks: &[LineHunk], inline: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let button =
            |id: &'static str, label: &'static str| Button::new(id).label(label).xsmall().outline();
        let display_path = diff_display_path(&self.path, self.git.root.as_deref(), &self.title);
        let (in_staged, in_unstaged, staged_counts) = self
            .git
            .root
            .as_deref()
            .and_then(|root| RepositoryStore::existing(root, cx))
            .and_then(|state| {
                state
                    .read(cx)
                    .snapshot
                    .as_ref()
                    .map(|snap| snapshot_file_diff_state(snap, &self.path))
            })
            .unwrap_or((false, false, None));
        let badge = diff_mode_badge(in_staged, in_unstaged, self.dirty, !hunks.is_empty());
        let (added, removed) = effective_diff_counts(badge, hunks, staged_counts);
        let mono = crate::settings::fonts::family(
            &crate::settings::store::SettingsStore::get(cx).terminal_font_family,
        );
        let (bar_bg, border, path_color, badge_bg, badge_color, added_color, removed_color, muted) =
            if let Some(chrome) = cx.try_global::<crate::editor::find_bar::ChromeTheme>() {
                let p = &chrome.palette;
                let badge_fg = match badge {
                    DiffHeaderBadge::Staged => p.success,
                    DiffHeaderBadge::Unstaged => p.warning,
                    DiffHeaderBadge::Diff => p.accent,
                };
                (
                    hsla(p.panel.opacity(0.40)),
                    hsla(p.hairline),
                    hsla(p.text_secondary),
                    hsla(p.raised),
                    hsla(badge_fg),
                    hsla(p.success),
                    hsla(p.danger),
                    hsla(p.text_tertiary),
                )
            } else {
                let badge_fg = match badge {
                    DiffHeaderBadge::Staged => theme.success,
                    DiffHeaderBadge::Unstaged => theme.warning,
                    DiffHeaderBadge::Diff => theme.accent,
                };
                (
                    theme.secondary.opacity(0.40),
                    theme.border,
                    theme.muted_foreground,
                    theme.secondary,
                    badge_fg,
                    theme.success,
                    theme.danger,
                    theme.muted_foreground,
                )
            };

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(metrics::PANE_HEADER_HEIGHT))
            .px(px(10.))
            .bg(bar_bg)
            .border_b_1()
            .border_color(border)
            .font_family(crate::workbench::UI_FONT)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .overflow_hidden()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .font_family(mono.clone())
                            .text_size(px(12.))
                            .text_color(path_color)
                            .child(display_path),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(18.))
                            .px(px(6.))
                            .rounded(px(metrics::RADIUS_SMALL))
                            .bg(badge_bg)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(badge_color)
                            .child(badge.label()),
                    )
                    .child(if added > 0 || removed > 0 {
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(5.))
                            .font_family(mono)
                            .font_features(tabular_nums())
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(div().text_color(added_color).child(format!("+{added}")))
                            .child(div().text_color(removed_color).child(format!("-{removed}")))
                            .into_any_element()
                    } else {
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(muted)
                            .child("No changes")
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        button("diff-previous", "↑")
                            .tooltip("Previous change")
                            .on_click(
                                cx.listener(|tab, _, window, cx| tab.diff_go(false, window, cx)),
                            ),
                    )
                    .child(
                        button("diff-next", "↓").tooltip("Next change").on_click(
                            cx.listener(|tab, _, window, cx| tab.diff_go(true, window, cx)),
                        ),
                    )
                    .child(
                        button(
                            "diff-layout",
                            if inline { "Side by Side" } else { "Inline" },
                        )
                        .tooltip("Switch between side by side and inline")
                        .on_click(cx.listener(
                            move |tab, _, window, cx| tab.set_diff_inline(!inline, window, cx),
                        )),
                    )
                    .child(
                        button("diff-done", "Done")
                            .tooltip("Back to the editor")
                            .on_click(
                                cx.listener(|tab, _, window, cx| tab.close_diff_view(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// Which mode badge the Diff View header displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffHeaderBadge {
    Staged,
    Unstaged,
    Diff,
}

impl DiffHeaderBadge {
    fn label(self) -> &'static str {
        match self {
            DiffHeaderBadge::Staged => "Staged Diff",
            DiffHeaderBadge::Unstaged => "Unstaged Diff",
            DiffHeaderBadge::Diff => "Diff",
        }
    }
}

/// OpenType tabular numerals (`tnum`) for aligned counters and ports.
fn tabular_nums() -> FontFeatures {
    static FEATURES: std::sync::OnceLock<FontFeatures> = std::sync::OnceLock::new();
    FEATURES
        .get_or_init(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// Choose the Diff View header mode badge from git index/working-tree status
/// and the live diff buffer state.
fn diff_mode_badge(
    in_staged: bool,
    in_unstaged: bool,
    dirty: bool,
    has_hunks: bool,
) -> DiffHeaderBadge {
    if in_staged && !in_unstaged && !dirty && !has_hunks {
        DiffHeaderBadge::Staged
    } else if in_unstaged || dirty || has_hunks {
        DiffHeaderBadge::Unstaged
    } else {
        DiffHeaderBadge::Diff
    }
}

/// Total added and removed lines across `hunks`.
fn diff_line_counts(hunks: &[LineHunk]) -> (usize, usize) {
    let added: usize = hunks.iter().map(|h| h.new_count).sum();
    let removed: usize = hunks.iter().map(|h| h.old_lines.len()).sum();
    (added, removed)
}

/// Counts shown in the Diff View header: live hunk counts when present, or the
/// file's staged line delta when viewing a clean staged file.
fn effective_diff_counts(
    badge: DiffHeaderBadge,
    hunks: &[LineHunk],
    staged_counts: Option<(usize, usize)>,
) -> (usize, usize) {
    let (added, removed) = diff_line_counts(hunks);
    if added > 0 || removed > 0 {
        (added, removed)
    } else if badge == DiffHeaderBadge::Staged {
        staged_counts.unwrap_or((0, 0))
    } else {
        (0, 0)
    }
}

/// Relative display path inside the repository root, falling back to a
/// `~`-abbreviated path or the tab title for untitled buffers.
fn diff_display_path(path: &Path, git_root: Option<&str>, title: &str) -> String {
    if path.as_os_str().is_empty() {
        return title.to_string();
    }
    if let Some(root) = git_root.filter(|r| !r.is_empty()) {
        if let Ok(rel) = path.strip_prefix(Path::new(root)) {
            let parts: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return parts.join("/");
            }
        }
    }
    abbreviate_home(&path.to_string_lossy())
}

/// Inspect `snapshot` for `file_path`: whether it has staged changes, unstaged
/// changes, and its staged `(added, removed)` line counts if known.
fn snapshot_file_diff_state(
    snapshot: &impulse_git::RepoSnapshot,
    file_path: &Path,
) -> (bool, bool, Option<(usize, usize)>) {
    let Ok(rel) = file_path.strip_prefix(Path::new(&snapshot.root)) else {
        return (false, false, None);
    };
    let rel: String = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if rel.is_empty() {
        return (false, false, None);
    }
    let staged = snapshot.staged.iter().find(|c| c.path == rel);
    let in_unstaged = snapshot.unstaged.iter().any(|c| c.path == rel)
        || snapshot.untracked.iter().any(|c| c.path == rel)
        || snapshot.conflicted.iter().any(|c| c.path == rel);
    let staged_counts = staged.and_then(|c| c.added.zip(c.removed));
    (staged.is_some(), in_unstaged, staged_counts)
}

thread_local! {
    /// Last 1-based line jumped to via `center_at` per `EditorState`, used by
    /// the editor breadcrumb bar to show a contextual `Line N` badge while the
    /// cursor stays on that line.
    static NAVIGATED_LINES: RefCell<HashMap<EntityId, u32>> = RefCell::new(HashMap::new());
}

fn record_navigated_line(id: EntityId, line_1based: u32) {
    NAVIGATED_LINES.with(|map| {
        let mut map = map.borrow_mut();
        if map.len() > 128 && !map.contains_key(&id) {
            map.clear();
        }
        map.insert(id, line_1based);
    });
}

/// Returns the 1-based line if `id` was recently navigated to `cursor_line_1based`
/// via `go_to`/`center_at` and the cursor hasn't moved off that line yet.
pub(crate) fn navigated_line(id: EntityId, cursor_line_1based: u32) -> Option<u32> {
    NAVIGATED_LINES.with(|map| {
        let mut map = map.borrow_mut();
        match map.get(&id).copied() {
            Some(line) if line == cursor_line_1based => Some(line),
            Some(_) => {
                map.remove(&id);
                None
            }
            None => None,
        }
    })
}

/// The cursor to the start of `row`, scrolled to the middle of the view
/// (Monaco's `revealPositionInCenter`).
pub(crate) fn center(
    state: &Entity<EditorState>,
    row: usize,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    center_at(state, Position::new(row as u32, 0), false, window, cx);
}

/// The cursor to `position`, its line scrolled to the middle of the view
/// (`animate`: smoothly, with `smooth_scrolling` on); false before the
/// editor's first layout, which this needs (the cursor is put there either
/// way).
pub(crate) fn center_at(
    state: &Entity<EditorState>,
    position: Position,
    animate: bool,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> bool {
    record_navigated_line(state.entity_id(), position.line + 1);
    state.update(cx, |state, cx| {
        state.set_cursor_position(position, window, cx);
        let (Some(_), Some(lh)) = (state.visible_row_range(), state.line_height()) else {
            return false;
        };
        // In display rows, which wrapped and folded lines change.
        let row = state
            .display_map()
            .buffer_line_to_display_row(position.line as usize);
        let rows = (state.input_bounds().size.height / lh).floor() as usize;
        // From the row's top, view zones included, half a view up.
        let top =
            (state.display_map().display_row_top(row, lh) - lh * (rows / 2) as f32).max(px(0.));
        // The scroll set here replaces the one GPUI Kit's layout would
        // pick to show the cursor, so it has to show the column too: back
        // to the left edge where the column fits, else the column in the
        // middle (its place guessed from a character's width).
        let column = position.character as f32;
        let x = match (crate::editor::git::text_area(state), char_width(state)) {
            _ if column == 0. => px(0.),
            (Some(area), Some(width)) => {
                let shown = state.input_bounds().right() - area.text_left;
                let at = width * column;
                if at < shown - px(20.) {
                    px(0.)
                } else {
                    -(at - shown / 2.)
                }
            }
            _ => state.scroll_offset().x,
        };
        if animate {
            state.animate_scroll_offset(point(x, -top), cx);
        } else {
            state.set_scroll_offset(point(x, -top), cx);
        }
        true
    })
}

/// A character's width, measured on a visible line.
fn char_width(state: &EditorState) -> Option<Pixels> {
    let text = state.text();
    state.visible_row_range()?.find_map(|row| {
        if row >= text.lines_len() || text.line_len(row) == 0 {
            return None;
        }
        let start = text.line_start_offset(row);
        let width = text
            .slice(start..start + text.line_len(row))
            .chars()
            .next()?
            .len_utf8();
        Some(state.range_to_bounds(&(start..start + width))?.size.width)
    })
}

/// Theme-derived diff tints matching `ReviewView::Colors` (`git_added` and
/// `git_deleted` at the same line and word opacities).
#[derive(Clone, Copy)]
struct DiffColors {
    added: Hsla,
    removed: Hsla,
    added_bg: Hsla,
    removed_bg: Hsla,
    added_word: Hsla,
    removed_word: Hsla,
}

impl DiffColors {
    fn from_app(cx: &gpui_kit::App) -> Self {
        let (added, removed, light) =
            if let Some(chrome) = cx.try_global::<crate::editor::find_bar::ChromeTheme>() {
                let p = &chrome.palette;
                (
                    crate::workbench::chrome::hsla(p.git_added),
                    crate::workbench::chrome::hsla(p.git_deleted),
                    p.is_light,
                )
            } else if let Some(git) = cx.try_global::<crate::editor::git::GitColors>() {
                (git.added, git.deleted, !cx.theme().mode.is_dark())
            } else {
                let theme = cx.theme();
                (theme.success, theme.danger, !theme.mode.is_dark())
            };
        Self {
            added,
            removed,
            added_bg: added.opacity(if light { 0.12 } else { 0.10 }),
            removed_bg: removed.opacity(if light { 0.12 } else { 0.11 }),
            added_word: added.opacity(if light { 0.30 } else { 0.28 }),
            removed_word: removed.opacity(0.30),
        }
    }
}

/// The words that changed in each change's lines that line up (as
/// `align_lines` pairs them, and the padding zones place them), as byte
/// ranges in `old` and `new`; and the rows changed whole: a change's
/// lines with nothing to line up with, all of a change that only adds or
/// only removes lines. A change with as many lines on each side pairs
/// them in order, as Monaco compares a line with its edit.
#[allow(clippy::type_complexity)]
fn changed_words(
    old: &str,
    new: &str,
    hunks: &[LineHunk],
) -> (
    Vec<std::ops::Range<usize>>,
    Vec<std::ops::Range<usize>>,
    Vec<std::ops::Range<u32>>,
    Vec<std::ops::Range<u32>>,
) {
    let new_lines: Vec<&str> = new.split('\n').collect();
    let (mut pairs, mut old_whole, mut new_whole) = (Vec::new(), Vec::new(), Vec::new());
    for hunk in hunks {
        let old_start = hunk.old_start.saturating_sub(1);
        let new_start = hunk.new_start.saturating_sub(1);
        let (old_len, new_len) = (hunk.old_lines.len(), hunk.new_count);
        if old_len == 0 || new_len == 0 {
            if old_len > 0 {
                old_whole.push(old_start as u32..(old_start + old_len) as u32);
            }
            if new_len > 0 {
                new_whole.push(new_start as u32..(new_start + new_len) as u32);
            }
            continue;
        }
        let matched: Vec<(usize, usize)> = if old_len == new_len {
            (0..old_len).map(|k| (k, k)).collect()
        } else {
            let lines: Vec<String> = (new_start..new_start + new_len)
                .map(|row| {
                    new_lines
                        .get(row)
                        .map_or("", |l| l.trim_end_matches('\r'))
                        .to_string()
                })
                .collect();
            align_lines(&hunk.old_lines, &lines)
        };
        for k in 0..old_len {
            if !matched.iter().any(|&(o, _)| o == k) {
                let row = (old_start + k) as u32;
                old_whole.push(row..row + 1);
            }
        }
        for k in 0..new_len {
            if !matched.iter().any(|&(_, n)| n == k) {
                let row = (new_start + k) as u32;
                new_whole.push(row..row + 1);
            }
        }
        pairs.extend(matched.into_iter().map(|(o, n)| {
            (
                old_start + o..old_start + o + 1,
                new_start + n..new_start + n + 1,
            )
        }));
    }
    let (removed, added) = impulse_git::buffer_diff::changed_words(old, new, pairs);
    (removed, added, old_whole, new_whole)
}

fn tints(rows: Vec<std::ops::Range<u32>>, color: Hsla, sign: &'static str) -> Tints {
    Tints {
        rows: rows
            .into_iter()
            .filter(|r| !r.is_empty())
            .map(|r| (r, color, sign))
            .collect(),
        whole: Vec::new(),
        words: Vec::new(),
    }
}

/// How the + and − beside the line numbers look.
#[derive(Clone)]
struct Signs {
    font: gpui_kit::Font,
    size: Pixels,
    color: Hsla,
}

/// The left inset that puts a Diff View side's gutter where Monaco's diff
/// editor has it: room for five-digit line numbers (`lineNumbersMinChars`)
/// ending against the − and + lane (`DIFF_DECORATIONS`), and on the
/// original side a glyph margin a line high before them, as Monaco gives
/// the side-by-side original. Less the 4 px GPUI Kit's extra-small size
/// pads with.
pub(crate) fn diff_inset(
    state: &Entity<EditorState>,
    glyph_margin: bool,
    font_size: f32,
    cx: &gpui_kit::App,
) -> Pixels {
    let state = state.read(cx);
    let digits = state.text().lines_len().max(1).to_string().len().max(3);
    let digit = font_size * 0.6;
    let margin = if glyph_margin {
        state.line_height().map_or(font_size * 1.5, f32::from)
    } else {
        0.
    };
    px((margin + digit * (digits.max(5) - digits) as f32 - 4.).max(0.))
}

/// A Diff View side: `editor` on the editor's background (its tints are
/// its own line backgrounds and range fills, under the text), the base's
/// bracket guides over it, and Monaco's diff indicators, − and +, in the
/// gutter against the code.
fn side(
    editor: impl IntoElement,
    state: &Entity<EditorState>,
    tints: &Tints,
    background: Hsla,
    signs: &Signs,
    brackets: Option<(
        crate::editor::brackets::Brackets,
        crate::editor::brackets::BracketColors,
    )>,
) -> AnyElement {
    let signs = signs.clone();
    let (state, tints) = (state.clone(), tints.clone());
    div()
        .relative()
        .size_full()
        // The theme leaves code editors' background to us.
        .bg(background)
        .child(editor)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let state = state.read(cx);
                    let (Some(visible), Some(area)) = (
                        state.visible_row_range(),
                        crate::editor::git::text_area(state),
                    ) else {
                        return;
                    };
                    // The base's bracket pair guides and matching brackets,
                    // as the buffer's own layer paints them, right of the
                    // line numbers whatever the horizontal scroll.
                    if let Some((brackets, colors)) = &brackets {
                        let column = area.text_column(bounds.right());
                        window.with_content_mask(
                            Some(gpui_kit::ContentMask { bounds: column }),
                            |window| brackets.paint(*colors, state, column, window),
                        );
                    }
                    let text = state.text();
                    let at = |row: usize| {
                        (row < text.lines_len())
                            .then(|| text.line_start_offset(row))
                            .and_then(|o| state.range_to_bounds(&(o..o)))
                    };
                    // Monaco's diff indicators, in the lane between the
                    // numbers and the code, fixed whatever the horizontal
                    // scroll (painted last: painting text needs the app,
                    // which `state` holds).
                    let mut spots = Vec::new();
                    for (rows, _, sign) in &tints.rows {
                        for row in (rows.start as usize).max(visible.start)
                            ..(rows.end as usize).min(visible.end)
                        {
                            if let Some(line) = at(row) {
                                spots.push((line, *sign));
                            }
                        }
                    }
                    let lane = px(DIFF_DECORATIONS);
                    let view = gpui_kit::ContentMask {
                        bounds: area.view(bounds),
                    };
                    window.with_content_mask(Some(view), |window| {
                        // Shape each distinct sign glyph ("+" / "−") at most
                        // once per frame instead of once per visible diff row.
                        let mut shaped_signs: Vec<(&'static str, gpui_kit::ShapedLine)> =
                            Vec::with_capacity(2);
                        for (line, sign) in spots {
                            let shaped = match shaped_signs.iter().find(|(s, _)| *s == sign) {
                                Some((_, shaped)) => shaped,
                                None => {
                                    let run = gpui_kit::TextRun {
                                        len: sign.len(),
                                        font: signs.font.clone(),
                                        color: signs.color,
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    };
                                    let shaped = window.text_system().shape_line(
                                        sign.into(),
                                        signs.size,
                                        &[run],
                                        None,
                                    );
                                    shaped_signs.push((sign, shaped));
                                    &shaped_signs.last().unwrap().1
                                }
                            };
                            // Centered in the lane.
                            let x = area.text_left - lane + (lane - shaped.width) / 2.;
                            let _ = shaped.paint(
                                point(x, line.origin.y),
                                line.size.height,
                                gpui_kit::TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}

/// The overview ruler's colors.
#[derive(Clone, Copy)]
struct RulerColors {
    background: Hsla,
    viewport: Hsla,
    removed: Hsla,
    added: Hsla,
}

/// Monaco's diff overview ruler, `RULER_WIDTH` at the Diff View's right
/// edge: the original's removed lines in the left lane, the changed
/// file's added ones in the right, each where it falls in its side's whole
/// content (hidden lines and view zones counted as they show), under the
/// viewport's shade.
fn ruler(
    removed: (Entity<EditorState>, Vec<std::ops::Range<u32>>),
    added: (Entity<EditorState>, Vec<std::ops::Range<u32>>),
    colors: RulerColors,
) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            window.paint_quad(fill(bounds, colors.background));
            let lane = bounds.size.width / 2.;
            // Over the content, or the view when that's taller, as Monaco's
            // ruler spans its scroll height.
            let total = |state: &EditorState| {
                let lh = state.line_height().unwrap_or(px(1.));
                f32::from(state.display_map().content_height(lh))
                    .max(f32::from(state.input_bounds().size.height))
                    .max(1.)
            };
            let height = bounds.size.height;
            for (k, ((state, rows), color)) in [(&removed, colors.removed), (&added, colors.added)]
                .into_iter()
                .enumerate()
            {
                let state = state.read(cx);
                let map = state.display_map();
                let lh = state.line_height().unwrap_or(px(1.));
                let total = total(state);
                let place = |line: usize| {
                    let row = map.buffer_line_to_display_row(line);
                    f32::from(map.display_row_top(row, lh)) / total
                };
                let left = bounds.left() + lane * k as f32;
                for rows in rows {
                    let last = (rows.end as usize).saturating_sub(1);
                    let top = bounds.top() + height * place(rows.start as usize);
                    let bottom = (bounds.top() + height * (place(last) + f32::from(lh) / total))
                        .max(top + px(2.));
                    window.paint_quad(fill(
                        Bounds::from_corners(point(left, top), point(left + lane, bottom)),
                        color,
                    ));
                }
            }
            // The view's place in the content (the changed side's, which
            // the other follows).
            let state = added.0.read(cx);
            let total = total(state);
            let view = f32::from(state.input_bounds().size.height);
            let scrolled = -f32::from(state.scroll_offset().y);
            let top = bounds.top() + height * (scrolled / total).clamp(0., 1.);
            let bottom = bounds.top() + height * ((scrolled + view) / total).clamp(0., 1.);
            window.paint_quad(fill(
                Bounds::from_corners(point(bounds.left(), top), point(bounds.right(), bottom)),
                colors.viewport,
            ));
        },
    )
    .w(px(RULER_WIDTH))
    .flex_none()
    .h_full()
    .into_any_element()
}

/// Keeps the two sides at one scroll offset: the padding zones make them
/// the same height line for line, so matching lines sit at the same
/// height, as in Monaco's diff editor. The side under the pointer leads
/// (the buffer when the pointer is elsewhere, as when typing).
fn scroll_sync(
    own: Entity<EditorState>,
    base: Entity<EditorState>,
    synced: Rc<Cell<Option<f32>>>,
) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let mouse = window.mouse_position();
            let base_leads =
                // The sides split what the ruler leaves.
                bounds.contains(&mouse)
                    && mouse.x < bounds.left() + (bounds.size.width - px(RULER_WIDTH)) / 2.;
            let (leader, follower) = if base_leads {
                (&base, &own)
            } else {
                (&own, &base)
            };
            let target = -f32::from(leader.read(cx).scroll_offset().y);
            let current = -f32::from(follower.read(cx).scroll_offset().y);
            if (target - current).abs() < 0.5 || synced.get() == Some(target) {
                return;
            }
            synced.set(Some(target));
            follower.update(cx, |state, cx| {
                let x = state.scroll_offset().x;
                state.set_scroll_offset(point(x, px(-target)), cx);
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// A hidden run's zone, above its first line (`at`) on one side: the
/// row the tab builds (`hidden_row`), a little taller than a line as
/// Monaco's is.
fn hidden_zone(
    tab: &gpui_kit::WeakEntity<EditorTab>,
    at: usize,
    first: usize,
    side: bool,
) -> ViewZone {
    let tab = tab.clone();
    // Above the first line, Monaco's diff editor's top padding (4 px)
    // shows under the row.
    let padding = if at == 0 { DIFF_PADDING_TOP } else { 0. };
    ViewZone::new(at)
        .px(px(HIDDEN_ROW + padding))
        .element(move |zone, _, cx| {
            tab.update(cx, |tab, cx| tab.hidden_row(first, side, zone, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element())
        })
}

/// A hidden run's row, as tall as Monaco's unchanged region widget, its
/// label `HIDDEN_LIFT` above the middle, as the Swift app shows it.
const HIDDEN_ROW: f32 = 24.;
const HIDDEN_LIFT: f32 = 2.5;
/// Monaco's diff editor's `padding.top`, which shows under a hidden run's
/// row above the first line.
const DIFF_PADDING_TOP: f32 = 4.;

/// The hidden-lines row's inner shadows, top and bottom (Monaco's
/// `diffEditor.unchangedRegionShadow`), as 1 px steps.
fn shadows(inset: Pixels) -> AnyElement {
    canvas(
        |_, _, _| {},
        |bounds, _, window, _| {
            let black = gpui_kit::black();
            for (k, alpha) in [0.12, 0.06, 0.02].into_iter().enumerate() {
                let step = px(k as f32);
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left(), bounds.top() + step),
                        gpui_kit::size(bounds.size.width, px(1.)),
                    ),
                    black.opacity(alpha),
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left(), bounds.bottom() - step - px(1.)),
                        gpui_kit::size(bounds.size.width, px(1.)),
                    ),
                    black.opacity(alpha + 0.02),
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .right_0()
    .left(-inset)
    .into_any_element()
}

/// A padding zone's diagonal fill (Monaco's `diffEditor.diagonalFill`),
/// across the text column, derived from the active chrome palette.
fn hatch(zone: ViewZoneContext) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let color: Hsla = cx
                .try_global::<crate::editor::find_bar::ChromeTheme>()
                .map(|c| crate::workbench::chrome::hsla(c.palette.hairline_strong).opacity(0.75))
                .unwrap_or_else(|| cx.theme().input.opacity(0.75));
            let area = Bounds::from_corners(
                point(bounds.left() + zone.text_left, bounds.top()),
                bounds.bottom_right(),
            );
            let mut path = gpui_kit::PathBuilder::stroke(px(1.4));
            let height = area.size.height;
            // `/` strokes 8 px apart, as the CSS gradient's tiles draw them.
            let mut x = area.left() - height;
            while x < area.right() {
                path.move_to(point(x, area.bottom()));
                path.line_to(point(x + height, area.top()));
                x += px(8.);
            }
            if let Ok(path) = path.build() {
                window.with_content_mask(Some(gpui_kit::ContentMask { bounds: area }), |window| {
                    window.paint_path(path, color)
                });
            }
        },
    )
    .size_full()
    .into_any_element()
}

/// The lines of a change that match, as pairs of indexes into `old` and
/// `new` in order: the pairing with the most similarity (Dice over their
/// words), counting pairs at least half alike, as Monaco's diff editor
/// lines up a line and its edit. Larger changes aren't paired.
fn align_lines(old: &[String], new: &[String]) -> Vec<(usize, usize)> {
    let (m, n) = (old.len(), new.len());
    if m == 0 || n == 0 || m * n > 2500 {
        return Vec::new();
    }
    let words = |line: &str| -> std::collections::HashSet<String> {
        line.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (old_words, new_words): (Vec<_>, Vec<_>) = (
        old.iter().map(|l| words(l)).collect(),
        new.iter().map(|l| words(l)).collect(),
    );
    let similarity = |i: usize, j: usize| -> f32 {
        let (a, b) = (&old_words[i], &new_words[j]);
        if a.is_empty() || b.is_empty() {
            return 0.;
        }
        2. * a.intersection(b).count() as f32 / (a.len() + b.len()) as f32
    };
    // best[i][j]: the most similarity pairing old[i..] with new[j..].
    let mut best = vec![vec![0f32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            let sim = similarity(i, j);
            let pair = if sim >= 0.5 {
                sim + best[i + 1][j + 1]
            } else {
                0.
            };
            best[i][j] = pair.max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while i < m && j < n {
        let sim = similarity(i, j);
        if sim >= 0.5 && best[i][j] == sim + best[i + 1][j + 1] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// Where an unchanged run of `len` rows starting at `start` (of `total`)
/// hides, keeping the context lines beside the changes around it (none
/// at the document's ends), when enough of it would go.
fn hidden_part(start: usize, len: usize, total: usize) -> Option<std::ops::Range<usize>> {
    let end = start + len;
    let lead = if start == 0 {
        0
    } else {
        diff_view::CONTEXT_LINES
    };
    let trail = if end >= total {
        0
    } else {
        diff_view::CONTEXT_LINES
    };
    (len >= lead + trail + diff_view::MINIMUM_HIDDEN).then(|| start + lead..end - trail)
}

/// The symbol a hidden run sits in, as Monaco's row names it: the scope
/// around its last line (by indentation, as sticky scroll finds them),
/// named by its opening line.
fn run_label(lines: &[&str], last: usize, tab_size: usize) -> Option<String> {
    let scope = impulse_kit::sticky_scroll::scope_rows(lines, last, tab_size, 1);
    symbol_name(lines.get(*scope.last()?)?)
}

/// The name a scope's opening line gives: the word after a declaring
/// keyword (`function forecastFor`, `type Forecast`, `const forecast`),
/// else the word before its parameters.
fn symbol_name(line: &str) -> Option<String> {
    const DECLARING: &[&str] = &[
        "function",
        "class",
        "type",
        "interface",
        "enum",
        "struct",
        "trait",
        "impl",
        "fn",
        "def",
        "mod",
        "module",
        "namespace",
        "const",
        "let",
        "var",
        "func",
        "object",
        "record",
    ];
    let words: Vec<(usize, &str)> = line
        .match_indices(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .scan(0, |start, (at, sep)| {
            let word = (*start, &line[*start..at]);
            *start = at + sep.len();
            Some(word)
        })
        .chain(std::iter::once({
            let start = line
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .map_or(0, |at| at + 1);
            (start, &line[start..])
        }))
        .filter(|(_, w)| !w.is_empty())
        .collect();
    let is_name = |w: &str| {
        w.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
            && !DECLARING.contains(&w)
    };
    if let Some(at) = words.iter().rposition(|(_, w)| DECLARING.contains(w)) {
        if let Some((_, name)) = words[at + 1..].iter().find(|(_, w)| is_name(w)) {
            return Some(name.to_string());
        }
    }
    let paren = line.find('(')?;
    words
        .iter()
        .rev()
        .find(|(start, w)| start + w.len() <= paren && is_name(w))
        .map(|(_, w)| w.to_string())
}

/// Side by side: the unchanged runs between the changes that hide, on the
/// buffer's side (`new`) and the base's, leaving out runs over `revealed`
/// buffer rows.
fn side_hidden(
    old: &str,
    new: &str,
    hunks: &[LineHunk],
    revealed: &[std::ops::Range<usize>],
    tab_size: usize,
) -> Vec<Hidden> {
    let new_lines: Vec<&str> = new.split('\n').collect();
    let old_len = old.split('\n').count();
    let mut hidden = Vec::new();
    let (mut new_at, mut old_at) = (0, 0);
    let ends = hunks
        .iter()
        .map(|h| {
            (
                h.new_start.saturating_sub(1),
                h.new_count,
                h.old_start.saturating_sub(1),
                h.old_lines.len(),
            )
        })
        .chain(std::iter::once((new_lines.len(), 0, old_len, 0)));
    for (new_start, new_count, old_start, old_count) in ends {
        let len = new_start
            .saturating_sub(new_at)
            .min(old_start.saturating_sub(old_at));
        // A run reaching the end of either side keeps no trailing context.
        let total = if new_at + len >= new_lines.len() || old_at + len >= old_len {
            new_at + len
        } else {
            usize::MAX
        };
        if let Some(rows) = hidden_part(new_at, len, total) {
            let base_rows = rows.start - new_at + old_at..rows.end - new_at + old_at;
            if !revealed
                .iter()
                .any(|r| r.start < rows.end && rows.start < r.end)
            {
                hidden.push(Hidden {
                    label: run_label(&new_lines, rows.end - 1, tab_size),
                    buffer_rows: rows.clone(),
                    rows,
                    base_rows,
                });
            }
        }
        new_at = new_start + new_count;
        old_at = old_start + old_count;
    }
    hidden
}

/// Inline: the unchanged runs of the document that hide, leaving out runs
/// over `revealed` buffer rows.
fn inline_hidden(
    diff: &diff_view::InlineDiff,
    text: &str,
    revealed: &[std::ops::Range<usize>],
    tab_size: usize,
) -> Vec<Hidden> {
    let lines: Vec<&str> = text.split('\n').collect();
    let rows = diff.buffer_rows.len();
    let changed = |row: usize| {
        let row = row as u32;
        diff.removed
            .iter()
            .chain(&diff.added)
            .any(|r| r.contains(&row))
    };
    let mut hidden = Vec::new();
    let mut row = 0;
    while row < rows {
        if changed(row) {
            row += 1;
            continue;
        }
        let start = row;
        while row < rows && !changed(row) {
            row += 1;
        }
        let Some(part) = hidden_part(start, row - start, rows) else {
            continue;
        };
        let (Some(Some(first)), Some(Some(last))) = (
            diff.buffer_rows.get(part.start),
            diff.buffer_rows.get(part.end - 1),
        ) else {
            continue;
        };
        let buffer_rows = *first..*last + 1;
        if revealed
            .iter()
            .any(|r| r.start < buffer_rows.end && buffer_rows.start < r.end)
        {
            continue;
        }
        hidden.push(Hidden {
            label: run_label(&lines, part.end - 1, tab_size),
            base_rows: part.clone(),
            rows: part,
            buffer_rows,
        });
    }
    hidden
}

#[cfg(test)]
mod tests {
    use super::*;
    use impulse_kit::git::editor_marks::line_hunks;

    fn numbered(lines: std::ops::Range<usize>) -> String {
        lines.map(|n| format!("line {n}\n")).collect()
    }

    #[test]
    fn unchanged_runs_hide_on_both_sides_with_context() {
        // 30 lines; line 10 changed, two lines added after line 20.
        let old = numbered(0..30);
        let new = old
            .replace("line 10\n", "LINE 10\n")
            .replace("line 20\n", "line 20\nadded\nadded\n");
        let hunks = line_hunks(&old, &new);
        let hidden = side_hidden(&old, &new, &hunks, &[], 4);
        let rows: Vec<_> = hidden
            .iter()
            .map(|h| (h.rows.clone(), h.base_rows.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                // From the top to three lines before the change.
                (0..7, 0..7),
                // Between the changes, three lines either side.
                (14..18, 14..18),
                // After the addition to the end (the final empty line too).
                (26..33, 24..31),
            ]
        );
        // Revealed rows stay shown.
        let hidden = side_hidden(&old, &new, &hunks, std::slice::from_ref(&(15..16)), 4);
        assert_eq!(hidden.len(), 2);
    }

    #[test]
    fn lines_of_a_change_pair_with_their_edits() {
        let old: Vec<String> = [
            "const TTL_MS = 60_000;",
            "const cache = new TTLCache<Forecast>(TTL_MS);",
        ]
        .map(String::from)
        .to_vec();
        let new: Vec<String> = [
            "// Ten minutes unless FORECAST_TTL_MS says otherwise.",
            "const DEFAULT_TTL_MS = 10 * 60 * 1000;",
            "const TTL_MS = Number(process.env.FORECAST_TTL_MS ?? DEFAULT_TTL_MS);",
            "export const forecastCache = new TTLCache<Forecast>(TTL_MS);",
        ]
        .map(String::from)
        .to_vec();
        // As the Swift app's shot pairs them: the cache lines.
        assert_eq!(align_lines(&old, &new), [(1, 3)]);
        assert!(align_lines(&old, &[]).is_empty());
    }

    #[test]
    fn lines_with_nothing_to_line_up_with_change_whole() {
        let old = "x\nconst TTL_MS = 60_000;\nconst cache = new TTLCache<Forecast>(TTL_MS);\ny\n";
        let new = "x\n// Ten minutes\nconst DEFAULT_TTL_MS = 10;\n\
                   const TTL_MS = Number(process.env.X ?? DEFAULT_TTL_MS);\n\
                   export const forecastCache = new TTLCache<Forecast>(TTL_MS);\ny\n";
        let (removed, added, old_whole, new_whole) = changed_words(old, new, &line_hunks(old, new));
        // The first old line lines up with nothing; the second with the
        // last new line, which differ by words.
        assert_eq!(old_whole, vec![1..2]);
        assert_eq!(new_whole, vec![1..2, 2..3, 3..4]);
        assert_eq!(
            removed.iter().map(|r| &old[r.clone()]).collect::<Vec<_>>(),
            vec!["cache"]
        );
        assert!(added.iter().any(|r| &new[r.clone()] == "forecastCache"));
        // A change that only adds lines changes them whole.
        let (_, _, old_whole, new_whole) = changed_words(
            "a\nb\n",
            "a\nnew\nb\n",
            &line_hunks("a\nb\n", "a\nnew\nb\n"),
        );
        assert!(old_whole.is_empty());
        assert_eq!(new_whole, vec![1..2]);
    }

    #[test]
    fn short_runs_stay_shown() {
        let old = numbered(0..8);
        let new = old.replace("line 4\n", "LINE 4\n");
        let hunks = line_hunks(&old, &new);
        // Four lines before the change: one would hide, fewer than three.
        assert!(side_hidden(&old, &new, &hunks, &[], 4).is_empty());
    }

    #[test]
    fn inline_runs_map_to_buffer_rows() {
        let old = numbered(0..20);
        let new = old.replace("line 10\n", "LINE 10\n");
        let hunks = line_hunks(&old, &new);
        let inline = diff_view::inline(&new, &hunks);
        let hidden = inline_hidden(&inline, &inline.text, &[], 4);
        // The removed line 10 sits above the buffer's line 10 (row 11).
        let rows: Vec<_> = hidden
            .iter()
            .map(|h| (h.rows.clone(), h.buffer_rows.clone()))
            .collect();
        assert_eq!(rows, [(0..7, 0..7), (15..22, 14..21)]);
    }

    #[test]
    fn runs_are_named_by_the_scope_around_them() {
        assert_eq!(
            symbol_name("export type Forecast = {"),
            Some("Forecast".into())
        );
        assert_eq!(
            symbol_name("  const forecast: Forecast = {"),
            Some("forecast".into())
        );
        assert_eq!(
            symbol_name("export async function forecastFor(trailId: string): P {"),
            Some("forecastFor".into())
        );
        assert_eq!(symbol_name("  render(props) {"), Some("render".into()));
        assert_eq!(symbol_name("}"), None);
        let lines = ["type A = {", "  x: number;", "  y: number;", "};"];
        assert_eq!(run_label(&lines, 2, 4), Some("A".into()));
    }

    #[test]
    fn diff_header_badge_and_counts_reflect_staged_and_unstaged_state() {
        assert_eq!(
            diff_mode_badge(true, false, false, false),
            DiffHeaderBadge::Staged
        );
        assert_eq!(DiffHeaderBadge::Staged.label(), "Staged Diff");
        assert_eq!(
            diff_mode_badge(false, true, false, true),
            DiffHeaderBadge::Unstaged
        );
        assert_eq!(DiffHeaderBadge::Unstaged.label(), "Unstaged Diff");
        // Unstaged edits on top of a staged file are still an unstaged diff.
        assert_eq!(
            diff_mode_badge(true, true, false, true),
            DiffHeaderBadge::Unstaged
        );
        assert_eq!(
            diff_mode_badge(true, false, true, false),
            DiffHeaderBadge::Unstaged
        );
        // Clean file with no staged/unstaged diff falls back to generic Diff.
        assert_eq!(
            diff_mode_badge(false, false, false, false),
            DiffHeaderBadge::Diff
        );
        assert_eq!(DiffHeaderBadge::Diff.label(), "Diff");

        let hunks = line_hunks("a\nb\nc\n", "a\nB1\nB2\nc\n");
        assert_eq!(diff_line_counts(&hunks), (2, 1));
        assert_eq!(
            effective_diff_counts(DiffHeaderBadge::Unstaged, &hunks, Some((10, 4))),
            (2, 1)
        );
        assert_eq!(
            effective_diff_counts(DiffHeaderBadge::Staged, &[], Some((11, 3))),
            (11, 3)
        );
        assert_eq!(
            effective_diff_counts(DiffHeaderBadge::Diff, &[], Some((11, 3))),
            (0, 0)
        );
    }

    #[test]
    fn diff_display_path_uses_repo_relative_path_when_under_root() {
        assert_eq!(
            diff_display_path(
                Path::new("/repo/src/lib/cache.ts"),
                Some("/repo"),
                "cache.ts"
            ),
            "src/lib/cache.ts"
        );
        assert_eq!(
            diff_display_path(Path::new(""), Some("/repo"), "Untitled"),
            "Untitled"
        );
    }
}
