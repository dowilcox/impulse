//! Project search by file name and by contents (the original Rust's
//! `search.rs`, as the Swift `FileSearch` ported it). The walk is a plain
//! depth-first one that asks libgit2's ignore engine about each path: the
//! semantics git itself uses (nested .gitignore files, negations, global
//! excludes, info/exclude). Outside a git repository nothing is ignored (the
//! original `ignore` crate honored stray .gitignore files even there; that is
//! the one intended difference, kept from the Swift).
//!
//! Hidden entries, symbolic links, other filesystems and anything deeper than
//! `MAX_DEPTH` are skipped, as are files over 1 MB or with a NUL byte in the
//! first 8 KB when searching contents. Columns count characters.
//!
//! One thread walks and several read and search, as opening the files is
//! most of the work; what's found comes in the walk's order all the same. A
//! search nobody waits for any more is stopped (`Stop`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use git2::{Repository, RepositoryOpenFlags};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

const MAX_DEPTH: usize = 15;
const MAX_CONTENT_FILE_SIZE: u64 = 1_048_576;
const BINARY_SNIFF_BYTES: usize = 8192;
const MAX_LINE_CONTENT_CHARS: usize = 500;

/// The original Rust's `SearchResult`, keys and all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_end: Option<u32>,
    /// "file" or "content".
    pub match_type: String,
}

/// Files whose name contains `query`, ignoring case.
pub fn search_filenames(root: &str, query: &str, limit: usize) -> Vec<SearchResult> {
    let query = query.to_lowercase();
    let mut results = Vec::new();
    walk(root, &mut |path, name, is_directory| {
        if results.len() >= limit {
            return false;
        }
        if !is_directory && name.to_lowercase().contains(&query) {
            results.push(SearchResult {
                path: path.into(),
                name: name.into(),
                line_number: None,
                line_content: None,
                column_start: None,
                column_end: None,
                match_type: "file".into(),
            });
        }
        true
    });
    results
}

/// Stops a search from another thread, between two files. `StopOnDrop` does
/// when it goes, with whatever was waiting for the results.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Stops its search when dropped.
#[derive(Debug, Default)]
pub struct StopOnDrop(pub Stop);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Options for project content search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
}

