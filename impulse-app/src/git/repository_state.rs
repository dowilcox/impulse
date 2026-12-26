//! The live state of one repository (the Swift `GitRepositoryState` and
//! `GitRepositoryStore`): its snapshot (branch, upstream, ahead and behind,
//! the operation in progress, staged, unstaged, untracked and conflicted
//! files) and the file tree's status letters, re-read off the main thread
//! whenever `impulse_git::RepoWatcher` sees the working tree, the index or a
//! ref change, and after every git action Impulse runs. One state per
//! repository root, shared by every window that shows it.
//!
//! One refresh runs at a time, with one more after it when something changed
//! meanwhile. Changes that keep coming (a build, an agent writing files) are
//! read at most a third of the time (`Pace`); what Impulse itself did is
//! read at once.
//!
//! The snapshot and the letters are read together (`RepoReader`), through
//! libgit2, which never runs a program the repository's configuration names
//! (no fsmonitor hook, filter or merge driver), so it's safe in folders that
//! aren't trusted. The git CLI reads Impulse makes on its own (`read_git`)
//! run with `cli::restricted_environment` there.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task, WeakEntity};
use impulse_git::cli::{self, RunOptions};
use impulse_git::operation_abort;
use impulse_git::operations::{self, GitResult, OperationError};
use impulse_git::safety::{self, SafetySnapshot};
use impulse_git::watcher::Change;
use impulse_git::{RepoReader, RepoSnapshot, RepoStatus, RepoWatcher};
use impulse_kit::git::task_registry;

/// The file tree's status letters: folder path, then name, then letter
/// (`impulse_git::all_statuses`).
pub type StatusMap = HashMap<String, HashMap<String, String>>;

/// How long a watcher that failed to start waits before a refresh tries
/// again: each try walks the whole tree.
const WATCH_RETRY: Duration = Duration::from_secs(60);

/// The snapshots the open repositories were last read with, by canonical
/// root, for work off the main thread that would read the same working trees
/// again (`held_snapshot`).
static HELD: Mutex<BTreeMap<String, Arc<RepoSnapshot>>> = Mutex::new(BTreeMap::new());

/// The snapshot an open workspace holds of the repository at `root` (a
/// canonical path), while its files are watched: as it was when changes were
/// last read, moments ago while files are changing. `None` where nothing
/// watches the folder.
pub(crate) fn held_snapshot(root: &str) -> Option<Arc<RepoSnapshot>> {
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.get(root).cloned()
}

/// Has `held_snapshot` give out `snapshot` for `root`, as an open workspace
/// would.
#[cfg(test)]
pub(crate) fn hold_in_test(root: &str, snapshot: RepoSnapshot) {
    HELD.lock()
        .unwrap()
        .insert(root.to_string(), Arc::new(snapshot));
}

pub enum RepositoryEvent {
    /// HEAD moved (a commit, pull, merge or checkout, from Impulse or a
    /// terminal) while no operation was in progress, from one commit to
    /// another.
    HeadMoved { from: String, to: String },
    /// The watcher saw files or git's own state change (a refresh
    /// follows), with what changed. Sent even when the refresh finds nothing
    /// new, as a file's content can change without its status, and a tag or
    /// a remote branch can move without the snapshot changing.
    FilesChanged(Change),
}

pub struct RepositoryState {
    pub root: String,
    pub snapshot: Option<RepoSnapshot>,
    pub statuses: StatusMap,
    /// A refresh has finished at least once.
    pub loaded: bool,
    /// A long-running operation ("Pushing…") and its latest progress line.
    pub activity: Option<String>,
    pub activity_detail: Option<String>,
    /// Whether the folder is trusted, as the window last said.
    pub trusted: bool,
    /// Counts the refreshes that changed something (not progress lines).
    pub generation: u64,
    /// Reads the repository, and keeps it open for the next refresh.
    reader: Arc<Mutex<RepoReader>>,
    pace: Pace,
    refresh_in_flight: bool,
    refresh_queued: Option<Queued>,
    /// A refresh due once the last one's cost allows it.
    paced: Option<Task<()>>,
    /// Told when the next refresh to start is done.
    waiting: Vec<oneshot::Sender<()>>,
    watcher: Option<RepoWatcher>,
    _watching: Option<Task<()>>,
    /// Its place in `HELD`, once it has one.
    held: Option<String>,
    /// When the watcher last failed to start (too many folders for the
    /// system's inotify watches): a refresh after `WATCH_RETRY` tries again.
    watch_failed: Option<Instant>,
    /// Operations run one at a time, as on the Swift app's serial queue.
    lock: Arc<Mutex<()>>,
    /// When the background fetch last started (`git_auto_fetch_minutes`).
    last_fetch: Option<Instant>,
    quiet_fetch_in_flight: bool,
}

