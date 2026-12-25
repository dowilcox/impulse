//! Live Inter-Agent Activity tab (`Surface::AgentActivity`): displays pending
//! approvals and Finish-ready tasks, active `WaitGraph` edges, running
//! subagents across all workspaces, and the chronological inter-agent message
//! log, with click-to-focus on either pane.
//!
//! Performance design:
//! - Snapshots (messages, waits, pending approvals, subagents) are collected
//!   and flattened into virtualized `ActivityRow`s outside `render()`, driven
//!   by coalesced push notifications from `agent_messages::subscribe_activity()`
//!   plus an adaptive relative-age timer (never blind 1 s polling when idle or
//!   hidden).
//! - `ActivityContent::render` reads only its cached `rows` and `counts`
//!   (never touching `TerminalView` or `Workbench` entities during draw), so
//!   background terminal PTY output never invalidates this view and hover /
//!   scroll frames do zero cross-workspace scanning or sorting.
//! - All sections share a single virtualized `gpui_kit::list` (`ListState`),
//!   laying out only rows near the viewport and preserving scroll position via
//!   prefix/suffix `splice()`.
//! - Animated working rings paint in a sibling `ActivityRings` overlay on top
//!   of the `.cached()` `ActivityContent`, so 75 ms spinner steps never bust
//!   the content cache.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use futures::FutureExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Bounds, ContentMask, Context, Entity, EntityId,
    FocusHandle, FontWeight, ListAlignment, ListOffset, ListState, MouseButton, Pixels,
    SharedString, StyleRefinement, Task, WeakEntity, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use crate::agent_messages::{
    self, ActivityMessage, ActivitySnapshot, ActivityWait, MessageDeliveryStatus,
};
use crate::agent_requests::{FinishReadyItem, InboxPendingItem, PendingRequestSummary};
use crate::task_finish::TaskFinishView;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::parts::kept;
use crate::workbench_chrome::{chrome_button, hsla, icon, paint_ring, ButtonKind};
use crate::workspace::Surface;

/// Short coalescing window so bursts of parallel subagent hook events collapse
/// into a single snapshot rebuild and repaint.
const COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// Overdraw buffer (in pixels) for the virtualized activity list.
const LIST_OVERDRAW: f32 = 240.;

#[derive(Clone)]
struct SubagentEntry {
    parent_terminal: WeakEntity<TerminalView>,
    parent_id: EntityId,
    parent_agent: String,
    workspace_name: String,
    label: String,
    role: String,
    last_tool: Option<String>,
    running: bool,
    started: Instant,
}

impl PartialEq for SubagentEntry {
    fn eq(&self, other: &Self) -> bool {
        self.parent_id == other.parent_id
            && self.parent_agent == other.parent_agent
            && self.workspace_name == other.workspace_name
            && self.label == other.label
            && self.role == other.role
            && self.last_tool == other.last_tool
            && self.running == other.running
            && self.started == other.started
    }
}

#[derive(Clone)]
struct CachedFinishItem {
    view: WeakEntity<TaskFinishView>,
    view_id: EntityId,
    workspace_id: u64,
    task_name: String,
    repository: String,
    requester: Option<String>,
    one_click_label: Option<&'static str>,
    detail: String,
    needs_landing_choice: bool,
    failed: bool,
}

impl From<FinishReadyItem> for CachedFinishItem {
    fn from(item: FinishReadyItem) -> Self {
        let view_id = item.view.entity_id();
        Self {
            view: item.view.downgrade(),
            view_id,
            workspace_id: item.info.workspace_id,
            task_name: item.info.task_name,
            repository: item.info.repository,
            requester: item.info.requester,
            one_click_label: item.info.one_click_label,
            detail: item.info.detail,
            needs_landing_choice: item.info.needs_landing_choice,
            failed: item.info.failed,
        }
    }
}

impl PartialEq for CachedFinishItem {
    fn eq(&self, other: &Self) -> bool {
        self.view_id == other.view_id
            && self.workspace_id == other.workspace_id
            && self.task_name == other.task_name
            && self.repository == other.repository
            && self.requester == other.requester
            && self.one_click_label == other.one_click_label
            && self.detail == other.detail
            && self.needs_landing_choice == other.needs_landing_choice
            && self.failed == other.failed
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HeaderCounts {
    pending: usize,
    waits: usize,
    running_subagents: usize,
    messages: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionKind {
    Pending,
    Waits,
    Subagents,
    Messages,
}

#[derive(Clone, PartialEq)]
enum ActivityRow {
    TopSpacer,
    SectionHeader {
        section: SectionKind,
        title: &'static str,
        glyph: &'static str,
        count: usize,
    },
    Empty {
        section: SectionKind,
        message: &'static str,
        is_last_section: bool,
    },
    PendingRequest {
        idx: usize,
        req: PendingRequestSummary,
        age: SharedString,
        is_first: bool,
        is_last: bool,
    },
    PendingFinish {
        idx: usize,
        finish: CachedFinishItem,
        is_first: bool,
        is_last: bool,
    },
    Wait {
        idx: usize,
        wait: ActivityWait,
        is_first: bool,
        is_last: bool,
    },
    Subagent {
        idx: usize,
        entry: SubagentEntry,
        age: SharedString,
        is_first: bool,
        is_last: bool,
    },
    Message {
        idx: usize,
        msg: ActivityMessage,
        age: SharedString,
        is_first: bool,
        is_last: bool,
    },
}

/// A spinning ring's bounds recorded during `ActivityContent` paint and
/// rendered by the sibling `ActivityRings` overlay.
struct ActivityRing {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    color: KitRgba,
    line_width: f32,
}

type Rings = Rc<RefCell<Vec<ActivityRing>>>;

/// Sibling overlay view that paints every visible working ring at the current
/// `ring_turn()` without invalidating `ActivityContent`'s cached subtree.
struct ActivityRings {
    rings: Rings,
}

impl Render for ActivityRings {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rings = self.rings.clone();
        gpui_kit::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let turn = crate::agent_views::ring_turn();
                for ring in rings.borrow().iter() {
                    window.with_content_mask(Some(ring.mask.clone()), |window| {
                        paint_ring(ring.bounds, None, ring.color, ring.line_width, turn, window)
                    });
                }
            },
        )
        .absolute()
        .size_0()
    }
}

