//! Unified non-modal approval queue for agent requests (`create_task`,
//! `archive_task`, `send_to_task`, `open_workspace`, `close_workspace`) and
//! live Finish-ready tasks waiting for the user to land or clean up.
//!
//! When `agent_request_prompts` is `"inbox"` (the default), agent requests
//! enqueue here without stealing focus or popping modal dialogs, announce
//! themselves with a toast unless Agent Activity or the Agents menu shows
//! them already, and are listed in both, and counted on the titlebar's
//! Agents button, a collapsed repository's heading and the Dock badge.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity, Window};
use impulse_kit::git::task_registry;

use crate::agents::activity::RowKey;
use crate::settings::store::SettingsStore;
use crate::tasks::finish::{FinishPendingInfo, TaskFinishView};
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

/// Action executed against the workbench when the user reviews, approves, or
/// declines a queued request.
pub(crate) type RequestAction =
    Box<dyn FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestKind {
    NewTask,
    ArchiveTask,
    SendMessage,
    OpenWorkspace,
    CloseWorkspace,
}

impl RequestKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NewTask => "new_task",
            Self::ArchiveTask => "archive_task",
            Self::SendMessage => "send_message",
            Self::OpenWorkspace => "open_workspace",
            Self::CloseWorkspace => "close_workspace",
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::NewTask => "git-branch-plus",
            Self::ArchiveTask => "archive",
            Self::SendMessage => "message-square",
            Self::OpenWorkspace => "folder-plus",
            Self::CloseWorkspace => "folder",
        }
    }
}

/// Snapshot of a queued request for UI rendering, tooltips, and debug dumps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRequestSummary {
    pub id: u64,
    pub created_at: Instant,
    pub kind: RequestKind,
    pub title: String,
    pub requester: String,
    pub repository: Option<String>,
    /// What it asks for, whole: a message's text, a task's brief. Whoever
    /// shows less of it says so.
    pub summary: Option<String>,
    pub review_label: &'static str,
    pub approve_label: Option<&'static str>,
    pub decline_label: &'static str,
}

/// Live Finish-ready item derived from an open `TaskFinishView` tab.
#[derive(Clone)]
pub(crate) struct FinishReadyItem {
    pub view: Entity<TaskFinishView>,
    pub info: FinishPendingInfo,
}

/// A queued request or a Finish-ready task, for the headless snapshots.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub(crate) enum InboxPendingItem {
    Request(PendingRequestSummary),
    FinishReady(FinishReadyItem),
}

/// A queued request owned by `AgentRequestQueue`.
pub(crate) struct PendingRequest {
    pub id: u64,
    pub created_at: Instant,
    pub kind: RequestKind,
    pub title: String,
    pub requester: String,
    /// Canonical repository main root (or folder path), for sidebar collapsed
    /// repo attention badges.
    pub repository: Option<String>,
    pub summary: Option<String>,
    pub review_label: &'static str,
    pub approve_label: Option<&'static str>,
    pub decline_label: &'static str,
    /// `(sender_pane, target_folder)` for `SendMessage` requests so allowing
    /// further messages from a sender to a target can auto-approve matching
    /// queued entries.
    message_key: Option<(String, String)>,
    /// Returns true once the waiting RPC caller has disconnected.
    is_cancelled: Box<dyn Fn() -> bool>,
    /// Invoked if the request is pruned because its caller disconnected.
    on_disconnect: Option<Box<dyn FnOnce()>>,
    /// Invoked if the request is dropped while still pending (window closed).
    on_window_close: Option<Box<dyn FnOnce()>>,
    review: Option<RequestAction>,
    approve: Option<RequestAction>,
    decline: Option<RequestAction>,
}