/// How the refresh after the one in progress starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Queued {
    /// When `Pace` lets it: files changed.
    Paced,
    /// At once: Impulse did something, and shows what came of it.
    AtOnce,
}

/// Keeps reads that follow changes on disk from running back to back: after
/// one, the next waits about twice as long as that one took, so changes that
/// keep coming cost at most a third of a core. A change after a quiet spell
/// is read at once.
#[derive(Default)]
pub struct Pace {
    last: Option<(Instant, Duration)>,
}

/// The longest a change waits to be read.
const LONGEST_PAUSE: Duration = Duration::from_secs(10);

impl Pace {
    /// A read that took `cost` is over.
    pub fn finished(&mut self, cost: Duration) {
        self.last = Some((Instant::now(), cost));
    }

    /// How long the next read waits.
    pub fn wait(&self) -> Duration {
        let Some((finished, cost)) = self.last else {
            return Duration::ZERO;
        };
        (cost * 2)
            .min(LONGEST_PAUSE)
            .saturating_sub(finished.elapsed())
    }
}

impl RepositoryEvent {
    /// Whether what History shows (the commits and the branch and tag chips
    /// on them) may have changed: a ref moved (a tag, a branch, a fetch, from
    /// Impulse or a terminal) or an operation started or ended. Such a change
    /// needn't change the snapshot, so `generation` can't tell.
    pub fn moves_refs(&self) -> bool {
        match self {
            RepositoryEvent::HeadMoved { .. } => true,
            RepositoryEvent::FilesChanged(change) => {
                change.contains(Change::REFS) || change.contains(Change::OPERATION)
            }
        }
    }
}

impl EventEmitter<RepositoryEvent> for RepositoryState {}

impl RepositoryState {
    fn new(root: String, cx: &mut Context<Self>) -> Self {
        let mut state = RepositoryState {
            reader: Arc::new(Mutex::new(RepoReader::new(&root))),
            root,
            snapshot: None,
            statuses: HashMap::new(),
            loaded: false,
            activity: None,
            activity_detail: None,
            trusted: false,
            generation: 0,
            pace: Pace::default(),
            refresh_in_flight: false,
            refresh_queued: None,
            paced: None,
            waiting: Vec::new(),
            watcher: None,
            _watching: None,
            held: None,
            watch_failed: None,
            lock: Arc::new(Mutex::new(())),
            last_fetch: None,
            quiet_fetch_in_flight: false,
        };
        state.refresh(cx);
        state
    }