/// Split a comma-separated glob input string into trimmed, non-empty patterns,
/// keeping commas inside `{a,b}` brace groups intact.
pub fn parse_globs(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let part = input[start..idx].trim();
                if !part.is_empty() {
                    out.push(part.to_string());
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn short_regex_error(err: &regex::Error) -> String {
    let text = err.to_string();
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or(text)
}

fn compile_search_regex(query: &str, options: &SearchOptions) -> Result<Regex, String> {
    let pattern = if options.regex {
        if options.whole_word {
            format!(r"\b(?:{query})\b")
        } else {
            query.to_string()
        }
    } else {
        let escaped = regex::escape(query);
        if options.whole_word {
            let prefix = if query.chars().next().is_some_and(is_word_char) {
                r"\b"
            } else {
                ""
            };
            let suffix = if query.chars().next_back().is_some_and(is_word_char) {
                r"\b"
            } else {
                ""
            };
            format!("{prefix}{escaped}{suffix}")
        } else {
            escaped
        }
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|e| short_regex_error(&e))
}

/// Validate `query` against `options` (for immediate inline feedback on invalid regexes).
pub fn validate_search(query: &str, options: &SearchOptions) -> Result<(), String> {
    if query.is_empty() {
        return Ok(());
    }
    if options.regex || options.whole_word {
        compile_search_regex(query, options).map(|_| ())
    } else {
        Ok(())
    }
}

struct CompiledGlob {
    regex: Regex,
    match_basename: bool,
}

impl CompiledGlob {
    fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().replace('\\', "/");
        let trimmed = trimmed.trim_start_matches("./").trim_start_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let dir_only = trimmed.ends_with('/');
        let normalized = if dir_only {
            format!("{trimmed}**")
        } else {
            trimmed.to_string()
        };
        let match_basename = !normalized.contains('/');
        let regex = glob_to_regex(&normalized).ok()?;
        Some(CompiledGlob {
            regex,
            match_basename,
        })
    }

    fn matches(&self, rel_path: &str, name: &str) -> bool {
        if self.match_basename {
            self.regex.is_match(name)
        } else {
            self.regex.is_match(rel_path)
        }
    }
}

fn glob_to_regex(pattern: &str) -> Result<Regex, regex::Error> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() * 2 + 2);
    out.push('^');
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // `**/` matches zero or more leading directories.
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        out.push_str("(?:.+/)?");
                        i += 3;
                    } else {
                        out.push_str(".*");
                        i += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            '[' => {
                if let Some(close) = chars[i + 1..].iter().position(|&c| c == ']') {
                    out.push('[');
                    let mut j = i + 1;
                    if j < i + 1 + close && chars[j] == '!' {
                        out.push('^');
                        j += 1;
                    }
                    while j < i + 1 + close {
                        out.push(chars[j]);
                        j += 1;
                    }
                    out.push(']');
                    i = i + 1 + close + 1;
                } else {
                    out.push_str(r"\[");
                    i += 1;
                }
            }
            '{' => {
                if let Some(close) = chars[i + 1..].iter().position(|&c| c == '}') {
                    let inner: String = chars[i + 1..i + 1 + close].iter().collect();
                    let parts: Vec<String> = inner
                        .split(',')
                        .map(|part| regex::escape(part.trim()))
                        .collect();
                    out.push_str("(?:");
                    out.push_str(&parts.join("|"));
                    out.push(')');
                    i = i + 1 + close + 1;
                } else {
                    out.push_str(r"\{");
                    i += 1;
                }
            }
            c if ".+()|^$\\}".contains(c) => {
                out.push('\\');
                out.push(c);
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.push('$');
    Regex::new(&out)
}

struct GlobFilter {
    include: Vec<CompiledGlob>,
    exclude: Vec<CompiledGlob>,
    root_prefix: String,
}

impl GlobFilter {
    fn new(root: &str, include_globs: &[String], exclude_globs: &[String]) -> Self {
        let canonical = crate::raw::canonical_path(root).unwrap_or_else(|| root.to_string());
        let trimmed = crate::raw::trim_trailing_slash(&canonical);
        let root_prefix = format!("{trimmed}/");
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        for pat in include_globs {
            let trimmed = pat.trim();
            if let Some(neg) = trimmed.strip_prefix('!') {
                if let Some(g) = CompiledGlob::new(neg) {
                    exclude.push(g);
                }
            } else if let Some(g) = CompiledGlob::new(trimmed) {
                include.push(g);
            }
        }
        for pat in exclude_globs {
            let trimmed = pat.trim();
            let trimmed = trimmed.strip_prefix('!').unwrap_or(trimmed);
            if let Some(g) = CompiledGlob::new(trimmed) {
                exclude.push(g);
            }
        }
        GlobFilter {
            include,
            exclude,
            root_prefix,
        }
    }

    fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    fn matches(&self, full_path: &str, name: &str) -> bool {
        if self.is_empty() {
            return true;
        }
        let rel = full_path
            .strip_prefix(&self.root_prefix)
            .unwrap_or(full_path);
        if self.exclude.iter().any(|g| g.matches(rel, name)) {
            return false;
        }
        if !self.include.is_empty() && !self.include.iter().any(|g| g.matches(rel, name)) {
            return false;
        }
        true
    }
}

/// What to look for in a file's contents.
enum Needle {
    Literal {
        /// The query, lowercased unless case counts.
        text: String,
        case_sensitive: bool,
        /// The query's length in characters.
        length: usize,
        finder: Box<memchr::memmem::Finder<'static>>,
    },
    Regex(Regex),
}

impl Needle {
    fn compile(query: &str, options: &SearchOptions) -> Result<Self, String> {
        if options.regex || options.whole_word {
            Ok(Needle::Regex(compile_search_regex(query, options)?))
        } else {
            let text = if options.case_sensitive {
                query.to_string()
            } else {
                query.to_lowercase()
            };
            Ok(Needle::Literal {
                finder: Box::new(memchr::memmem::Finder::new(text.as_bytes()).into_owned()),
                length: query.chars().count(),
                case_sensitive: options.case_sensitive,
                text,
            })
        }
    }

    /// Whether a line of `data` can hold the query, looking at the file as
    /// a whole. Most files don't, and end here; a yes is settled line by
    /// line. Ignoring case, only plain ASCII can be told this way: other
    /// characters can become ASCII in lowercase (the Kelvin sign is a `k`).
    fn may_be_in(&self, data: &[u8], copy: &mut Vec<u8>) -> bool {
        match self {
            Needle::Literal {
                case_sensitive,
                finder,
                ..
            } => {
                if *case_sensitive {
                    return finder.find(data).is_some();
                }
                if !data.is_ascii() {
                    return true;
                }
                copy.clear();
                copy.extend_from_slice(data);
                copy.make_ascii_lowercase();
                finder.find(copy).is_some()
            }
            Needle::Regex(_) => true,
        }
    }

    /// Adds the matches in `line` to `found`, until it holds `limit`.
    fn search_line(
        &self,
        line: &str,
        number: u32,
        path: &str,
        name: &str,
        limit: usize,
        found: &mut Vec<SearchResult>,
    ) {
        let mut content: Option<String> = None;
        match self {
            Needle::Literal {
                text,
                case_sensitive,
                length,
                ..
            } => {
                let lowered;
                let haystack = if *case_sensitive {
                    line
                } else {
                    lowered = line.to_lowercase();
                    &lowered
                };
                let mut search_from = 0;
                let mut previous_byte = 0;
                let mut previous_column = 0;
                while found.len() < limit {
                    let Some(at) = haystack[search_from..].find(text) else {
                        break;
                    };
                    let start = search_from + at;
                    // Character offsets, counted on from the previous match.
                    let column = previous_column + haystack[previous_byte..start].chars().count();
                    previous_byte = start;
                    previous_column = column;
                    let text_line = content
                        .get_or_insert_with(|| line.chars().take(MAX_LINE_CONTENT_CHARS).collect())
                        .clone();
                    found.push(SearchResult {
                        path: path.into(),
                        name: name.into(),
                        line_number: Some(number),
                        line_content: Some(text_line),
                        column_start: Some(column as u32),
                        column_end: Some((column + *length) as u32),
                        match_type: "content".into(),
                    });
                    search_from = start + text.len();
                }
            }
            Needle::Regex(re) => {
                let mut search_from = 0;
                let mut previous_byte = 0;
                let mut previous_column = 0;
                while found.len() < limit && search_from <= line.len() {
                    let Some(m) = re.find_at(line, search_from) else {
                        break;
                    };
                    if m.start() == m.end() {
                        // Skip zero-length matches and advance by one UTF-8 char.
                        if let Some(ch) = line[m.end()..].chars().next() {
                            search_from = m.end() + ch.len_utf8();
                            continue;
                        } else {
                            break;
                        }
                    }
                    let start = m.start();
                    let end = m.end();
                    let col_start = previous_column + line[previous_byte..start].chars().count();
                    let match_chars = line[start..end].chars().count();
                    previous_byte = end;
                    previous_column = col_start + match_chars;
                    let text_line = content
                        .get_or_insert_with(|| line.chars().take(MAX_LINE_CONTENT_CHARS).collect())
                        .clone();
                    found.push(SearchResult {
                        path: path.into(),
                        name: name.into(),
                        line_number: Some(number),
                        line_content: Some(text_line),
                        column_start: Some(col_start as u32),
                        column_end: Some((col_start + match_chars) as u32),
                        match_type: "content".into(),
                    });
                    search_from = end;
                }
            }
        }
    }

    /// The matches in the file at `path`, at most `limit`. None when it's
    /// too large, unreadable, binary or not a regular file (a FIFO would
    /// block the read forever; it's opened without waiting and looked at
    /// before anything is read). Lines that aren't UTF-8 are skipped, as
    /// `BufRead::lines` skipped them.
    fn search_file(
        &self,
        path: &str,
        name: &str,
        limit: usize,
        copy: &mut Vec<u8>,
    ) -> Vec<SearchResult> {
        let mut found = Vec::new();
        let Some(data) = crate::raw::read_git_file(Path::new(path), MAX_CONTENT_FILE_SIZE) else {
            return found;
        };
        if data[..data.len().min(BINARY_SNIFF_BYTES)].contains(&0) || !self.may_be_in(&data, copy) {
            return found;
        }
        for (index, line) in data.split(|&b| b == b'\n').enumerate() {
            if found.len() >= limit {
                break;
            }
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Ok(line) = std::str::from_utf8(line) {
                self.search_line(line, index as u32 + 1, path, name, limit, &mut found);
            }
        }
        found
    }
}

/// Files searched by one thread at a time: enough that handing them out
/// costs nothing beside opening them.
const FILES_PER_BATCH: usize = 16;

/// Run `search` on every file `walk` finds under `root`, on several threads,
/// and hand what it returns for each batch of files to `found` in the walk's
/// order, on this thread. Ends early once `found` returns false or `stop`
/// says so.
fn search_files<T: Send>(
    root: &str,
    stop: &Stop,
    search: impl Fn(&str, &str, &mut Vec<u8>) -> Vec<T> + Sync,
    mut found: impl FnMut(Vec<T>) -> bool,
) {
    type Batch = (usize, Vec<(String, String)>);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    // Set when enough was found; `stop` is the caller's.
    let enough = AtomicBool::new(false);
    let done = || enough.load(Ordering::Relaxed) || stop.is_stopped();
    // Short, so a search with its results in the first files doesn't walk
    // far past them.
    let (batches, queue) = mpsc::sync_channel::<Batch>(threads * 2);
    let queue = Mutex::new(queue);
    let (answers, answered) = mpsc::channel::<(usize, Vec<T>)>();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (queue, answers, search, done) = (&queue, answers.clone(), &search, &done);
            scope.spawn(move || {
                let mut copy = Vec::new();
                loop {
                    // Until the walk is over, also when done: it may be
                    // waiting for room in the queue.
                    let batch = queue.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((index, files)) = batch else {
                        break;
                    };
                    let mut all = Vec::new();
                    for (path, name) in files {
                        if done() {
                            break;
                        }
                        all.append(&mut search(&path, &name, &mut copy));
                    }
                    let _ = answers.send((index, all));
                }
            });
        }
        drop(answers);
        let done = &done;
        scope.spawn(move || {
            let (mut index, mut files) = (0, Vec::with_capacity(FILES_PER_BATCH));
            walk(root, &mut |path, name, is_directory| {
                if !is_directory {
                    files.push((path.to_string(), name.to_string()));
                    if files.len() == FILES_PER_BATCH {
                        let full =
                            std::mem::replace(&mut files, Vec::with_capacity(FILES_PER_BATCH));
                        let _ = batches.send((index, full));
                        index += 1;
                    }
                }
                !done()
            });
            if !files.is_empty() {
                let _ = batches.send((index, files));
            }
        });
        // Batches finish in any order; each waits for the ones before it.
        let mut waiting: BTreeMap<usize, Vec<T>> = BTreeMap::new();
        let mut next = 0;
        for (index, answer) in answered {
            waiting.insert(index, answer);
            while let Some(answer) = waiting.remove(&next) {
                next += 1;
                if !answer.is_empty() && !done() && !found(answer) {
                    enough.store(true, Ordering::Relaxed);
                }
            }
        }
    });
}

