//! Terminal regex search using alacritty_terminal's search engine.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::term::search::{Match, RegexSearch};
use alacritty_terminal::term::Term;
use serde::Serialize;

use crate::buffer::HighlightRange;

/// Result of a search operation, serialized as JSON for the FFI layer.
#[derive(Clone, Debug, Serialize)]
pub struct SearchResult {
    pub match_row: i32,
    pub match_start_col: i32,
    pub match_end_col: i32,
}

impl SearchResult {
    /// A "no match" sentinel value.
    pub fn no_match() -> Self {
        Self {
            match_row: -1,
            match_start_col: -1,
            match_end_col: -1,
        }
    }
}

/// How many matches a search has across the scrollback and which one is
/// current.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    /// 1-based index of the current match among all matches (0: none yet).
    pub current: usize,
    pub total: usize,
    /// Counting stopped at the limit; there may be more.
    pub capped: bool,
    /// The pattern didn't compile.
    pub invalid: bool,
}

/// Most matches counted; a search with more shows "9999+".
pub(crate) const MATCH_LIMIT: usize = 9_999;
/// Rows looked through for a first match while the caller waits. The rest
/// is a `SearchJob`'s.
const QUICK_ROWS: usize = 1000;
/// Rows a `SearchJob` looks through before letting others at the terminal:
/// about a millisecond's worth.
const SLICE_ROWS: i32 = 500;

/// Where the grid's lines are among all the rows there have been, as
/// command blocks count them: rows keep their number while output scrolls
/// them, until `epoch` says they moved (a resize, a clear, the alternate
/// screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rows {
    /// The oldest row still in the scrollback.
    pub top: i64,
    /// The row of the screen's first line.
    pub screen: i64,
    pub epoch: u64,
    /// Changes whenever the grid does.
    pub version: u64,
}

impl Rows {
    fn row(&self, line: Line) -> i64 {
        self.screen + i64::from(line.0)
    }

    /// `row`'s line, the oldest one's if it has left the scrollback.
    fn line(&self, row: i64) -> Line {
        Line((row.max(self.top) - self.screen) as i32)
    }
}

/// A match: the row and column it starts at, and its last column (maybe
/// rows further down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hit {
    row: i64,
    start: u16,
    end: u16,
}

impl Hit {
    fn new(found: &Match, rows: &Rows) -> Self {
        Self {
            row: rows.row(found.start().line),
            start: found.start().column.0 as u16,
            end: found.end().column.0 as u16,
        }
    }

    fn at(&self) -> (i64, u16) {
        (self.row, self.start)
    }

    fn point(&self, rows: &Rows) -> Point {
        Point::new(rows.line(self.row), Column(self.start.into()))
    }
}

/// Every match there was when they were counted, in order.
#[derive(Debug)]
struct Matches {
    hits: Vec<Hit>,
    /// Counting stopped at the limit.
    capped: bool,
    epoch: u64,
    version: u64,
}

impl Matches {
    /// The first hit still in the scrollback.
    fn kept(&self, rows: &Rows) -> usize {
        self.hits.partition_point(|hit| hit.row < rows.top)
    }
}

/// What a `SearchJob` found, for `TerminalBackend::search_progress`.
pub struct SearchStep {
    generation: u64,
    found: Found,
}

enum Found {
    /// The first match.
    First { hit: Hit, epoch: u64 },
    /// All of them.
    All(Matches),
}

/// The slow part of a search, for a background thread: the first match when
/// it isn't near the viewport, then the count, a slice of rows at a time so
/// output and painting don't wait for it. It gives up once the search
/// changes or is cleared.
pub struct SearchJob {
    pattern: String,
    regex: Option<RegexSearch>,
    /// Look for the first match from this row on, then from the top.
    first: Option<i64>,
    epoch: u64,
    generation: u64,
    current: Arc<AtomicU64>,
    look: Box<dyn Look>,
    done: bool,
}

/// The terminal a job searches: calls back with it locked.
pub(crate) trait Look: Send {
    fn look(&self, with: &mut dyn FnMut(&mut dyn Scan, Rows));
}