impl PendingRequest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        kind: RequestKind,
        title: String,
        requester: String,
        repository: Option<String>,
        summary: Option<String>,
        review_label: &'static str,
        approve_label: Option<&'static str>,
        decline_label: &'static str,
        is_cancelled: impl Fn() -> bool + 'static,
        review: RequestAction,
        approve: Option<RequestAction>,
        decline: RequestAction,
        on_window_close: impl FnOnce() + 'static,
    ) -> Self {
        Self {
            id: 0,
            created_at: Instant::now(),
            kind,
            title,
            requester,
            repository: repository.map(|r| task_registry::canonical(&r)),
            summary,
            review_label,
            approve_label,
            decline_label,
            message_key: None,
            is_cancelled: Box::new(is_cancelled),
            on_disconnect: None,
            on_window_close: Some(Box::new(on_window_close)),
            review: Some(review),
            approve,
            decline: Some(decline),
        }
    }

    pub(crate) fn with_on_disconnect(mut self, f: impl FnOnce() + 'static) -> Self {
        self.on_disconnect = Some(Box::new(f));
        self
    }

    pub(crate) fn with_message_key(mut self, sender_pane: String, target_folder: String) -> Self {
        self.message_key = Some((sender_pane, target_folder));
        self
    }

    fn summary(&self) -> PendingRequestSummary {
        PendingRequestSummary {
            id: self.id,
            created_at: self.created_at,
            kind: self.kind,
            title: self.title.clone(),
            requester: self.requester.clone(),
            repository: self.repository.clone(),
            summary: self.summary.clone(),
            review_label: self.review_label,
            approve_label: self.approve_label,
            decline_label: self.decline_label,
        }
    }

    fn disarm(&mut self) {
        self.on_window_close = None;
        self.on_disconnect = None;
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        if let Some(on_close) = self.on_window_close.take() {
            on_close();
        }
    }
}

/// Window-scoped queue of non-modal agent approval requests.
#[derive(Default)]
pub(crate) struct AgentRequestQueue {
    next_id: u64,
    revision: u64,
    items: Vec<PendingRequest>,
}