/// Lines containing `query`, one result per match: the first `limit` in the
/// walk's order.
pub fn search_contents(
    root: &str,
    query: &str,
    limit: usize,
    case_sensitive: bool,
) -> Vec<SearchResult> {
    let options = SearchOptions {
        case_sensitive,
        ..Default::default()
    };
    search_contents_with_options(root, query, limit, &options).unwrap_or_default()
}

/// `search_contents` with full `SearchOptions` (case, whole word, regex, include/exclude globs).
pub fn search_contents_with_options(
    root: &str,
    query: &str,
    limit: usize,
    options: &SearchOptions,
) -> Result<Vec<SearchResult>, String> {
    let mut results = Vec::new();
    search_contents_until_with_options(
        root,
        query,
        limit,
        options,
        &Stop::default(),
        &mut |mut found| results.append(&mut found),
    )?;
    Ok(results)
}

/// `search_contents`, its results handed to `found` as they come (in the
/// same order) until `stop` ends it.
pub fn search_contents_until(
    root: &str,
    query: &str,
    limit: usize,
    case_sensitive: bool,
    stop: &Stop,
    found: &mut dyn FnMut(Vec<SearchResult>),
) {
    let options = SearchOptions {
        case_sensitive,
        ..Default::default()
    };
    let _ = search_contents_until_with_options(root, query, limit, &options, stop, found);
}