/// Cached body of the Agent Activity tab: header + virtualized `ListState`.
/// Reads only its pre-collected `rows` and `counts` during `render()`.
struct ActivityContent {
    palette: ChromePalette,
    workbench: WeakEntity<Workbench>,
    counts: HeaderCounts,
    rows: Rc<Vec<ActivityRow>>,
    list: ListState,
    rings: Rings,
}

impl ActivityContent {
    fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        rings: Rings,
        counts: HeaderCounts,
        rows: Vec<ActivityRow>,
    ) -> Self {
        let list = ListState::new(rows.len(), ListAlignment::Top, px(LIST_OVERDRAW));
        Self {
            palette,
            workbench,
            counts,
            rows: Rc::new(rows),
            list,
            rings,
        }
    }

    fn apply_update(
        &mut self,
        counts: HeaderCounts,
        rows: Vec<ActivityRow>,
        cx: &mut Context<Self>,
    ) {
        let diff = diff_range(&self.rows, &rows);
        if self.counts == counts && diff.is_none() {
            return;
        }
        self.counts = counts;
        if let Some((replaced, new_count)) = diff {
            let top = self.list.logical_scroll_top();
            self.list.splice(replaced.clone(), new_count);
            if top.item_ix == 0 && top.offset_in_item <= px(0.) {
                self.list.scroll_to(ListOffset::default());
            } else if replaced.contains(&top.item_ix) {
                let last = rows.len().saturating_sub(1);
                self.list.scroll_to(ListOffset {
                    item_ix: top.item_ix.min(last),
                    offset_in_item: top.offset_in_item,
                });
            }
            self.rows = Rc::new(rows);
        }
        cx.notify();
    }

    fn focus_pane(&self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = agent_messages::terminal_for_pane(pane, cx) else {
            return;
        };
        let _ = self
            .workbench
            .update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
    }

    fn focus_terminal(
        &self,
        terminal: &WeakEntity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal.upgrade() else {
            return;
        };
        let _ = self
            .workbench
            .update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
    }
}

pub struct AgentActivityView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    workbench: WeakEntity<Workbench>,
    view_id: EntityId,
    content: Entity<ActivityContent>,
    rings: Entity<ActivityRings>,
    last_revision: (u64, u64),
    has_spinners: bool,
    /// Timestamps of displayed items used to schedule the next relative-age
    /// label rollover without polling every second when all items are old.
    instant_ages: Vec<Instant>,
    system_ages: Vec<SystemTime>,
    dirty: bool,
    was_visible: bool,
    wake_tx: async_channel::Sender<()>,
    _refresh: Option<Task<()>>,
    spinner: Option<Task<()>>,
}

impl AgentActivityView {
    pub fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        let rings_buf: Rings = Default::default();
        let content = cx.new(|_| {
            ActivityContent::new(
                palette.clone(),
                workbench.clone(),
                rings_buf.clone(),
                HeaderCounts::default(),
                Vec::new(),
            )
        });
        let rings = cx.new(|_| ActivityRings { rings: rings_buf });
        let (wake_tx, wake_rx) = async_channel::bounded(1);
        let mut view = Self {
            palette,
            focus: cx.focus_handle(),
            workbench,
            view_id: cx.entity_id(),
            content,
            rings,
            last_revision: (0, 0),
            has_spinners: false,
            instant_ages: Vec::new(),
            system_ages: Vec::new(),
            dirty: true,
            was_visible: true,
            wake_tx,
            _refresh: None,
            spinner: None,
        };
        view.start_refresh(wake_rx, cx);
        // Populate the initial snapshot right after `show_agent_activity`
        // releases its mutable borrow of `Workbench`, before the first frame.
        let this = cx.entity();
        gpui_kit::App::defer(cx, move |cx| {
            this.update(cx, |view, cx| {
                view.refresh_now(cx);
                let _ = view.wake_tx.try_send(());
            });
        });
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Whether this Agent Activity view is currently visible in the active tab
    /// (including as one pane of a split, unless another pane is zoomed).
    fn is_visible(&self, cx: &App) -> bool {
        let Some(workbench) = self.workbench.upgrade() else {
            return false;
        };
        let workbench = workbench.read(cx);
        let Some(tab) = workbench.workspace().active_tab() else {
            return false;
        };
        let is_me = |surface: &Surface| matches!(surface, Surface::AgentActivity(v) if v.entity_id() == self.view_id);
        if let Some(zoomed) = tab.zoomed {
            tab.panes.get(&zoomed).is_some_and(is_me)
        } else {
            tab.panes.values().any(is_me)
        }
    }