/// A locked terminal, whatever its event listener.
pub(crate) trait Scan {
    /// Give `each` the matches from `from` on, until it returns false or
    /// the slice ends; returns the line after the slice, or none when that
    /// was the rest of the grid.
    fn scan(
        &mut self,
        regex: &mut RegexSearch,
        from: Line,
        each: &mut dyn FnMut(&Match) -> bool,
    ) -> Option<Line>;
}

impl<T> Scan for &Term<T> {
    fn scan(
        &mut self,
        regex: &mut RegexSearch,
        from: Line,
        each: &mut dyn FnMut(&Match) -> bool,
    ) -> Option<Line> {
        let bottom = Line(self.screen_lines() as i32 - 1);
        // Up to the end of a line, as matches run on into the rows it wraps
        // to. The screen's own rows can change between slices, so they are
        // all in the last one.
        let last = Line((from.0 + SLICE_ROWS - 1).min(bottom.0));
        let mut end = self.line_search_right(Point::new(last, Column(0)));
        if end.line >= 0 {
            end = Point::new(bottom, self.last_column());
        }
        let mut cursor = Point::new(from, Column(0));
        while let Some(found) = self.regex_search_right(regex, cursor, end) {
            if !each(&found) {
                break;
            }
            let next = found.end().add(*self, Boundary::Grid, 1);
            // Stop at the end of the grid (add can't move past it).
            if next <= *found.end() || next > end {
                break;
            }
            cursor = next;
        }
        (end.line < bottom).then(|| end.line + 1)
    }
}

impl SearchJob {
    /// The next thing found, none when there's nothing more to look for.
    /// Takes as long as it takes.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<SearchStep> {
        if self.done {
            return None;
        }
        if self.regex.is_none() {
            self.regex = Some(RegexSearch::new(&self.pattern).ok()?);
        }
        let found = match self.first.take() {
            Some(origin) => self.find_first(origin)?,
            None => self.count()?,
        };
        self.done = matches!(found, Found::All(_));
        Some(SearchStep {
            generation: self.generation,
            found,
        })
    }

    /// Run `with` on the locked terminal, unless the search was given up.
    /// Says first whether rows have moved since the last slice.
    fn slice(
        &mut self,
        mut with: impl FnMut(&mut dyn Scan, &mut RegexSearch, Rows, bool),
    ) -> Option<()> {
        let regex = self.regex.as_mut()?;
        let (current, generation) = (&self.current, self.generation);
        let epoch = &mut self.epoch;
        let mut ran = None;
        self.look.look(&mut |term, rows| {
            if current.load(Ordering::Acquire) == generation {
                let moved = std::mem::replace(epoch, rows.epoch) != rows.epoch;
                with(term, regex, rows, moved);
                ran = Some(());
            }
        });
        ran
    }

    fn find_first(&mut self, origin: i64) -> Option<Found> {
        let mut from = origin;
        // Set once past the bottom: where the rows from the top end.
        let mut until = None;
        let mut version = 0;
        loop {
            let mut hit = None;
            let mut over = false;
            self.slice(|term, regex, rows, moved| {
                if moved {
                    (from, until) = (rows.top, Some(i64::MAX));
                }
                let next = term.scan(regex, rows.line(from), &mut |found| {
                    hit = Some((Hit::new(found, &rows), rows.epoch));
                    false
                });
                match next {
                    Some(line) => from = rows.row(line),
                    None => {
                        version = rows.version;
                        over = until.is_some();
                        (from, until) = (rows.top, Some(origin));
                    }
                }
            })?;
            if let Some((hit, epoch)) = hit {
                return Some(Found::First { hit, epoch });
            }
            if over || until.is_some_and(|until| from >= until) {
                return Some(Found::All(Matches {
                    hits: Vec::new(),
                    capped: false,
                    epoch: self.epoch,
                    version,
                }));
            }
        }
    }

    fn count(&mut self) -> Option<Found> {
        let mut hits: Vec<Hit> = Vec::new();
        let mut from = i64::MIN;
        loop {
            let mut over = None;
            self.slice(|term, regex, rows, moved| {
                if moved {
                    hits.clear();
                    from = i64::MIN;
                }
                let next = term.scan(regex, rows.line(from), &mut |found| {
                    hits.push(Hit::new(found, &rows));
                    hits.len() < MATCH_LIMIT
                });
                let capped = hits.len() >= MATCH_LIMIT;
                match next.filter(|_| !capped) {
                    Some(line) => from = rows.row(line),
                    None => over = Some((capped, rows.version)),
                }
            })?;
            if let Some((capped, version)) = over {
                return Some(Found::All(Matches {
                    hits,
                    capped,
                    epoch: self.epoch,
                    version,
                }));
            }
        }
    }
}