/// `search_contents_until` with full `SearchOptions`.
pub fn search_contents_until_with_options(
    root: &str,
    query: &str,
    limit: usize,
    options: &SearchOptions,
    stop: &Stop,
    found: &mut dyn FnMut(Vec<SearchResult>),
) -> Result<(), String> {
    if query.is_empty() || limit == 0 {
        return Ok(());
    }
    let needle = Needle::compile(query, options)?;
    let filter = GlobFilter::new(root, &options.include_globs, &options.exclude_globs);
    let mut left = limit;
    search_files(
        root,
        stop,
        |path, name, copy| {
            if !filter.matches(path, name) {
                return Vec::new();
            }
            needle.search_file(path, name, limit, copy)
        },
        |mut results| {
            results.truncate(left);
            left -= results.len();
            found(results);
            left > 0
        },
    );
    Ok(())
}

/// Every file `search_contents` would report at least one match in, with no
/// limit (for replacing across the project, where the result list's cap
/// would leave files out).
pub fn files_containing(root: &str, query: &str, case_sensitive: bool) -> Vec<String> {
    let options = SearchOptions {
        case_sensitive,
        ..Default::default()
    };
    files_containing_with_options(root, query, &options).unwrap_or_default()
}

/// `files_containing` with full `SearchOptions`.
pub fn files_containing_with_options(
    root: &str,
    query: &str,
    options: &SearchOptions,
) -> Result<Vec<String>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let needle = Needle::compile(query, options)?;
    let filter = GlobFilter::new(root, &options.include_globs, &options.exclude_globs);
    let mut paths = Vec::new();
    search_files(
        root,
        &Stop::default(),
        |path, name, copy| {
            if !filter.matches(path, name) {
                return Vec::new();
            }
            needle
                .search_file(path, name, 1, copy)
                .into_iter()
                .map(|result| result.path)
                .collect()
        },
        |mut found| {
            paths.append(&mut found);
            true
        },
    );
    Ok(paths)
}