    fn should_spin(&self, window: &Window) -> bool {
        self.has_spinners && window.is_window_active() && !crate::display_options::reduce_motion()
    }

    /// Rebuild the cached snapshot and splice only changed rows into the
    /// virtualized list. Runs outside `render()` so reading terminals never
    /// registers them in GPUI's `accessed_entities`.
    pub(crate) fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.dirty = false;
        self.was_visible = true;
        let state = build_snapshot_state(&self.workbench, cx);
        let spinners_changed = self.has_spinners != state.has_spinners;
        self.last_revision = state.revision;
        self.has_spinners = state.has_spinners;
        self.instant_ages = state.instant_ages;
        self.system_ages = state.system_ages;
        self.content.update(cx, |content, cx| {
            content.apply_update(state.counts, state.rows, cx)
        });
        if spinners_changed {
            // Wake `AgentActivityView::render` once so `ensure_spinner` starts
            // or stops the 75 ms ring timer.
            cx.notify();
        }
    }

    fn next_age_delay(&self, cx: &App) -> Option<Duration> {
        if !self.is_visible(cx) {
            return None;
        }
        next_age_tick(
            &self.instant_ages,
            &self.system_ages,
            Instant::now(),
            SystemTime::now(),
        )
    }

    fn start_refresh(&mut self, wake_rx: async_channel::Receiver<()>, cx: &mut Context<Self>) {
        let activity_rx = agent_messages::subscribe_activity();
        self._refresh = Some(cx.spawn(async move |this, cx| loop {
            let next_age = this
                .read_with(cx, |view, cx| view.next_age_delay(cx))
                .ok()
                .flatten();
            enum Wake {
                Activity,
                Immediate,
                AgeTick,
                Closed,
            }
            let wake = match next_age {
                Some(delay) => {
                    futures::select_biased! {
                        res = wake_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Immediate,
                            Err(_) => Wake::Closed,
                        },
                        res = activity_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Activity,
                            Err(_) => Wake::Closed,
                        },
                        _ = cx.background_executor().timer(delay).fuse() => Wake::AgeTick,
                    }
                }
                None => {
                    futures::select_biased! {
                        res = wake_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Immediate,
                            Err(_) => Wake::Closed,
                        },
                        res = activity_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Activity,
                            Err(_) => Wake::Closed,
                        },
                    }
                }
            };
            let immediate = matches!(wake, Wake::Immediate);
            match wake {
                Wake::Closed => break,
                Wake::Activity => {
                    cx.background_executor().timer(COALESCE_WINDOW).await;
                    while activity_rx.try_recv().is_ok() {}
                }
                Wake::Immediate => {
                    while wake_rx.try_recv().is_ok() {}
                    while activity_rx.try_recv().is_ok() {}
                }
                Wake::AgeTick => {}
            }
            let keep_going = this.update(cx, |view, cx| {
                if view.is_visible(cx) {
                    let already_fresh = immediate
                        && !view.dirty
                        && view.was_visible
                        && agent_messages::activity_view_revision() == view.last_revision;
                    view.was_visible = true;
                    if !already_fresh {
                        view.refresh_now(cx);
                    }
                } else {
                    view.was_visible = false;
                    view.dirty = true;
                }
            });
            if keep_going.is_err() {
                break;
            }
        }));
    }

    fn ensure_spinner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.spinner.is_some() || !self.should_spin(window) {
            return;
        }
        self.spinner = Some(cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(crate::agent_views::SPINNER_STEP)
                .await;
            let keep = this.update_in(cx, |view, window, cx| {
                let spinning = view.should_spin(window) && view.is_visible(cx);
                if spinning {
                    view.rings.update(cx, |_, cx| cx.notify());
                } else {
                    view.spinner = None;
                    if !view.is_visible(cx) {
                        view.was_visible = false;
                    }
                }
                spinning
            });
            if !matches!(keep, Ok(true)) {
                break;
            }
        }));
    }
}

struct SnapshotState {
    revision: (u64, u64),
    counts: HeaderCounts,
    rows: Vec<ActivityRow>,
    has_spinners: bool,
    instant_ages: Vec<Instant>,
    system_ages: Vec<SystemTime>,
}