impl AgentRequestQueue {
    pub(crate) fn enqueue(&mut self, mut request: PendingRequest) -> u64 {
        self.next_id += 1;
        request.id = self.next_id;
        let id = request.id;
        self.items.push(request);
        self.revision += 1;
        id
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn summaries(&self) -> Vec<PendingRequestSummary> {
        self.items.iter().map(PendingRequest::summary).collect()
    }

    pub(crate) fn first_id(&self) -> Option<u64> {
        self.items.first().map(|r| r.id)
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.items.iter().any(|r| r.id == id)
    }

    pub(crate) fn count_for_repository(&self, repo_canonical: &str) -> usize {
        self.items
            .iter()
            .filter(|r| r.repository.as_deref() == Some(repo_canonical))
            .count()
    }

    /// Remove requests whose caller has disconnected (`is_cancelled()`).
    /// Returns the IDs of all pruned entries.
    pub(crate) fn prune_disconnected_ids(&mut self) -> Vec<u64> {
        let mut pruned = Vec::new();
        let mut kept = Vec::with_capacity(self.items.len());
        for mut item in self.items.drain(..) {
            if (item.is_cancelled)() {
                pruned.push(item.id);
                item.on_window_close = None;
                if let Some(on_disconnect) = item.on_disconnect.take() {
                    on_disconnect();
                }
            } else {
                kept.push(item);
            }
        }
        self.items = kept;
        if !pruned.is_empty() {
            self.revision += 1;
        }
        pruned
    }

    /// Remove requests whose caller has disconnected (`is_cancelled()`).
    /// Returns true if any entries were pruned.
    pub(crate) fn prune_disconnected(&mut self) -> bool {
        !self.prune_disconnected_ids().is_empty()
    }

    pub(crate) fn take_review(&mut self, id: u64) -> Option<RequestAction> {
        let idx = self.items.iter().position(|r| r.id == id)?;
        let mut item = self.items.remove(idx);
        item.disarm();
        self.revision += 1;
        item.review.take()
    }

    pub(crate) fn take_approve(&mut self, id: u64) -> Option<RequestAction> {
        let idx = self
            .items
            .iter()
            .position(|r| r.id == id && r.approve.is_some())?;
        let mut item = self.items.remove(idx);
        item.disarm();
        self.revision += 1;
        item.approve.take()
    }

    pub(crate) fn take_decline(&mut self, id: u64) -> Option<RequestAction> {
        let idx = self.items.iter().position(|r| r.id == id)?;
        let mut item = self.items.remove(idx);
        item.disarm();
        self.revision += 1;
        item.decline.take()
    }

    /// Take up to `limit` pending `SendMessage` approve actions matching
    /// `(sender_pane, target_folder)` in FIFO order (skipping disconnected
    /// callers), disarming their window-close hooks and returning `(id, action)`.
    pub(crate) fn take_matching_message_approvals(
        &mut self,
        sender_pane: &str,
        target_folder: &str,
        limit: usize,
    ) -> Vec<(u64, RequestAction)> {
        if limit == 0 {
            return Vec::new();
        }
        let mut taken = Vec::new();
        let mut kept = Vec::with_capacity(self.items.len());
        for mut item in self.items.drain(..) {
            let matches = taken.len() < limit
                && item.kind == RequestKind::SendMessage
                && item
                    .message_key
                    .as_ref()
                    .is_some_and(|(s, t)| s == sender_pane && t == target_folder)
                && !(item.is_cancelled)()
                && item.approve.is_some();
            if matches {
                let id = item.id;
                item.disarm();
                if let Some(approve) = item.approve.take() {
                    taken.push((id, approve));
                }
            } else {
                kept.push(item);
            }
        }
        self.items = kept;
        if !taken.is_empty() {
            self.revision += 1;
        }
        taken
    }
}

/// Whether agent approval prompts queue in the Agents menu (`"inbox"`,
/// default) rather than popping modal dialogs immediately (`"modal"`).
pub(crate) fn uses_inbox_prompts(cx: &App) -> bool {
    SettingsStore::get(cx).agent_request_prompts != "modal"
}

impl Workbench {
    /// Enqueue an agent request in this window without stealing focus, post a
    /// non-blocking top-right toast, bump activity, and refresh chrome + badge.
    pub(crate) fn enqueue_agent_request(
        &mut self,
        request: PendingRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let title = request.title.clone();
        let detail = match &request.summary {
            Some(summary) if !summary.is_empty() => format!(
                "{} — {}",
                request.requester,
                crate::agents::activity::shown_text(summary, 120)
            ),
            _ => request.requester.clone(),
        };
        let decline_label = request.decline_label;
        let id = self.agent_requests.enqueue(request);
        self.ensure_request_pruner(window, cx);
        crate::agents::messages::bump_activity();
        gpui_kit::App::defer(cx, crate::settings::badge::update);
        cx.notify();

        let review_wb = cx.entity().downgrade();
        let review_run: crate::tasks::Run = Rc::new(move |window, cx| {
            let _ = review_wb.update(cx, |w, cx| {
                w.review_agent_request(id, window, cx);
            });
        });
        let decline_wb = cx.entity().downgrade();
        let decline_run: crate::tasks::Run = Rc::new(move |window, cx| {
            let _ = decline_wb.update(cx, |w, cx| {
                w.decline_agent_request(id, window, cx);
            });
        });
        let toast = crate::ui::toasts::Toast::info(detail)
            .title(title)
            .action("Review", review_run)
            .action(decline_label, decline_run);
        self.toast_unless_listed(RowKey::Request(id), toast, window, cx);
        id
    }

    /// Show `toast` unless the user already sees what it's about as a row of
    /// Agent Activity or the Agents menu, or the request is no longer pending.
    /// Looked at once this window's state is free to be read.
    pub(crate) fn toast_unless_listed(
        &mut self,
        row: RowKey,
        toast: crate::ui::toasts::Toast,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workbench = cx.entity();
        window.defer(cx, move |window, cx| {
            let still_pending = match &row {
                RowKey::Request(id) => workbench.read(cx).agent_requests.contains(*id),
                _ => true,
            };
            if still_pending && !Self::activity_shows_row(&workbench, &row, window, cx) {
                crate::ui::toasts::show(window, cx, toast.about(row));
            }
        });
    }