    /// Read the snapshot again, at once or right after the refresh in
    /// progress (never on the main thread).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refresh_in_flight {
            self.refresh_queued = Some(Queued::AtOnce);
            return;
        }
        self.refresh_in_flight = true;
        self.paced = None;
        // Those waiting see this refresh: it starts after they asked.
        let waiting = std::mem::take(&mut self.waiting);
        let root = self.root.clone();
        let trusted = self.trusted;
        let lock = self.lock.clone();
        let reader = self.reader.clone();
        // A read that began before the watcher did can have missed a change
        // nothing will tell of: it isn't passed on to others.
        let watched = self.watcher.is_some();
        cx.spawn(async move |this, cx| {
            let (status, held, cost) = cx
                .background_spawn(async move {
                    // Never in the middle of an operation, which would read
                    // its half-done state (the Swift app's serial queue).
                    let _turn = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let started = Instant::now();
                    let status = reader.lock().unwrap_or_else(|e| e.into_inner()).read();
                    let cost = started.elapsed();
                    // A merge, cherry-pick or revert just started (an agent's,
                    // say): note the work from before it, so Abort can put
                    // exactly that back. Only in a trusted folder: recording
                    // runs git, which can run programs the repository's
                    // configuration names.
                    let operation = status.snapshot.as_ref().and_then(|s| s.operation.as_ref());
                    if trusted && operation.is_some_and(operation_abort::applies) {
                        operation_abort::record_start_if_needed(
                            &root,
                            operation_abort::DEFAULT_RECORD_AGE,
                        );
                    }
                    let held = status
                        .snapshot
                        .as_ref()
                        .filter(|_| watched)
                        .map(|s| (task_registry::canonical(&root), Arc::new(s.clone())));
                    (status, held, cost)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.pace.finished(cost);
                this.hold(held);
                this.refreshed(status, waiting, cx)
            });
        })
        .detach();
    }

    /// Has `HELD` give out `snapshot` (with the canonical root), or nothing.
    fn hold(&mut self, snapshot: Option<(String, Arc<RepoSnapshot>)>) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(root) = self.held.take() {
            held.remove(&root);
        }
        if let Some((root, snapshot)) = snapshot {
            held.insert(root.clone(), snapshot);
            self.held = Some(root);
        }
    }

    /// Files changed on disk: read the snapshot again, when `Pace` lets it.
    fn refresh_paced(&mut self, cx: &mut Context<Self>) {
        if self.refresh_in_flight {
            self.refresh_queued.get_or_insert(Queued::Paced);
            return;
        }
        if self.paced.is_some() {
            return;
        }
        let wait = self.pace.wait();
        if wait.is_zero() {
            return self.refresh(cx);
        }
        self.paced = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        }));
    }

    fn refreshed(
        &mut self,
        status: RepoStatus,
        waiting: Vec<oneshot::Sender<()>>,
        cx: &mut Context<Self>,
    ) {
        let RepoStatus { snapshot, statuses } = status;
        self.refresh_in_flight = false;
        // Only a real change tells observers (editors read the index on each).
        let changed = !self.loaded || snapshot != self.snapshot || statuses != self.statuses;
        self.loaded = true;
        if snapshot != self.snapshot {
            let moved = match (&self.snapshot, &snapshot) {
                (Some(before), Some(after)) if after.operation.is_none() => {
                    match (&before.head_oid, &after.head_oid) {
                        (Some(from), Some(to)) if from != to => Some((from.clone(), to.clone())),
                        _ => None,
                    }
                }
                _ => None,
            };
            self.snapshot = snapshot;
            if let Some((from, to)) = moved {
                cx.emit(RepositoryEvent::HeadMoved { from, to });
            }
        }
        self.statuses = statuses;
        self.start_watching(cx);
        match self.refresh_queued.take() {
            Some(Queued::AtOnce) => self.refresh(cx),
            Some(Queued::Paced) => self.refresh_paced(cx),
            None => {}
        }
        for waiter in waiting {
            let _ = waiter.send(());
        }
        if changed {
            self.generation += 1;
            cx.notify();
        }
    }

    /// Resolves once a refresh that started after this call is done.
    pub fn next_refresh(&mut self, cx: &mut Context<Self>) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        self.waiting.push(sender);
        // A refresh already running may have read the repository before
        // the change this waits for, so one more follows it.
        self.refresh(cx);
        receiver
    }

    fn start_watching(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let retry = self
            .watch_failed
            .is_some_and(|failed| failed.elapsed() >= WATCH_RETRY);
        if self._watching.is_some() && !retry {
            return;
        }
        self.watch_failed = None;
        let (sender, receiver) = async_channel::unbounded();
        let mut watcher = RepoWatcher::new(
            &snapshot.root,
            &snapshot.git_dir,
            &snapshot.common_dir,
            Duration::from_millis(250),
            move |change| {
                let _ = sender.try_send(change);
            },
        );
        let root = self.root.clone();
        self._watching = Some(cx.spawn(async move |this, cx| {
            // Off the main thread: on Linux starting walks the whole working
            // tree, a watch per folder (ignored build output too), and takes
            // seconds in a large one, a frozen window at launch otherwise.
            let started = cx
                .background_spawn(async move { watcher.start().map(|()| watcher) })
                .await;
            let watcher = match started {
                Ok(watcher) => watcher,
                Err(error) => {
                    log::warn!("couldn't watch {root}: {error}");
                    let _ = this.update(cx, |this, _| this.watch_failed = Some(Instant::now()));
                    return;
                }
            };
            if this
                .update(cx, |this, _| this.watcher = Some(watcher))
                .is_err()
            {
                return;
            }
            while let Ok(change) = receiver.recv().await {
                let changed = this.update(cx, |this, cx| {
                    cx.emit(RepositoryEvent::FilesChanged(change));
                    this.refresh_paced(cx)
                });
                if changed.is_err() {
                    break;
                }
            }
        }));
    }

    /// A fetch the user asked for: the background fetch waits its full
    /// interval again.
    pub fn fetched(&mut self) {
        self.last_fetch = Some(Instant::now());
    }

    /// Run a git operation off the main thread (one at a time per
    /// repository), with a safety snapshot first when `snapshot_reason` is
    /// given, then refresh. With `require_snapshot` the operation doesn't
    /// run at all when the snapshot can't be made: it throws work away, and
    /// the promised Undo would be missing. `label` shows in the Changes
    /// panel's activity bar, with git's progress lines under it. The task
    /// resolves after the refresh, so the snapshot is current.
    pub fn run<T: Send + 'static>(
        &mut self,
        label: Option<String>,
        snapshot_reason: Option<String>,
        require_snapshot: bool,
        operation: impl FnOnce(&str, &mut dyn FnMut(&str)) -> GitResult<T> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<(GitResult<T>, Option<SafetySnapshot>)> {
        let labelled = label.is_some();
        if let Some(label) = label {
            self.activity = Some(label);
            self.activity_detail = None;
            cx.notify();
        }
        let root = self.root.clone();
        let lock = self.lock.clone();
        let (lines, progress) = async_channel::unbounded::<String>();
        cx.spawn(async move |this, cx| {
            // git's progress lines, as they arrive.
            let listener = {
                let this = this.clone();
                cx.spawn(async move |cx| {
                    while let Ok(line) = progress.recv().await {
                        let _ = this.update(cx, |this, cx| {
                            if this.activity.is_some() {
                                this.activity_detail = Some(line);
                                cx.notify();
                            }
                        });
                    }
                })
            };
            let outcome = cx
                .background_spawn(async move {
                    let _turn = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let mut safety_snapshot = None;
                    let mut failure = None;
                    if let Some(reason) = snapshot_reason {
                        match safety::create(&reason, &root, safety::OPLOG_PREFIX) {
                            Ok(created) => safety_snapshot = Some(created),
                            Err(error) => failure = Some(error),
                        }
                    }
                    let result = match failure {
                        Some(error) if require_snapshot => Err(OperationError::Invalid(format!(
                            "Nothing was changed: Impulse couldn't save a safety snapshot to undo \
                             it with. {}",
                            error.message()
                        ))),
                        _ => {
                            let mut report = |line: &str| {
                                let _ = lines.try_send(line.to_string());
                            };
                            operation(&root, &mut report)
                        }
                    };
                    drop(lines);
                    // Older than two weeks, or beyond the newest 200, go
                    // (a write the user asked for: their own hooks run).
                    if safety_snapshot.is_some() {
                        safety::prune(
                            &root,
                            safety::OPLOG_PREFIX,
                            200,
                            safety::DEFAULT_MAX_AGE,
                            true,
                        );
                    }
                    (result, safety_snapshot)
                })
                .await;
            let _ = listener.await;
            let refreshed = this.update(cx, |this, cx| {
                if labelled {
                    this.activity = None;
                    this.activity_detail = None;
                }
                this.next_refresh(cx)
            });
            if let Ok(refreshed) = refreshed {
                let _ = refreshed.await;
            }
            outcome
        })
    }

    /// A git read Impulse makes on its own: in a folder that isn't trusted,
    /// with `cli::restricted_environment`, so it runs no program the
    /// repository's configuration names (and not at all when that
    /// environment can't be made). Blocking: call it off the main thread.
    pub fn read_git(root: &str, trusted: bool, arguments: &[&str]) -> Option<String> {
        let base = operations::environment();
        let environment = if trusted {
            base
        } else {
            cli::restricted_environment(root, &base)?
        };
        cli::run(
            arguments,
            root,
            RunOptions {
                environment: Some(&environment),
                timeout: Some(Duration::from_secs(30)),
                ..Default::default()
            },
        )
        .ok()
        .map(|output| output.stdout)
    }

    /// The local branches and the remote ones (without `<remote>/HEAD`),
    /// most recently committed first, read as `read_git` reads. Blocking.
    pub fn branches(root: &str, trusted: bool) -> (Vec<String>, Vec<String>) {
        let output = Self::read_git(
            root,
            trusted,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
            ],
        )
        .unwrap_or_default();
        let (mut local, mut remote) = (Vec::new(), Vec::new());
        for line in output.lines() {
            if let Some(name) = line.strip_prefix("refs/heads/") {
                local.push(name.to_string());
            } else if let Some(name) = line.strip_prefix("refs/remotes/") {
                if !line.ends_with("/HEAD") {
                    remote.push(name.to_string());
                }
            }
        }
        (local, remote)
    }

    /// The status letter for `path`: its own, or a folder's (the
    /// highest-priority one inside it). Ignored files are "I".
    pub fn status_of(&self, path: &Path) -> Option<&str> {
        let parent = path.parent()?.to_string_lossy();
        let name = path.file_name()?.to_string_lossy();
        self.statuses
            .get(parent.as_ref())
            .and_then(|names| names.get(name.as_ref()))
            .map(String::as_str)
    }

    /// The titlebar's and status bar's branch: the branch, or the commit a
    /// detached HEAD is at.
    pub fn branch_label(&self) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        snapshot
            .branch
            .clone()
            .or_else(|| {
                snapshot
                    .head_oid
                    .as_ref()
                    .map(|h| h[..h.len().min(7)].to_string())
            })
            .filter(|b| !b.is_empty())
    }
}