fn build_snapshot_state(workbench: &WeakEntity<Workbench>, cx: &App) -> SnapshotState {
    let revision = agent_messages::activity_view_revision();
    let ActivitySnapshot { messages, waits } = agent_messages::activity_snapshot(cx);
    let pending = workbench
        .upgrade()
        .map(|w| w.read(cx).pending_inbox_items(cx))
        .unwrap_or_default();
    let subagents = collect_subagents(cx);
    let running_subagents = subagents.iter().filter(|s| s.running).count();
    let has_spinners = running_subagents > 0 || !waits.is_empty();

    let now_instant = Instant::now();
    let now_system = SystemTime::now();

    let mut instant_ages = Vec::with_capacity(pending.len() + subagents.len());
    let mut system_ages = Vec::with_capacity(messages.len());

    let counts = HeaderCounts {
        pending: pending.len(),
        waits: waits.len(),
        running_subagents,
        messages: messages.len(),
    };

    let mut rows = Vec::with_capacity(
        1 + 4
            + pending.len().max(1)
            + waits.len().max(1)
            + subagents.len().max(1)
            + messages.len().max(1),
    );
    rows.push(ActivityRow::TopSpacer);

    // 1. Pending Approvals & Ready to Finish
    rows.push(ActivityRow::SectionHeader {
        section: SectionKind::Pending,
        title: "Pending Approvals & Ready to Finish",
        glyph: "bell-dot",
        count: pending.len(),
    });
    if pending.is_empty() {
        rows.push(ActivityRow::Empty {
            section: SectionKind::Pending,
            message: "No pending agent approvals or tasks ready to finish.",
            is_last_section: false,
        });
    } else {
        let len = pending.len();
        for (idx, item) in pending.into_iter().enumerate() {
            let is_first = idx == 0;
            let is_last = idx + 1 == len;
            match item {
                InboxPendingItem::Request(req) => {
                    instant_ages.push(req.created_at);
                    let age = SharedString::from(format_elapsed(
                        now_instant
                            .saturating_duration_since(req.created_at)
                            .as_secs(),
                    ));
                    rows.push(ActivityRow::PendingRequest {
                        idx,
                        req,
                        age,
                        is_first,
                        is_last,
                    });
                }
                InboxPendingItem::FinishReady(finish) => {
                    rows.push(ActivityRow::PendingFinish {
                        idx,
                        finish: CachedFinishItem::from(finish),
                        is_first,
                        is_last,
                    });
                }
            }
        }
    }

    // 2. Active Waits
    rows.push(ActivityRow::SectionHeader {
        section: SectionKind::Waits,
        title: "Active Waits",
        glyph: "clock",
        count: waits.len(),
    });
    if waits.is_empty() {
        rows.push(ActivityRow::Empty {
            section: SectionKind::Waits,
            message: "No agents are currently waiting on another agent.",
            is_last_section: false,
        });
    } else {
        let len = waits.len();
        for (idx, wait) in waits.into_iter().enumerate() {
            rows.push(ActivityRow::Wait {
                idx,
                wait,
                is_first: idx == 0,
                is_last: idx + 1 == len,
            });
        }
    }

    // 3. Running Subagents
    rows.push(ActivityRow::SectionHeader {
        section: SectionKind::Subagents,
        title: "Running Subagents",
        glyph: "bot",
        count: running_subagents,
    });
    if subagents.is_empty() {
        rows.push(ActivityRow::Empty {
            section: SectionKind::Subagents,
            message: "No subagents have been launched in open workspaces.",
            is_last_section: false,
        });
    } else {
        let len = subagents.len();
        for (idx, entry) in subagents.into_iter().enumerate() {
            instant_ages.push(entry.started);
            let age = SharedString::from(format_elapsed(
                now_instant
                    .saturating_duration_since(entry.started)
                    .as_secs(),
            ));
            rows.push(ActivityRow::Subagent {
                idx,
                entry,
                age,
                is_first: idx == 0,
                is_last: idx + 1 == len,
            });
        }
    }

    // 4. Inter-Agent Messages
    rows.push(ActivityRow::SectionHeader {
        section: SectionKind::Messages,
        title: "Inter-Agent Messages",
        glyph: "inbox",
        count: messages.len(),
    });
    if messages.is_empty() {
        rows.push(ActivityRow::Empty {
            section: SectionKind::Messages,
            message: "No inter-agent messages sent in this session yet.",
            is_last_section: true,
        });
    } else {
        let len = messages.len();
        for (idx, msg) in messages.into_iter().enumerate() {
            system_ages.push(msg.sent);
            let age = SharedString::from(format_elapsed(
                now_system
                    .duration_since(msg.sent)
                    .unwrap_or_default()
                    .as_secs(),
            ));
            rows.push(ActivityRow::Message {
                idx,
                msg,
                age,
                is_first: idx == 0,
                is_last: idx + 1 == len,
            });
        }
    }

    SnapshotState {
        revision,
        counts,
        rows,
        has_spinners,
        instant_ages,
        system_ages,
    }
}