    fn prune_disconnected_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pruned = self.agent_requests.prune_disconnected_ids();
        if pruned.is_empty() {
            return false;
        }
        for id in pruned {
            crate::ui::toasts::dismiss_about(&RowKey::Request(id), window, cx);
        }
        crate::agents::messages::bump_activity();
        gpui_kit::App::defer(cx, crate::settings::badge::update);
        cx.notify();
        true
    }

    fn ensure_request_pruner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_request_pruner.is_some() {
            return;
        }
        self.agent_request_pruner = Some(cx.spawn_in(window, async move |workbench, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let keep = workbench.update_in(cx, |w, window, cx| {
                w.prune_disconnected_requests(window, cx);
                if w.agent_requests.is_empty() {
                    w.agent_request_pruner = None;
                    false
                } else {
                    true
                }
            });
            if !matches!(keep, Ok(true)) {
                break;
            }
        }));
    }

    /// Open the Review sheet/dialog for queued request `id`.
    pub(crate) fn review_agent_request(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.prune_disconnected_requests(window, cx);
        let Some(action) = self.agent_requests.take_review(id) else {
            return false;
        };
        crate::ui::toasts::dismiss_about(&RowKey::Request(id), window, cx);
        crate::agents::messages::bump_activity();
        gpui_kit::App::defer(cx, crate::settings::badge::update);
        cx.notify();
        action(self, window, cx);
        true
    }

    /// 1-click approve queued request `id` (if eligible).
    pub(crate) fn approve_agent_request(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.prune_disconnected_requests(window, cx);
        let Some(action) = self.agent_requests.take_approve(id) else {
            return false;
        };
        crate::ui::toasts::dismiss_about(&RowKey::Request(id), window, cx);
        crate::agents::messages::bump_activity();
        gpui_kit::App::defer(cx, crate::settings::badge::update);
        cx.notify();
        action(self, window, cx);
        true
    }

    /// Decline queued request `id`.
    pub(crate) fn decline_agent_request(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.prune_disconnected_requests(window, cx);
        let Some(action) = self.agent_requests.take_decline(id) else {
            return false;
        };
        crate::ui::toasts::dismiss_about(&RowKey::Request(id), window, cx);
        crate::agents::messages::bump_activity();
        gpui_kit::App::defer(cx, crate::settings::badge::update);
        cx.notify();
        action(self, window, cx);
        true
    }

    /// Auto-approve queued `SendMessage` requests matching `(sender_pane,
    /// target_folder)` up to `limit` remaining messages in the current turn.
    pub(crate) fn approve_allowed_messages(
        &mut self,
        sender_pane: &str,
        target_folder: &str,
        limit: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        self.prune_disconnected_requests(window, cx);
        let actions =
            self.agent_requests
                .take_matching_message_approvals(sender_pane, target_folder, limit);
        let count = actions.len();
        if count > 0 {
            for (id, _) in &actions {
                crate::ui::toasts::dismiss_about(&RowKey::Request(*id), window, cx);
            }
            crate::agents::messages::bump_activity();
            gpui_kit::App::defer(cx, crate::settings::badge::update);
            cx.notify();
            for (_, action) in actions {
                action(self, window, cx);
            }
        }
        count
    }

    /// Live `TaskFinishView` tabs in this window waiting for the user to land,
    /// clean up, trust settings, choose a landing method, or recover from a
    /// background failure.
    pub(crate) fn finish_ready_items(&self, cx: &App) -> Vec<FinishReadyItem> {
        let mut items = Vec::new();
        for workspace in &self.workspaces {
            for surface in workspace.all_surfaces() {
                if let Surface::TaskFinish(view) = surface {
                    if let Some(info) = view.read(cx).pending_info() {
                        items.push(FinishReadyItem {
                            view: view.clone(),
                            info,
                        });
                    }
                }
            }
        }
        items
    }

    /// The queued requests and Finish-ready items together, for the headless
    /// snapshots' actions.
    #[cfg(debug_assertions)]
    pub(crate) fn pending_inbox_items(&self, cx: &App) -> Vec<InboxPendingItem> {
        let mut items: Vec<InboxPendingItem> = self
            .agent_requests
            .summaries()
            .into_iter()
            .map(InboxPendingItem::Request)
            .collect();
        for finish in self.finish_ready_items(cx) {
            items.push(InboxPendingItem::FinishReady(finish));
        }
        items
    }

    /// Command: `review_next_agent_request` ("Review Next Agent Request").
    pub(crate) fn review_next_agent_request(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prune_disconnected_requests(window, cx);
        if let Some(id) = self.agent_requests.first_id() {
            self.review_agent_request(id, window, cx);
            return;
        }
        if let Some(finish) = self.finish_ready_items(cx).into_iter().next() {
            self.reveal_finish_tab(&finish.view, window, cx);
            return;
        }
        self.set_notice("No pending agent requests.".into(), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn dummy_request(
        title: &str,
        cancelled: Rc<Cell<bool>>,
        closed_flag: Rc<Cell<bool>>,
        disconnected_flag: Rc<Cell<bool>>,
        with_approve: bool,
    ) -> PendingRequest {
        let c = cancelled.clone();
        let cl = closed_flag.clone();
        let dc = disconnected_flag.clone();
        let approve: Option<RequestAction> = if with_approve {
            Some(Box::new(|_, _, _| {}))
        } else {
            None
        };
        PendingRequest::new(
            RequestKind::NewTask,
            title.into(),
            "Claude Code".into(),
            Some("/repo".into()),
            Some("Brief".into()),
            "Review…",
            with_approve.then_some("Approve"),
            "Decline",
            move || c.get(),
            Box::new(|_, _, _| {}),
            approve,
            Box::new(|_, _, _| {}),
            move || cl.set(true),
        )
        .with_on_disconnect(move || dc.set(true))
    }

    #[test]
    fn enqueue_take_approve_decline_and_disconnect_pruning() {
        let mut queue = AgentRequestQueue::default();
        let c1 = Rc::new(Cell::new(false));
        let cl1 = Rc::new(Cell::new(false));
        let dc1 = Rc::new(Cell::new(false));
        let id1 = queue.enqueue(dummy_request(
            "Task 1",
            c1.clone(),
            cl1.clone(),
            dc1.clone(),
            true,
        ));

        let c2 = Rc::new(Cell::new(false));
        let cl2 = Rc::new(Cell::new(false));
        let dc2 = Rc::new(Cell::new(false));
        let id2 = queue.enqueue(dummy_request(
            "Task 2",
            c2.clone(),
            cl2.clone(),
            dc2.clone(),
            false,
        ));

        let c3 = Rc::new(Cell::new(false));
        let cl3 = Rc::new(Cell::new(false));
        let dc3 = Rc::new(Cell::new(false));
        let id3 = queue.enqueue(dummy_request(
            "Task 3",
            c3.clone(),
            cl3.clone(),
            dc3.clone(),
            true,
        ));

        assert_eq!(queue.len(), 3);
        assert_eq!(queue.summaries().len(), 3);
        assert_eq!(queue.first_id(), Some(id1));

        // 1-click approve fails on ineligible request id2 without removing it.
        assert!(queue.take_approve(id2).is_none());
        assert_eq!(queue.len(), 3);

        // 1-click approve succeeds on id1 and disarms on_window_close.
        assert!(queue.take_approve(id1).is_some());
        assert!(!cl1.get());
        assert!(!dc1.get());
        assert_eq!(queue.len(), 2);

        // Disconnected caller on id3 is pruned automatically and its ID is returned.
        assert!(queue.contains(id3));
        c3.set(true);
        assert_eq!(queue.prune_disconnected_ids(), vec![id3]);
        assert!(!queue.contains(id3));
        assert!(dc3.get());
        assert!(!cl3.get());
        assert_eq!(queue.len(), 1);
        assert!(!queue.prune_disconnected());

        // Decline id2 disarms on_window_close.
        assert!(queue.take_decline(id2).is_some());
        assert!(!cl2.get());
        assert!(queue.is_empty());

        // Dropping the queue with a pending item invokes on_window_close.
        let c4 = Rc::new(Cell::new(false));
        let cl4 = Rc::new(Cell::new(false));
        let dc4 = Rc::new(Cell::new(false));
        queue.enqueue(dummy_request("Task 4", c4, cl4.clone(), dc4.clone(), true));
        drop(queue);
        assert!(cl4.get());
        assert!(!dc4.get());
    }

    fn dummy_message_request(
        title: &str,
        sender: &str,
        target: &str,
        cancelled: Rc<Cell<bool>>,
        closed_flag: Rc<Cell<bool>>,
    ) -> PendingRequest {
        let c = cancelled.clone();
        let cl = closed_flag.clone();
        PendingRequest::new(
            RequestKind::SendMessage,
            title.into(),
            "Claude Code".into(),
            Some("/repo".into()),
            Some("hello".into()),
            "Review…",
            Some("Send"),
            "Decline",
            move || c.get(),
            Box::new(|_, _, _| {}),
            Some(Box::new(|_, _, _| {})),
            Box::new(|_, _, _| {}),
            move || cl.set(true),
        )
        .with_message_key(sender.into(), target.into())
    }

    #[test]
    fn matching_message_approvals_respect_sender_target_and_turn_limit() {
        let mut queue = AgentRequestQueue::default();
        let ok = Rc::new(Cell::new(false));
        let gone = Rc::new(Cell::new(true));
        let cl1 = Rc::new(Cell::new(false));
        let cl2 = Rc::new(Cell::new(false));
        let cl3 = Rc::new(Cell::new(false));
        let cl_other = Rc::new(Cell::new(false));
        let cl_task = Rc::new(Cell::new(false));

        let m1_id = queue.enqueue(dummy_message_request(
            "m1",
            "pane-a",
            "/repo/t1",
            ok.clone(),
            cl1.clone(),
        ));
        // Disconnected matching request is skipped.
        queue.enqueue(dummy_message_request(
            "m-gone",
            "pane-a",
            "/repo/t1",
            gone,
            Rc::new(Cell::new(false)),
        ));
        // Different target stays queued.
        queue.enqueue(dummy_message_request(
            "m-other",
            "pane-a",
            "/repo/t2",
            ok.clone(),
            cl_other.clone(),
        ));
        // Different kind stays queued.
        queue.enqueue(dummy_request(
            "NewTask",
            ok.clone(),
            cl_task.clone(),
            Rc::new(Cell::new(false)),
            true,
        ));
        let m2_id = queue.enqueue(dummy_message_request(
            "m2",
            "pane-a",
            "/repo/t1",
            ok.clone(),
            cl2.clone(),
        ));
        // Third matching message exceeds limit=2 and stays queued.
        queue.enqueue(dummy_message_request(
            "m3",
            "pane-a",
            "/repo/t1",
            ok.clone(),
            cl3.clone(),
        ));

        let taken = queue.take_matching_message_approvals("pane-a", "/repo/t1", 2);
        let taken_ids: Vec<u64> = taken.iter().map(|(id, _)| *id).collect();
        assert_eq!(taken_ids, vec![m1_id, m2_id]);
        assert!(!cl1.get(), "disarmed on approve");
        assert!(!cl2.get(), "disarmed on approve");

        let remaining_titles: Vec<String> =
            queue.summaries().into_iter().map(|s| s.title).collect();
        assert_eq!(remaining_titles, vec!["m-gone", "m-other", "NewTask", "m3"]);

        // Disconnected entry pruned cleanly, leaving m-other, NewTask, m3.
        assert!(queue.prune_disconnected());
        let remaining_titles: Vec<String> =
            queue.summaries().into_iter().map(|s| s.title).collect();
        assert_eq!(remaining_titles, vec!["m-other", "NewTask", "m3"]);

        drop(queue);
        assert!(cl_other.get());
        assert!(cl_task.get());
        assert!(cl3.get());
    }
}