/// Wraps alacritty_terminal's RegexSearch to maintain search state across calls.
pub(crate) struct TerminalSearch {
    regex: Option<RegexSearch>,
    /// The current match, the origin for next/prev navigation, and the
    /// epoch its row is in.
    last_match: Option<(Hit, u64)>,
    /// The pattern last given didn't compile.
    invalid: bool,
    /// The last search pattern, so we can avoid recompiling when the same
    /// pattern is provided again.
    last_pattern: String,
    /// All matches, once a job has counted them.
    matches: Option<Matches>,
    /// The first match isn't near: a job looks for it from this row on.
    first_from: Option<i64>,
    /// Changes with the pattern, which stops the jobs of the one before.
    generation: Arc<AtomicU64>,
}

impl TerminalSearch {
    pub fn new() -> Self {
        Self {
            regex: None,
            last_match: None,
            invalid: false,
            last_pattern: String::new(),
            matches: None,
            first_from: None,
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Compile a regex pattern and find the first match, searching forward
    /// from the top of the viewport. One that isn't near is left to `job`.
    pub fn search<T>(&mut self, term: &Term<T>, rows: &Rows, pattern: &str) -> SearchResult {
        if pattern.is_empty() {
            self.clear();
            return SearchResult::no_match();
        }

        // Recompile only if the pattern changed.
        if pattern != self.last_pattern || self.regex.is_none() {
            self.clear();
            match RegexSearch::new(pattern) {
                Ok(regex) => {
                    self.regex = Some(regex);
                    self.last_pattern = pattern.to_string();
                }
                Err(_) => {
                    self.invalid = true;
                    return SearchResult::no_match();
                }
            }
        }

        // Search forward from the top-left of the visible viewport. Alacritty
        // represents scrollback rows as negative line numbers when the display
        // is scrolled away from the bottom.
        let (origin, _, _) = Self::viewport_bounds(term);
        self.last_match = None;
        self.first_from = None;
        if self.fresh(rows).is_some() {
            return self.step(term, rows, Direction::Right);
        }
        let Some(regex) = self.regex.as_mut() else {
            return SearchResult::no_match();
        };
        let near = term
            .search_next(
                regex,
                origin,
                Direction::Right,
                Side::Left,
                Some(QUICK_ROWS),
            )
            // Before the origin is where a search of everything ends.
            .filter(|found| *found.start() >= origin);
        match near {
            Some(found) => self.found(term, rows, Hit::new(&found, rows)),
            None => {
                self.first_from = Some(rows.row(origin.line));
                SearchResult::no_match()
            }
        }
    }

    /// Find the next match after the current one.
    pub fn search_next<T>(&mut self, term: &Term<T>, rows: &Rows) -> SearchResult {
        self.step(term, rows, Direction::Right)
    }

    /// Find the previous match before the current one.
    pub fn search_prev<T>(&mut self, term: &Term<T>, rows: &Rows) -> SearchResult {
        self.step(term, rows, Direction::Left)
    }

    fn step<T>(&mut self, term: &Term<T>, rows: &Rows, direction: Direction) -> SearchResult {
        let forward = direction == Direction::Right;
        let (top, bottom, _) = Self::viewport_bounds(term);
        // A job is still looking for the first one.
        if self.regex.is_none() || self.first_from.is_some() {
            return SearchResult::no_match();
        }
        let current = self.current(rows);
        if let Some(matches) = self.fresh(rows).filter(|matches| !matches.capped) {
            let hits = &matches.hits[matches.kept(rows)..];
            let hit = if forward {
                let at = current.map_or((rows.row(top.line), 0), |hit| (hit.row, hit.start + 1));
                let next = hits.partition_point(|hit| hit.at() < at);
                hits.get(next).or(hits.first())
            } else {
                let at = current.map_or((rows.row(bottom.line) + 1, 0), |hit| hit.at());
                let next = hits.partition_point(|hit| hit.at() < at);
                next.checked_sub(1).map(|i| &hits[i]).or(hits.last())
            };
            return match hit.copied() {
                Some(hit) => self.found(term, rows, hit),
                None => SearchResult::no_match(),
            };
        }
        if current.is_none() && self.matches.as_ref().is_some_and(|m| m.hits.is_empty()) {
            // There was none, but there's been output since: look again.
            self.first_from = Some(rows.row(top.line));
            return SearchResult::no_match();
        }
        // One past the current match, so it isn't found again.
        let origin = match (current.map(|hit| hit.point(rows)), forward) {
            (Some(at), true) => at.add(term, Boundary::None, 1),
            (Some(at), false) => at.sub(term, Boundary::None, 1),
            (None, true) => top,
            (None, false) => bottom,
        };
        let found = self
            .regex
            .as_mut()
            .and_then(|regex| term.search_next(regex, origin, direction, Side::Left, None));
        match found {
            Some(found) => self.found(term, rows, Hit::new(&found, rows)),
            None => SearchResult::no_match(),
        }
    }

    fn found<T>(&mut self, term: &Term<T>, rows: &Rows, hit: Hit) -> SearchResult {
        self.last_match = Some((hit, rows.epoch));
        SearchResult {
            match_row: rows.line(hit.row).0 + term.grid().display_offset() as i32,
            match_start_col: hit.start.into(),
            match_end_col: hit.end.into(),
        }
    }

    /// The matches, when the grid hasn't changed since they were counted.
    fn fresh(&self, rows: &Rows) -> Option<&Matches> {
        self.matches
            .as_ref()
            .filter(|m| m.epoch == rows.epoch && m.version == rows.version)
    }

    /// The current match, while its row is there.
    fn current(&self, rows: &Rows) -> Option<Hit> {
        self.last_match
            .filter(|(hit, epoch)| *epoch == rows.epoch && hit.row >= rows.top)
            .map(|(hit, _)| hit)
    }

    /// Start of the current match, if any.
    pub fn current_match(&self, rows: &Rows) -> Option<Point> {
        self.current(rows).map(|hit| hit.point(rows))
    }

    /// What's left of the search to do, if anything: the first match, or
    /// the count when there's none or the grid has changed since.
    pub fn job(&self, rows: &Rows, look: impl Look + 'static) -> Option<SearchJob> {
        if self.regex.is_none() || self.first_from.is_none() && self.fresh(rows).is_some() {
            return None;
        }
        Some(SearchJob {
            pattern: self.last_pattern.clone(),
            regex: None,
            first: self.first_from,
            epoch: rows.epoch,
            generation: self.generation.load(Ordering::Acquire),
            current: Arc::clone(&self.generation),
            look: Box::new(look),
            done: false,
        })
    }

    /// Take what a job found; true when that's a match to show.
    pub fn progress(&mut self, rows: &Rows, step: SearchStep) -> bool {
        if step.generation != self.generation.load(Ordering::Acquire) {
            return false;
        }
        match step.found {
            Found::First { hit, epoch } => {
                let wanted = self.first_from.take().is_some();
                if wanted {
                    self.last_match = Some((hit, epoch));
                }
                wanted
            }
            Found::All(matches) => {
                let from = self.first_from.take();
                let first = from.and_then(|from| {
                    let next = matches.hits.partition_point(|hit| hit.row < from);
                    matches.hits.get(next).or(matches.hits.first()).copied()
                });
                if let Some(hit) = first {
                    self.last_match = Some((hit, matches.epoch));
                } else if let Some((hit, epoch)) = self.last_match {
                    // The rows moved since it was found (the find bar takes
                    // some as it opens): the match nearest to where it was.
                    if epoch != matches.epoch {
                        let next = matches.hits.partition_point(|h| h.at() < hit.at());
                        let near = [Some(next), next.checked_sub(1)]
                            .into_iter()
                            .filter_map(|i| matches.hits.get(i?))
                            .min_by_key(|h| (h.row - hit.row).abs());
                        self.last_match = near.map(|hit| (*hit, matches.epoch));
                    }
                }
                self.matches = Some(matches);
                first.is_some() && self.current(rows).is_some()
            }
        }
    }

    /// Whether there are matches to count, or a first one to find, that no
    /// job has yet.
    pub fn counting(&self) -> bool {
        self.regex.is_some() && self.matches.is_none()
    }

    /// How many matches there were when they were last counted, and the
    /// current one's position among them.
    pub fn stats(&self, rows: &Rows) -> SearchStats {
        let mut stats = SearchStats {
            invalid: self.invalid,
            ..Default::default()
        };
        let Some(matches) = &self.matches else {
            return stats;
        };
        stats.capped = matches.capped;
        // Rows that have moved since can't be told from ones gone.
        let kept = if matches.epoch == rows.epoch {
            matches.kept(rows)
        } else {
            0
        };
        let hits = &matches.hits[kept..];
        stats.total = hits.len();
        stats.current = self
            .last_match
            .filter(|(_, epoch)| *epoch == matches.epoch)
            .and_then(|(hit, _)| hits.binary_search_by_key(&hit.at(), Hit::at).ok())
            .map_or(0, |i| i + 1);
        stats
    }

    /// Clear all search state.
    pub fn clear(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.regex = None;
        self.last_match = None;
        self.invalid = false;
        self.last_pattern.clear();
        self.matches = None;
        self.first_from = None;
    }

    /// Return all match ranges visible in the viewport, `num_lines` rows
    /// from its top, for the grid snapshot buffer. These ranges drive the amber highlight rendering.
    pub fn visible_matches<T>(&mut self, term: &Term<T>, num_lines: usize) -> Vec<HighlightRange> {
        let regex = match self.regex.as_mut() {
            Some(r) => r,
            None => return Vec::new(),
        };

        let num_cols = term.columns();
        let mut ranges = Vec::new();

        // Search through the entire visible viewport.
        let (start, mut end, display_offset) = Self::viewport_bounds(term);
        end.line = Line(num_lines as i32 - 1 - display_offset);

        // Use regex_search_right to iterate through all matches in the viewport.
        let mut cursor = start;

        // The snapshot header counts ranges in a u16.
        while ranges.len() < u16::MAX as usize {
            match term.regex_search_right(regex, cursor, end) {
                Some(m) => {
                    let m_start = *m.start();
                    let m_end = *m.end();

                    // Only include matches whose lines are in [0, num_lines).
                    let viewport_start_row = m_start.line.0 + display_offset;
                    if viewport_start_row >= 0 && (viewport_start_row as usize) < num_lines {
                        // A match may span multiple lines; emit one range per line.
                        let start_row = (m_start.line.0 + display_offset).max(0) as usize;
                        let end_row =
                            ((m_end.line.0 + display_offset).max(0) as usize).min(num_lines - 1);
                        for row in start_row..=end_row {
                            let grid_line = row as i32 - display_offset;
                            let sc = if grid_line == m_start.line.0 {
                                m_start.column.0
                            } else {
                                0
                            };
                            let ec = if grid_line == m_end.line.0 {
                                m_end.column.0
                            } else {
                                num_cols - 1
                            };
                            ranges.push(HighlightRange {
                                row: row as u16,
                                start_col: sc as u16,
                                end_col: ec as u16,
                            });
                        }
                    }

                    // Advance past this match. At the grid's last cell `add`
                    // can't move forward (it clamps or wraps), which would find
                    // the same match again.
                    let next = m_end.add(term, Boundary::Grid, 1);
                    if next <= m_end || next > end {
                        break;
                    }
                    cursor = next;
                }
                None => break,
            }
        }

        ranges.truncate(u16::MAX as usize);
        ranges
    }

    fn viewport_bounds<T>(term: &Term<T>) -> (Point, Point, i32) {
        let display_offset = term.grid().display_offset() as i32;
        let top_line = Line(-display_offset);
        let bottom_line = Line(term.screen_lines() as i32 - 1 - display_offset);
        let last_col = Column(term.columns().saturating_sub(1));
        (
            Point::new(top_line, Column(0)),
            Point::new(bottom_line, last_col),
            display_offset,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    /// A search over a term that grows as a terminal's does, with room for
    /// all its output.
    struct Terminal {
        term: std::sync::Mutex<Term<VoidListener>>,
        processor: std::sync::Mutex<Processor>,
        epoch: AtomicU64,
        version: AtomicU64,
        /// Rows dropped off the top so far.
        dropped: AtomicU64,
        /// Output to come between a job's slices, one piece each.
        between: std::sync::Mutex<Vec<Vec<u8>>>,
        slices: AtomicU64,
    }

    impl Terminal {
        fn new(columns: usize, lines: usize, output: &[u8]) -> Arc<Self> {
            let config = Config {
                scrolling_history: 1_000_000,
                ..Config::default()
            };
            let term = Term::new(config, &TermSize::new(columns, lines), VoidListener);
            let terminal = Self {
                term: term.into(),
                processor: Default::default(),
                epoch: AtomicU64::new(0),
                version: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                between: Default::default(),
                slices: AtomicU64::new(0),
            };
            terminal.print(output);
            Arc::new(terminal)
        }

        fn print(&self, output: &[u8]) {
            let mut term = self.term.lock().unwrap();
            self.processor.lock().unwrap().advance(&mut *term, output);
            self.version.fetch_add(1, Ordering::Relaxed);
        }

        /// Trim the scrollback to `max` rows, as the backend does.
        fn trim(&self, max: usize) {
            let mut term = self.term.lock().unwrap();
            let excess = term.grid().history_size() - max;
            term.grid_mut().update_history(max);
            term.grid_mut().update_history(1_000_000);
            self.dropped.fetch_add(excess as u64, Ordering::Relaxed);
            self.version.fetch_add(1, Ordering::Relaxed);
        }

        fn resize(&self, columns: usize, lines: usize) {
            let mut term = self.term.lock().unwrap();
            term.resize(TermSize::new(columns, lines));
            self.epoch.fetch_add(1, Ordering::Relaxed);
            self.version.fetch_add(1, Ordering::Relaxed);
        }

        fn with<R>(&self, run: impl FnOnce(&Term<VoidListener>, &Rows) -> R) -> R {
            let term = self.term.lock().unwrap();
            let top = self.dropped.load(Ordering::Relaxed) as i64;
            let rows = Rows {
                top,
                screen: top + term.grid().history_size() as i64,
                epoch: self.epoch.load(Ordering::Relaxed),
                version: self.version.load(Ordering::Relaxed),
            };
            run(&term, &rows)
        }
    }

    impl Look for Arc<Terminal> {
        fn look(&self, with: &mut dyn FnMut(&mut dyn Scan, Rows)) {
            self.with(|term, rows| with(&mut &*term, *rows));
            self.slices.fetch_add(1, Ordering::Relaxed);
            let more = self.between.lock().unwrap().pop();
            if let Some(output) = more {
                self.print(&output);
            }
        }
    }

    /// Run what's left of a search.
    fn finish(search: &mut TerminalSearch, terminal: &Arc<Terminal>) {
        let job = terminal.with(|_, rows| search.job(rows, Arc::clone(terminal)));
        let Some(mut job) = job else { return };
        while let Some(step) = job.next() {
            terminal.with(|_, rows| search.progress(rows, step));
        }
    }

    fn find(search: &mut TerminalSearch, terminal: &Arc<Terminal>, pattern: &str) -> SearchStats {
        terminal.with(|term, rows| search.search(term, rows, pattern));
        finish(search, terminal);
        terminal.with(|_, rows| search.stats(rows))
    }

    /// The text of the current match's row.
    fn current_text(search: &TerminalSearch, terminal: &Arc<Terminal>) -> String {
        terminal.with(|term, rows| {
            let line = search.current_match(rows).expect("a current match").line;
            let end = Point::new(line, Column(term.columns() - 1));
            term.bounds_to_string(Point::new(line, Column(0)), end)
                .trim()
                .to_string()
        })
    }

    #[test]
    fn counts_matches_across_scrollback_and_tracks_the_current_one() {
        // Five lines on a three-line screen: two scroll into history.
        let terminal = Terminal::new(20, 3, b"foo 1\r\nbar\r\nfoo 2\r\nfoo 3\r\nend");
        let mut search = TerminalSearch::new();
        let stats = find(&mut search, &terminal, "foo");
        assert_eq!(stats.total, 3);
        assert_eq!(
            stats.current, 2,
            "the first match from the viewport's top is foo 2"
        );
        let mut step = |forward: bool| {
            terminal.with(|term, rows| {
                if forward {
                    search.search_next(term, rows);
                } else {
                    search.search_prev(term, rows);
                }
                assert!(
                    search.job(rows, Arc::clone(&terminal)).is_none(),
                    "no recount"
                );
                search.stats(rows).current
            })
        };
        assert_eq!([step(false), step(false), step(false)], [1, 3, 2]);
        assert_eq!([step(true), step(true), step(true)], [3, 1, 2]);
    }

    fn numbered(range: std::ops::Range<usize>) -> Vec<u8> {
        range
            .map(|i| {
                if i % 100 == 0 {
                    format!("needle {i}\r\n")
                } else {
                    format!("line {i}\r\n")
                }
            })
            .collect::<String>()
            .into_bytes()
    }

    #[test]
    fn counts_in_slices_while_output_moves_the_rows() {
        let terminal = Terminal::new(20, 10, &numbered(0..5000));
        *terminal.between.lock().unwrap() = (5..9)
            .rev()
            .map(|i| numbered(i * 1000..(i + 1) * 1000))
            .collect();
        let mut search = TerminalSearch::new();
        let stats = find(&mut search, &terminal, "needle");
        assert!(terminal.slices.load(Ordering::Relaxed) > 10);
        assert_eq!((stats.total, stats.current, stats.capped), (90, 1, false));
        assert_eq!(current_text(&search, &terminal), "needle 0");
        // Its row's text stays current as more scrolls by.
        terminal.print(&numbered(9000..9250));
        assert_eq!(current_text(&search, &terminal), "needle 0");
        // Next is found from there, though there are more to count.
        terminal.with(|term, rows| search.search_next(term, rows));
        assert_eq!(current_text(&search, &terminal), "needle 100");
        finish(&mut search, &terminal);
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!((stats.total, stats.current), (93, 2));
        // Matches that leave the scrollback are no longer counted.
        terminal.trim(4000);
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!(stats.current, 0);
        finish(&mut search, &terminal);
        assert_eq!(terminal.with(|_, rows| search.stats(rows)), {
            let mut fresh = TerminalSearch::new();
            SearchStats {
                current: 0,
                ..find(&mut fresh, &terminal, "needle")
            }
        });
    }

    #[test]
    fn a_resize_between_slices_counts_from_the_start() {
        let terminal = Terminal::new(20, 10, &numbered(0..3000));
        let mut search = TerminalSearch::new();
        terminal.with(|term, rows| search.search(term, rows, "(?-i)needle"));
        let job = terminal.with(|_, rows| search.job(rows, Arc::clone(&terminal)));
        let mut job = job.expect("a job");
        // Half a needle a row.
        terminal.resize(4, 10);
        while let Some(step) = job.next() {
            terminal.with(|_, rows| search.progress(rows, step));
        }
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!((stats.total, stats.current), (30, 1));
        // And one after the count, which stands until the next.
        terminal.resize(20, 10);
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!((stats.total, stats.current), (30, 1));
        finish(&mut search, &terminal);
        assert_eq!(terminal.with(|_, rows| search.stats(rows)).total, 30);
    }

    #[test]
    fn the_current_match_stays_when_the_find_bar_takes_a_row() {
        let terminal = Terminal::new(20, 10, &numbered(0..950));
        terminal.print(b"needle a, needle b\r\nend");
        let mut search = TerminalSearch::new();
        terminal.with(|term, rows| search.search(term, rows, "needle"));
        terminal.with(|term, rows| search.search_next(term, rows));
        let job = terminal.with(|_, rows| search.job(rows, Arc::clone(&terminal)));
        terminal.resize(20, 9);
        let mut job = job.expect("a job");
        while let Some(step) = job.next() {
            terminal.with(|_, rows| search.progress(rows, step));
        }
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!((stats.total, stats.current), (12, 12));
        assert_eq!(current_text(&search, &terminal), "needle a, needle b");
    }

    #[test]
    fn a_first_match_far_away_or_nowhere_is_left_to_the_job() {
        let mut output = numbered(0..5000);
        output.extend_from_slice(b"the only one\r\n");
        output.extend(numbered(1..3000));
        let terminal = Terminal::new(20, 10, &output);
        let mut search = TerminalSearch::new();
        let result = terminal.with(|term, rows| search.search(term, rows, "only"));
        assert_eq!(result.match_row, -1);
        assert!(search.counting());
        // Next waits for it too.
        terminal.with(|term, rows| search.search_next(term, rows));
        finish(&mut search, &terminal);
        assert_eq!(current_text(&search, &terminal), "the only one");
        assert!(!search.counting());

        // Nowhere: known after one look through everything, uncounted.
        terminal.slices.store(0, Ordering::Relaxed);
        assert_eq!(find(&mut search, &terminal, "nowhere").total, 0);
        assert!(!search.counting());
        assert!(terminal.slices.load(Ordering::Relaxed) <= 8000 / SLICE_ROWS as u64 + 1);
        // Until there's output that has it.
        terminal.print(b"nowhere\r\n");
        terminal.with(|term, rows| search.search_next(term, rows));
        finish(&mut search, &terminal);
        assert_eq!(current_text(&search, &terminal), "nowhere");
        let stats = terminal.with(|_, rows| search.stats(rows));
        assert_eq!((stats.total, stats.current), (1, 1));
    }

    #[test]
    fn a_changed_search_stops_the_one_before() {
        let terminal = Terminal::new(20, 10, &numbered(0..3000));
        let mut search = TerminalSearch::new();
        terminal.with(|term, rows| search.search(term, rows, "needle"));
        let mut old = terminal
            .with(|_, rows| search.job(rows, Arc::clone(&terminal)))
            .expect("a job");
        let found = old.next().expect("a first match");
        terminal.with(|term, rows| search.search(term, rows, "line"));
        assert!(old.next().is_none());
        assert!(!terminal.with(|_, rows| search.progress(rows, found)));
        finish(&mut search, &terminal);
        assert_eq!(terminal.with(|_, rows| search.stats(rows)).total, 2970);
    }

    #[test]
    fn counting_stops_at_the_limit() {
        let terminal = Terminal::new(20, 10, &b"aaaa aaaa aaaa aaaa\r\n".repeat(1000));
        let mut search = TerminalSearch::new();
        let stats = find(&mut search, &terminal, "a");
        assert!(stats.capped);
        assert_eq!(stats.total, MATCH_LIMIT);
        assert_eq!(stats.current, 0, "the viewport's is past the limit");
        terminal.with(|term, rows| search.search_prev(term, rows));
        assert_eq!(current_text(&search, &terminal), "aaaa aaaa aaaa aaaa");
    }

    /// The find bar's patterns (see ImpulseKit's TerminalFindQuery): explicit
    /// case flags and ASCII word boundaries.
    #[test]
    fn find_bar_patterns_compile_and_match() {
        let terminal = Terminal::new(30, 3, b"Error error\r\nid idx kid\r\n");
        let mut search = TerminalSearch::new();
        let mut count = |pattern: &str| {
            let stats = find(&mut search, &terminal, pattern);
            assert!(!stats.invalid, "{pattern} should compile");
            stats.total
        };
        assert_eq!(count("(?-i)Error"), 1);
        assert_eq!(count("(?i)Error"), 2);
        assert_eq!(count("(?i)(?-u:\\b)(?:id)(?-u:\\b)"), 1);
        assert_eq!(count("(?i)id"), 3);
    }

    #[test]
    fn a_match_in_the_last_cell_is_found_once() {
        // Fill the screen so the last match ends in the bottom-right cell.
        let terminal = Terminal::new(4, 2, b"ab a\r\nb ab");
        let mut search = TerminalSearch::new();
        let mut count = |pattern: &str| {
            let total = find(&mut search, &terminal, pattern).total;
            (
                total,
                terminal.with(|term, _| search.visible_matches(term, term.screen_lines()).len()),
            )
        };
        assert_eq!(count("b"), (3, 3));
        assert_eq!(count("ab"), (2, 2));
        // Matches everything: one range per cell at most.
        assert_eq!(count(".").1, 8);
    }

    #[test]
    fn invalid_patterns_are_reported() {
        let terminal = Terminal::new(20, 3, b"text");
        let mut search = TerminalSearch::new();
        let stats = find(&mut search, &terminal, "(unclosed");
        assert!(stats.invalid && !search.counting());
        assert_eq!(stats.total, 0);
        let stats = find(&mut search, &terminal, "text");
        assert!(!stats.invalid);
        assert_eq!(stats.total, 1);
    }
}