fn collect_subagents(cx: &App) -> Vec<SubagentEntry> {
    let mut entries = Vec::new();
    for (workbench, _) in crate::session::workbenches(cx) {
        let workbench = workbench.read(cx);
        for workspace in &workbench.workspaces {
            let mut ws_name: Option<String> = None;
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                let view = terminal.read(cx);
                let subs = view.agent.subagents.all();
                if subs.is_empty() {
                    continue;
                }
                let ws_name = ws_name.get_or_insert_with(|| workspace.name());
                let parent_agent = view
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    .unwrap_or_else(|| "Agent".into());
                let parent_terminal = terminal.downgrade();
                let parent_id = terminal.entity_id();
                for sub in subs {
                    entries.push(SubagentEntry {
                        parent_terminal: parent_terminal.clone(),
                        parent_id,
                        parent_agent: parent_agent.clone(),
                        workspace_name: ws_name.clone(),
                        label: sub.label(),
                        role: sub.agent_type.clone(),
                        last_tool: sub.last_tool.clone(),
                        running: sub.is_running(),
                        started: sub.started,
                    });
                }
            }
        }
    }
    // Running subagents first, then newest started first.
    entries.sort_by(|a, b| b.running.cmp(&a.running).then(b.started.cmp(&a.started)));
    entries
}

/// Minimal prefix/suffix diff range for `ListState::splice`, or `None` when
/// the row list is completely unchanged.
fn diff_range<T: PartialEq>(old: &[T], new: &[T]) -> Option<(Range<usize>, usize)> {
    if old == new {
        return None;
    }
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_end = old.len() - suffix;
    let new_count = new.len() - prefix - suffix;
    Some((prefix..old_end, new_count))
}

/// Seconds until `format_elapsed(elapsed_secs)` rolls over to a new string.
fn seconds_until_age_changes(elapsed_secs: u64) -> u64 {
    match elapsed_secs {
        0..=59 => 1,
        60..=3599 => 60 - (elapsed_secs % 60),
        3600..=86_399 => 3600 - (elapsed_secs % 3600),
        _ => 86_400 - (elapsed_secs % 86_400),
    }
}

/// Shortest delay until any displayed relative timestamp will change, or
/// `None` when there are no timestamped items.
fn next_age_tick(
    instants: &[Instant],
    systems: &[SystemTime],
    now_instant: Instant,
    now_system: SystemTime,
) -> Option<Duration> {
    let mut min_secs: Option<u64> = None;
    for &t in instants {
        let elapsed = now_instant.saturating_duration_since(t).as_secs();
        let wait = seconds_until_age_changes(elapsed);
        min_secs = Some(min_secs.map_or(wait, |cur| cur.min(wait)));
        if min_secs == Some(1) {
            return Some(Duration::from_secs(1));
        }
    }
    for &t in systems {
        let elapsed = now_system.duration_since(t).unwrap_or_default().as_secs();
        let wait = seconds_until_age_changes(elapsed);
        min_secs = Some(min_secs.map_or(wait, |cur| cur.min(wait)));
        if min_secs == Some(1) {
            return Some(Duration::from_secs(1));
        }
    }
    min_secs.map(Duration::from_secs)
}

fn format_elapsed(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s ago"),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86_399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn status_colors(status: &MessageDeliveryStatus, p: &ChromePalette) -> (KitRgba, KitRgba) {
    match status {
        MessageDeliveryStatus::Replied => (p.success, p.success.opacity(0.14)),
        MessageDeliveryStatus::Delivered | MessageDeliveryStatus::HandedOut => {
            (p.accent, p.accent.opacity(0.14))
        }
        MessageDeliveryStatus::WaitingOnDraft | MessageDeliveryStatus::AwaitingApproval => {
            (p.attention, p.attention.opacity(0.14))
        }
        MessageDeliveryStatus::Queued => (p.working, p.working.opacity(0.14)),
        MessageDeliveryStatus::Declined | MessageDeliveryStatus::Failed(_) => {
            (p.danger, p.danger.opacity(0.14))
        }
    }
}

impl Render for AgentActivityView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Propagate theme palette changes applied directly to `self.palette`
        // by `Workbench::apply_theme`. Update synchronously so any refreshing
        // frame paints the new palette immediately, and defer `cx.notify()` so
        // `kept(&self.content)` always invalidates cleanly after this frame.
        if self.content.read(cx).palette != self.palette {
            let palette = self.palette.clone();
            self.content.update(cx, |content, _| {
                content.palette = palette;
            });
            let content = self.content.clone();
            gpui_kit::App::defer(cx, move |cx| {
                content.update(cx, |_, cx| cx.notify());
            });
        }
        // If we were hidden or new activity arrived while hidden, wake the
        // refresh loop immediately (outside `render()`).
        let needs_refresh = !self.was_visible
            || self.dirty
            || agent_messages::activity_view_revision() != self.last_revision;
        if needs_refresh {
            self.was_visible = true;
            self.dirty = true;
            let _ = self.wake_tx.try_send(());
        }
        self.ensure_spinner(window, cx);

        div()
            .id("agent-activity-view")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .child(kept(
                &self.content,
                StyleRefinement::default().size_full(),
                window,
            ))
            .child(self.rings.clone())
    }
}