/// Depth-first walk of `root`, in name order, skipping hidden entries,
/// symbolic links, other filesystems, ignored paths (inside a repository)
/// and anything deeper than `MAX_DEPTH`. `visit` gets the path, the name and
/// whether it's a folder, and returns false to stop the walk.
pub(crate) fn walk(root: &str, visit: &mut dyn FnMut(&str, &str, bool) -> bool) {
    // Canonical once (realpath), so every path below matches libgit2's
    // canonical working directory; symlinked folders are never entered, so
    // children stay canonical.
    let root = crate::raw::canonical_path(root).unwrap_or_else(|| root.to_string());
    let Ok(meta) = std::fs::metadata(&root) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let ignore = IgnoreChecker::new(&root);
    let device = device_of(&meta);
    let mut stopped = false;
    descend(Path::new(&root), 0, device, &ignore, visit, &mut stopped);
}

fn descend(
    dir: &Path,
    depth: usize,
    device: Option<u64>,
    ignore: &IgnoreChecker,
    visit: &mut dyn FnMut(&str, &str, bool) -> bool,
    stopped: &mut bool,
) {
    if *stopped || depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Names that aren't UTF-8 are passed over. The folder says what each
    // entry is, so only folders are looked at on disk (for their device).
    let mut names: Vec<(String, std::fs::FileType)> = entries
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.file_type().ok()?)))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, kind) in names {
        if *stopped {
            return;
        }
        // Symlinks, and anything that's neither a folder nor a file (a
        // FIFO, a socket, a device), are passed over.
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let is_directory = kind.is_dir();
        let path = dir.join(&name);
        if is_directory && device.is_some() {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || device_of(&meta) != device {
                continue;
            }
        }
        let path = path.to_string_lossy().into_owned();
        if ignore.is_ignored(&path, is_directory) {
            continue;
        }
        if !visit(&path, &name, is_directory) {
            *stopped = true;
            return;
        }
        if is_directory {
            descend(Path::new(&path), depth + 1, device, ignore, visit, stopped);
        }
    }
}

#[cfg(unix)]
fn device_of(meta: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

#[cfg(not(unix))]
fn device_of(_meta: &std::fs::Metadata) -> Option<u64> {
    None
}

/// libgit2's ignore engine for a search root; outside a repository nothing
/// is ignored.
struct IgnoreChecker {
    repo: Option<(Repository, String)>,
}

impl IgnoreChecker {
    fn new(root: &str) -> Self {
        let repo = Repository::open_ext(
            root,
            RepositoryOpenFlags::empty(),
            std::iter::empty::<&str>(),
        )
        .ok()
        .and_then(|repo| {
            let workdir = crate::raw::trim_trailing_slash(&repo.workdir()?.to_string_lossy());
            Some((repo, workdir))
        });
        IgnoreChecker { repo }
    }

    /// `path` must be canonical (derived from the canonical walk root).
    fn is_ignored(&self, path: &str, is_directory: bool) -> bool {
        let Some((repo, workdir)) = &self.repo else {
            return false;
        };
        let Some(rel) = path.strip_prefix(&format!("{workdir}/")) else {
            return false;
        };
        // libgit2 matches folder patterns (`build/`) only for a path marked
        // as a folder.
        let rel = if is_directory {
            format!("{rel}/")
        } else {
            rel.to_string()
        };
        repo.is_path_ignored(rel).unwrap_or(false)
    }
}