impl Drop for RepositoryState {
    fn drop(&mut self) {
        self.hold(None);
    }
}

/// One `RepositoryState` per repository root, app-wide (the windows hold
/// them; a state nothing holds any more goes, with its watcher).
impl RepositoryState {
    /// Fetch in the background, without progress or a failure toast (the
    /// Swift `fetchQuietly`): ahead/behind counts and History's incoming
    /// commits stay current.
    pub fn fetch_quietly(&mut self, cx: &mut Context<Self>) {
        let has_upstream = self.snapshot.as_ref().is_some_and(|s| s.upstream.is_some());
        if self.activity.is_some() || self.quiet_fetch_in_flight || !has_upstream {
            return;
        }
        self.quiet_fetch_in_flight = true;
        self.last_fetch = Some(Instant::now());
        let root = self.root.clone();
        let task = cx.background_spawn(async move {
            impulse_git::operations::fetch(false, None, &root, Duration::from_secs(120), None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.quiet_fetch_in_flight = false;
                match result {
                    Ok(_) => this.refresh(cx),
                    Err(error) => log::info!("background fetch of {} failed: {error:?}", this.root),
                }
            });
        })
        .detach();
    }
}

/// Fetch every trusted repository open in a window every
/// `git_auto_fetch_minutes` (off at 0, the default), checking once a
/// minute (the Swift `AutoFetch`).
pub fn start_auto_fetch(cx: &mut App) {
    cx.spawn(async move |cx| loop {
        cx.background_executor()
            .timer(Duration::from_secs(60))
            .await;
        cx.update(|cx| {
            let minutes = crate::settings::store::SettingsStore::get(cx).git_auto_fetch_minutes;
            if minutes <= 0 || !cx.has_global::<RepositoryStore>() {
                return;
            }
            let interval = Duration::from_secs(minutes as u64 * 60);
            let states: Vec<_> = cx
                .global::<RepositoryStore>()
                .states
                .values()
                .filter_map(WeakEntity::upgrade)
                .collect();
            for state in states {
                state.update(cx, |state, cx| {
                    // Fetch follows the repository's own configuration
                    // (ssh commands, credential helpers): trusted only.
                    let due = state.last_fetch.is_none_or(|t| t.elapsed() >= interval);
                    if state.trusted && due {
                        state.fetch_quietly(cx);
                    }
                });
            }
        });
    })
    .detach();
}