impl Render for ActivityContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rings.borrow_mut().clear();
        let p = &self.palette;
        let counts = self.counts;

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(40.))
            .px(px(16.))
            .bg(hsla(p.chrome))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(icon("git-fork", 14., p.text_secondary))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child("Agent Activity"),
            )
            .child(div().flex_1())
            .child(summary_pill(
                format!("{} pending", counts.pending),
                if counts.pending == 0 {
                    p.text_tertiary
                } else {
                    p.attention
                },
                p,
            ))
            .child(summary_pill(
                format!("{} wait{}", counts.waits, plural(counts.waits)),
                if counts.waits == 0 {
                    p.text_tertiary
                } else {
                    p.attention
                },
                p,
            ))
            .child(summary_pill(
                format!(
                    "{} subagent{}",
                    counts.running_subagents,
                    plural(counts.running_subagents)
                ),
                if counts.running_subagents == 0 {
                    p.text_tertiary
                } else {
                    p.working
                },
                p,
            ))
            .child(summary_pill(
                format!("{} message{}", counts.messages, plural(counts.messages)),
                if counts.messages == 0 {
                    p.text_tertiary
                } else {
                    p.text_secondary
                },
                p,
            ));

        let rows = self.rows.clone();
        let list = gpui_kit::list(
            self.list.clone(),
            cx.processor(move |view, index: usize, _, cx| match rows.get(index) {
                Some(row) => view.render_row(row, cx),
                None => div().into_any_element(),
            }),
        )
        .flex_1()
        .size_full();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.content))
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(p.text))
            .child(header)
            .child(
                div()
                    .id("agent-activity-scroll")
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .vertical_scrollbar(&self.list),
            )
    }
}

impl ActivityContent {
    fn ring_placeholder(&self, size: f32, line_width: f32) -> AnyElement {
        let rings = self.rings.clone();
        let color = self.palette.working;
        gpui_kit::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                rings.borrow_mut().push(ActivityRing {
                    bounds,
                    mask: window.content_mask(),
                    color,
                    line_width,
                });
            },
        )
        .size(px(size))
        .flex_none()
        .into_any_element()
    }

    fn card_row_frame(
        &self,
        is_last: bool,
        is_last_section: bool,
        child: impl IntoElement,
    ) -> AnyElement {
        let p = &self.palette;
        div()
            .w_full()
            .px(px(20.))
            .when(is_last, |d| {
                d.pb(px(if is_last_section { 16. } else { 20. }))
            })
            .child(
                div()
                    .w_full()
                    .max_w(px(860.))
                    .mx_auto()
                    .bg(hsla(p.chrome))
                    .border_l_1()
                    .border_r_1()
                    .when(is_last, |d| d.border_b_1().rounded_b(px(metrics::RADIUS)))
                    .border_color(hsla(p.hairline))
                    .overflow_hidden()
                    .child(child),
            )
            .into_any_element()
    }

    fn render_row(&self, row: &ActivityRow, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        match row {
            ActivityRow::TopSpacer => div().h(px(16.)).w_full().into_any_element(),
            ActivityRow::SectionHeader {
                title,
                glyph,
                count,
                ..
            } => div()
                .w_full()
                .px(px(20.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(860.))
                        .mx_auto()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(32.))
                        .px(px(12.))
                        .rounded_t(px(metrics::RADIUS))
                        .border_1()
                        .border_color(hsla(p.hairline))
                        .bg(hsla(p.chrome))
                        .child(icon(glyph, 12., p.text_secondary))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(p.text))
                                .child(*title),
                        )
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(hsla(p.raised))
                                .font_family("JetBrains Mono")
                                .text_size(px(10.))
                                .text_color(hsla(p.text_secondary))
                                .child(count.to_string()),
                        ),
                )
                .into_any_element(),
            ActivityRow::Empty {
                message,
                is_last_section,
                ..
            } => self.card_row_frame(
                true,
                *is_last_section,
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(*message),
            ),
            ActivityRow::PendingRequest {
                idx,
                req,
                age,
                is_first,
                is_last,
            } => self.render_pending_request(*idx, req, age, *is_first, *is_last, cx),
            ActivityRow::PendingFinish {
                idx,
                finish,
                is_first,
                is_last,
            } => self.render_pending_finish(*idx, finish, *is_first, *is_last, cx),
            ActivityRow::Wait {
                idx,
                wait,
                is_first,
                is_last,
            } => self.render_wait(*idx, wait, *is_first, *is_last, cx),
            ActivityRow::Subagent {
                idx,
                entry,
                age,
                is_first,
                is_last,
            } => self.render_subagent(*idx, entry, age, *is_first, *is_last, cx),
            ActivityRow::Message {
                idx,
                msg,
                age,
                is_first,
                is_last,
            } => self.render_message(*idx, msg, age, *is_first, *is_last, cx),
        }
    }

    fn render_pending_request(
        &self,
        idx: usize,
        req: &PendingRequestSummary,
        age: &SharedString,
        is_first: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let req_id = req.id;
        let review_wb = self.workbench.clone();
        let approve_wb = self.workbench.clone();
        let decline_wb = self.workbench.clone();
        let approve_label = req.approve_label;
        let row = div()
            .id(("act-pending-req", idx))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .child(
                div()
                    .pt(px(2.))
                    .child(icon(req.kind.icon(), 13., p.attention)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child(req.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(req.requester.clone()),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(age.clone()),
                            ),
                    )
                    .when_some(req.summary.clone(), |d, text| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_secondary))
                                .child(text),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        chrome_button(
                            SharedString::from(format!("act-req-review-{idx}")),
                            req.review_label,
                            None,
                            if approve_label.is_none() {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Secondary
                            },
                            false,
                            p,
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            let _ = review_wb.update(cx, |w, cx| {
                                w.review_agent_request(req_id, window, cx);
                            });
                        })),
                    )
                    .when_some(approve_label, |d, label| {
                        d.child(
                            chrome_button(
                                SharedString::from(format!("act-req-approve-{idx}")),
                                label,
                                None,
                                ButtonKind::Primary,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                move |_, _, window, cx| {
                                    let _ = approve_wb.update(cx, |w, cx| {
                                        w.approve_agent_request(req_id, window, cx);
                                    });
                                },
                            )),
                        )
                    })
                    .child(
                        chrome_button(
                            SharedString::from(format!("act-req-decline-{idx}")),
                            req.decline_label,
                            None,
                            ButtonKind::Secondary,
                            false,
                            p,
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            let _ = decline_wb.update(cx, |w, cx| {
                                w.decline_agent_request(req_id, window, cx);
                            });
                        })),
                    ),
            );
        self.card_row_frame(is_last, false, row)
    }

    fn render_pending_finish(
        &self,
        idx: usize,
        finish: &CachedFinishItem,
        is_first: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let view_open = finish.view.clone();
        let view_land = finish.view.clone();
        let open_wb = self.workbench.clone();
        let land_wb = self.workbench.clone();
        let title = if finish.failed {
            format!("Finish paused · {}", finish.task_name)
        } else if finish.needs_landing_choice {
            format!("Choose landing · {}", finish.task_name)
        } else {
            format!("Ready to finish · {}", finish.task_name)
        };
        let origin = match &finish.requester {
            Some(req) => format!("{req} · {}", finish.repository),
            None => finish.repository.clone(),
        };
        let tint = if finish.failed {
            p.warning
        } else {
            p.attention
        };
        let one_click = finish.one_click_label;
        let row = div()
            .id(("act-pending-finish", idx))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .child(div().pt(px(2.)).child(icon("flag-checkered", 13., tint)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(origin),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(finish.detail.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        chrome_button(
                            SharedString::from(format!("act-finish-open-{idx}")),
                            "Open Finish",
                            None,
                            if one_click.is_none() {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Secondary
                            },
                            false,
                            p,
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            if let Some(view) = view_open.upgrade() {
                                let _ = open_wb.update(cx, |w, cx| {
                                    w.reveal_finish_tab(&view, window, cx);
                                });
                            }
                        })),
                    )
                    .when_some(one_click, |d, label| {
                        d.child(
                            chrome_button(
                                SharedString::from(format!("act-finish-land-{idx}")),
                                label,
                                None,
                                ButtonKind::Primary,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                move |_, _, window, cx| {
                                    if let Some(view) = view_land.upgrade() {
                                        let _ = land_wb.update(cx, |w, cx| {
                                            w.start_finish_in_background(view, window, cx);
                                        });
                                    }
                                },
                            )),
                        )
                    }),
            );
        self.card_row_frame(is_last, false, row)
    }

    fn render_wait(
        &self,
        idx: usize,
        wait: &ActivityWait,
        is_first: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let waiter_pane = wait.waiter_pane.clone();
        let target_pane = wait.target_pane.clone();
        let row = div()
            .id(("act-wait", idx))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .child(self.ring_placeholder(12., 1.5))
            .child(
                pane_chip(("act-wait-from", idx), &wait.waiter_label, p).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_pane(&waiter_pane, window, cx);
                    }),
                ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_tertiary))
                    .child("waiting on"),
            )
            .child(
                pane_chip(("act-wait-to", idx), &wait.target_label, p).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_pane(&target_pane, window, cx);
                    }),
                ),
            );
        self.card_row_frame(is_last, false, row)
    }

    fn render_subagent(
        &self,
        idx: usize,
        sub: &SubagentEntry,
        age: &SharedString,
        is_first: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let parent = sub.parent_terminal.clone();
        let glyph = if sub.running {
            self.ring_placeholder(12., 1.5)
        } else {
            icon("check", 12., p.success).into_any_element()
        };
        let status_text = if sub.running {
            match &sub.last_tool {
                Some(tool) => format!("Running · {tool}"),
                None => "Running".into(),
            }
        } else {
            "Finished".into()
        };
        let row = div()
            .id(("act-sub", idx))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.focus_terminal(&parent, window, cx);
                }),
            )
            .child(glyph)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.text))
                                    .child(sub.label.clone()),
                            )
                            .when(!sub.role.is_empty() && sub.role != sub.label, |d| {
                                d.child(badge(&sub.role, p.text_secondary, p.raised))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(format!("{} · {}", sub.workspace_name, sub.parent_agent))
                            .child("·")
                            .child(
                                div()
                                    .text_color(hsla(if sub.running {
                                        p.working
                                    } else {
                                        p.text_tertiary
                                    }))
                                    .child(status_text),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(age.clone()),
            );
        self.card_row_frame(is_last, false, row)
    }

    fn render_message(
        &self,
        idx: usize,
        msg: &ActivityMessage,
        age: &SharedString,
        is_first: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let sender_pane = msg.sender_pane.clone();
        let target_pane = msg.target_pane.clone();
        let (fg, bg) = status_colors(&msg.status, p);
        let failure_note = match &msg.status {
            MessageDeliveryStatus::Failed(why) if !why.is_empty() => Some(why.clone()),
            _ => msg.waiting_for.clone(),
        };
        let row = div()
            .id(("act-msg", idx))
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(
                        pane_chip(("act-msg-from", idx), &msg.sender_label, p).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_pane(&sender_pane, window, cx);
                            }),
                        ),
                    )
                    .child(icon("chevron-right", 11., p.text_tertiary))
                    .child(
                        pane_chip(("act-msg-to", idx), &msg.target_label, p).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.focus_pane(&target_pane, window, cx);
                            }),
                        ),
                    )
                    .child(badge(msg.status.label(), fg, bg))
                    .when(msg.is_note, |d| {
                        d.child(badge("Note", p.text_tertiary, p.raised))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(age.clone()),
                    ),
            )
            .when(!msg.body_preview.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(p.text_secondary))
                        .child(msg.body_preview.clone()),
                )
            })
            .when_some(msg.reply_preview.clone(), |d, reply| {
                d.child(
                    div()
                        .mt(px(2.))
                        .pl(px(8.))
                        .border_l_2()
                        .border_color(hsla(p.success.opacity(0.6)))
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_secondary))
                        .child(format!("Reply: {reply}")),
                )
            })
            .when_some(failure_note, |d, note| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(note),
                )
            });
        self.card_row_frame(is_last, true, row)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn summary_pill(label: String, color: KitRgba, p: &ChromePalette) -> AnyElement {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(metrics::RADIUS_SMALL))
        .bg(hsla(p.raised))
        .text_size(px(11.))
        .text_color(hsla(color))
        .child(label)
        .into_any_element()
}