/// A repository as a workspace's sidebar row shows it.
pub struct RepoSummary {
    pub root: String,
    pub upstream: Option<String>,
    pub behind: usize,
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Default)]
pub struct RepositoryStore {
    states: HashMap<String, WeakEntity<RepositoryState>>,
    /// Folder to repository root (`None`: not in a repository).
    roots: HashMap<PathBuf, Option<String>>,
}

impl Global for RepositoryStore {}

impl RepositoryStore {
    /// The repository `dir` is in, if any (cached: libgit2's discovery is a
    /// few `stat`s, but render asks often).
    pub fn root_for(dir: &Path, cx: &mut App) -> Option<String> {
        if !cx.has_global::<RepositoryStore>() {
            cx.set_global(RepositoryStore::default());
        }
        let store = cx.global_mut::<RepositoryStore>();
        if let Some(root) = store.roots.get(dir) {
            return root.clone();
        }
        let root = impulse_git::repo_root(&dir.to_string_lossy())
            .map(|r| r.trim_end_matches('/').to_string());
        if store.roots.len() > 256 {
            store.roots.clear();
        }
        store.roots.insert(dir.to_path_buf(), root.clone());
        root
    }

    /// Forget which repository each folder is in, so the next `root_for`
    /// looks again: a `.git` came or went (`git init`, a clone, an
    /// `rm -rf .git`) under a folder the app already asked about.
    pub fn forget_roots(cx: &mut App) {
        if cx.has_global::<RepositoryStore>() {
            cx.global_mut::<RepositoryStore>().roots.clear();
        }
    }