fn badge(label: &str, fg: KitRgba, bg: KitRgba) -> AnyElement {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(hsla(bg))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(fg))
        .child(label.to_string())
        .into_any_element()
}

fn pane_chip(
    id: (&'static str, usize),
    label: &str,
    p: &ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(hsla(p.raised))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(p.hover)))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(p.text))
        .child(label.to_string())
}

impl Workbench {
    /// Open or reveal the workspace's Agent Activity tab (reusing an existing
    /// tab like `ProblemsView`).
    pub(crate) fn show_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::AgentActivity(view)) =
            self.reveal_tool(|s| matches!(s, Surface::AgentActivity(_)), window, cx)
        {
            let view = view.clone();
            gpui_kit::App::defer(cx, move |cx| {
                view.update(cx, |view, cx| {
                    view.refresh_now(cx);
                    let _ = view.wake_tx.try_send(());
                });
            });
            return;
        }
        let palette = self.palette.clone();
        let workbench = cx.entity().downgrade();
        let view = cx.new(|cx| AgentActivityView::new(palette, workbench, cx));
        let index = self.active;
        self.add_tab(index, Surface::AgentActivity(view), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_until_age_changes_matches_label_boundaries() {
        assert_eq!(seconds_until_age_changes(0), 1);
        assert_eq!(seconds_until_age_changes(45), 1);
        assert_eq!(seconds_until_age_changes(59), 1);
        assert_eq!(seconds_until_age_changes(60), 60);
        assert_eq!(seconds_until_age_changes(95), 25);
        assert_eq!(seconds_until_age_changes(119), 1);
        assert_eq!(seconds_until_age_changes(3599), 1);
        assert_eq!(seconds_until_age_changes(3600), 3600);
        assert_eq!(seconds_until_age_changes(7199), 1);
        assert_eq!(seconds_until_age_changes(86_399), 1);
        assert_eq!(seconds_until_age_changes(86_400), 86_400);
    }

    #[test]
    fn next_age_tick_picks_soonest_rollover_and_is_none_when_empty() {
        let now_i = Instant::now();
        let now_s = SystemTime::now();
        assert_eq!(next_age_tick(&[], &[], now_i, now_s), None);

        // Two items older than a minute: next tick aligns with the closer
        // minute boundary instead of polling every 1 s.
        let five_min_ago = now_i - Duration::from_secs(300);
        let two_min_fifty_ago = now_s - Duration::from_secs(170);
        assert_eq!(
            next_age_tick(&[five_min_ago], &[two_min_fifty_ago], now_i, now_s),
            Some(Duration::from_secs(10))
        );

        // A recent subagent (< 60 s) ticks every 1 s.
        let ten_sec_ago = now_i - Duration::from_secs(10);
        assert_eq!(
            next_age_tick(
                &[five_min_ago, ten_sec_ago],
                &[two_min_fifty_ago],
                now_i,
                now_s
            ),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn diff_range_returns_minimal_splice_or_none_when_equal() {
        assert_eq!(diff_range(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(diff_range(&[1, 2, 3], &[1, 9, 3]), Some((1..2, 1)));
        assert_eq!(diff_range(&[1, 2, 3], &[1, 2, 9, 3]), Some((2..2, 1)));
        assert_eq!(diff_range(&[1, 2, 9, 3], &[1, 2, 3]), Some((2..3, 0)));
        assert_eq!(diff_range::<i32>(&[], &[1, 2]), Some((0..0, 2)));
        assert_eq!(diff_range(&[1, 2], &[]), Some((0..2, 0)));
    }
}