    /// What a workspace's sidebar row shows of the repository `dir` is in,
    /// if its state has been read.
    pub fn summary(dir: &Path, cx: &mut App) -> Option<RepoSummary> {
        let root = Self::root_for(dir, cx)?;
        let state = cx
            .global::<RepositoryStore>()
            .states
            .get(&root)?
            .upgrade()?;
        let snapshot = state.read(cx).snapshot.as_ref()?;
        Some(RepoSummary {
            root,
            upstream: snapshot.upstream.clone(),
            behind: snapshot.behind,
            changed: snapshot.changed_file_count(),
            added: snapshot.total_added(),
            removed: snapshot.total_removed(),
        })
    }

    /// Read-only version of `summary`: returns the cached summary for `dir`
    /// if its repository root and state are already loaded.
    pub fn summary_existing(dir: &Path, cx: &App) -> Option<RepoSummary> {
        let store = cx.try_global::<RepositoryStore>()?;
        let root = store
            .roots
            .get(dir)
            .and_then(|r| r.as_deref())
            .map(str::to_string)
            .unwrap_or_else(|| dir.to_string_lossy().into_owned());
        let state = store.states.get(&root)?.upgrade()?;
        let snapshot = state.read(cx).snapshot.as_ref()?;
        Some(RepoSummary {
            root,
            upstream: snapshot.upstream.clone(),
            behind: snapshot.behind,
            changed: snapshot.changed_file_count(),
            added: snapshot.total_added(),
            removed: snapshot.total_removed(),
        })
    }

    /// The state for a repository root, if something holds it.
    pub fn existing(root: &str, cx: &App) -> Option<Entity<RepositoryState>> {
        cx.try_global::<RepositoryStore>()?
            .states
            .get(root)
            .and_then(WeakEntity::upgrade)
    }

    /// The state for a repository root, created on first use.
    pub fn state(root: &str, cx: &mut App) -> Entity<RepositoryState> {
        if !cx.has_global::<RepositoryStore>() {
            cx.set_global(RepositoryStore::default());
        }
        if let Some(existing) = cx
            .global::<RepositoryStore>()
            .states
            .get(root)
            .and_then(WeakEntity::upgrade)
        {
            return existing;
        }
        let root = root.to_string();
        let state = cx.new(|cx| RepositoryState::new(root.clone(), cx));
        let store = cx.global_mut::<RepositoryStore>();
        store.states.retain(|_, weak| weak.upgrade().is_some());
        store.states.insert(root, state.downgrade());
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_after_changes_leave_room_between_them() {
        let mut pace = Pace::default();
        assert!(pace.wait().is_zero(), "nothing was read yet");
        pace.finished(Duration::from_secs(1));
        let wait = pace.wait();
        assert!(wait > Duration::from_millis(1500) && wait <= Duration::from_secs(2));
        // Long over: a change is read at once.
        pace.last = Some((
            Instant::now() - Duration::from_secs(3),
            Duration::from_secs(1),
        ));
        assert!(pace.wait().is_zero());
        pace.finished(Duration::from_secs(60));
        assert!(pace.wait() <= LONGEST_PAUSE);
    }

    #[test]
    fn ref_and_operation_changes_move_refs() {
        let moved = |change| RepositoryEvent::FilesChanged(change).moves_refs();
        assert!(moved(Change::REFS));
        assert!(moved(Change::OPERATION));
        assert!(moved(Change::WORKING_TREE | Change::REFS));
        assert!(!moved(Change::WORKING_TREE));
        assert!(!moved(Change::INDEX));
        assert!(!moved(Change::WORKING_TREE | Change::INDEX));
        let head = RepositoryEvent::HeadMoved {
            from: "a".into(),
            to: "b".into(),
        };
        assert!(head.moves_refs());
    }
}
