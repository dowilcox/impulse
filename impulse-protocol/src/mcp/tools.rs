//! The tools `impulse mcp` offers agents. Each one is a control request the
//! `impulse` command-line tool can also send (`list_tasks` is `impulse
//! tasks`, `create_task` is `impulse tasks new`), so the app answers both
//! the same way; this file only names them, describes them to the agent and
//! turns their arguments into requests.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use crate::args::absolute;
use crate::control::{ControlRequest, BRIEF_LIMIT};
use crate::json;

/// A tool's arguments, as the agent sent them.
pub type Arguments = Map<String, Value>;

type MakeRequest = fn(&Arguments, &McpContext) -> Result<ControlRequest, McpToolError>;

pub struct McpTool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: String,
    pub input_schema: Value,
    /// Changes nothing (MCP's `readOnlyHint`).
    pub read_only: bool,
    /// May remove or overwrite something (`destructiveHint`); every such
    /// tool asks you in Impulse first.
    pub destructive: bool,
    /// Calling it twice with the same arguments does no more than once.
    pub idempotent: bool,
    /// Waits for something (an agent to stop, you to answer a sheet), so
    /// the server reports progress while it does.
    pub waits: bool,
    make_request: MakeRequest,
}

/// Who is calling: the pane's token and the server's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpContext {
    pub token: Option<String>,
    pub cwd: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolError(pub String);

impl McpTool {
    /// How `tools/list` describes it.
    pub fn listing(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.input_schema,
            // No outputSchema: with one, clients reject a result without
            // structured content, and some answers are only text (an older
            // app's, or "Done.").
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.read_only,
                "destructiveHint": self.destructive,
                "idempotentHint": self.idempotent,
                "openWorldHint": false,
            },
        })
    }

    pub fn request(
        &self,
        arguments: &Arguments,
        context: &McpContext,
    ) -> Result<ControlRequest, McpToolError> {
        let mut request = (self.make_request)(arguments, context)?;
        // Another repository's tasks, for the tools that take `repository`.
        if self.input_schema["properties"].get("repository").is_some() {
            if let Some(repository) = json::string(arguments.get("repository"))
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                if !std::path::Path::new(repository).is_absolute() {
                    return Err(McpToolError(
                        "repository is the absolute path of one of its checkouts.".into(),
                    ));
                }
                request
                    .arguments
                    .insert("repository".into(), repository.to_string());
            }
        }
        Ok(request)
    }
}

/// The longest `wait_for_task` waits by default and at most, in seconds.
/// The default stays under the MCP SDKs' 60-second request timeout, for
/// agents that don't let progress extend it.
pub const DEFAULT_WAIT: i64 = 50;
pub const MAX_WAIT: i64 = 600;

/// The tools, in the order `tools/list` gives them.
pub fn all() -> &'static [McpTool] {
    static TOOLS: OnceLock<Vec<McpTool>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let mut tools = tasks();
        tools.extend(extras());
        tools.extend(context());
        tools.extend(window());
        tools.extend(task_actions());
        tools
    })
}

pub fn named(name: &str) -> Option<&'static McpTool> {
    all().iter().find(|tool| tool.name == name)
}

// MARK: Tasks

fn tasks() -> Vec<McpTool> {
    vec![
        Tool::new(
            "list_tasks",
            "List tasks",
            "The repository's workspaces (yours, or another one's with `repository`): its main checkout and \
             every task (a branch in its own worktree folder) Impulse made, with each one's branch, base, how far ahead and behind its base it is, its agent and \
             that agent's state (working, needs input, finished, idle), how many files are uncommitted, and the files it \
             changes that your workspace changes too. Yours is marked isCaller; the main checkout isMainCheckout, \
             named after its folder. Check it before merging a branch or making sweeping edits: another agent may \
             be working on the same files.",
        )
        .any_repository()
        .read_only()
        .build(|_, context| Ok(request("tasks", context, &[], false))),
        Tool::new(
            "get_task",
            "Look at a task",
            "One workspace in detail: what list_tasks says about it, plus the files it changes against its base, \
             its commits ahead of its base, whether it's merged into its base (squash merges included), its slot \
             and port values, the brief it was started with, and its agents with their terminals' ids. Name it by \
             its folder or branch, as list_tasks shows (the main checkout by its listed name). For a task that has \
             been archived, it says when, what it was merged into, and whether its branch is kept.",
        )
        .property("task", string(TASK))
        .any_repository()
        .required(&["task"])
        .read_only()
        .build(|arguments, context| {
            let task = required("task", arguments)?;
            Ok(request("tasks", context, &[("show", task)], false))
        }),
        Tool::new(
            "wait_for_task",
            "Wait for a task's agent",
            "Wait until no agent is working (or waiting for input) in a task or the main checkout, and every \
             message sent to it is answered, so its branch has stopped moving before you merge it, or a reply to \
             your send_to_task is in. Answers when that happens or when timeout_seconds pass, saying which, with \
             each agent's state (finished, idle, needs input); call it again to keep waiting, and keep \
             timeout_seconds below your MCP client's own request timeout (for example under 180s in agy). Give \
             several in `tasks` to wait for whichever stops first. A task in another repository is named by its \
             folder's absolute path (as list_workspaces shows it), and so is another repository's main checkout. \
             It doesn't wait on an agent that is itself waiting on you: then it answers at once and says so.",
        )
        .property("task", string(TASK))
        .property(
            "tasks",
            json!({
                "type": "array",
                "items": {"type": "string"},
                "description": "Several tasks, as `task` names one (or absolute paths, in any repository): it answers when the first of them stops.",
            }),
        )
        .property("main", main_property())
        .any_repository()
        .property("timeout_seconds", timeout_property())
        .read_only()
        .waits()
        .build(|arguments, context| {
            let mut names: Vec<String> = json::string(arguments.get("task"))
                .into_iter()
                .map(str::to_string)
                .collect();
            if let Some(Value::Array(tasks)) = arguments.get("tasks") {
                for task in tasks {
                    let Some(task) = task.as_str() else {
                        return Err(McpToolError("tasks holds task names or paths.".into()));
                    };
                    names.push(task.to_string());
                }
            }
            let names: Vec<String> = names
                .iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect();
            if names.iter().any(|name| name.contains('\n')) {
                return Err(McpToolError("A task's name can't hold a line break.".into()));
            }
            let main = json::bool(arguments.get("main")) == Some(true);
            if names.is_empty() && !main {
                return Err(McpToolError(
                    "task or tasks is required (or main for the main checkout).".into(),
                ));
            }
            let mut values = vec![("wait", names.join("\n"))];
            if main {
                values.push(("main", "1".to_string()));
            }
            values.push(("timeout", timeout(arguments).to_string()));
            Ok(request("tasks", context, &values, true))
        }),
        Tool::new(
            "send_to_task",
            "Message another task's agent",
            "Send a message to the agent running in a task, or in the main checkout, and optionally wait for its \
             reply: follow-up work after reviewing a task, a question for the agent that coordinates from the main \
             checkout. The agent gets it with a line saying it's from you, through Impulse. Impulse asks the user \
             first unless they allowed it; while it's asking about another message, yours waits its turn (send \
             several at once and they're asked about one after another, or go without asking once the user allows \
             you). It answers with the message's id and whether it was delivered, queued (and why) or declined. \
             An agent create_task started on a brief needs no message to begin: one sent before the brief has \
             started waits for it. By default the message reaches a working agent once it has finished; `now` \
             gives it to the agent as soon as its current tool calls finish (where the agent can take it that \
             way). The reply is the agent's last message at the end of the turn that handles it: wait for it \
             here, or later with get_task_reply. Name the task by its folder or branch, or the main checkout by \
             its name in list_tasks or `main`; in another repository, by its folder's path or with \
             `repository`. Any agent but your own terminal.",
        )
        .property("task", string(TASK))
        .property("main", main_property())
        .property(
            "message",
            string("What to tell the agent (at most 16 KB). Say what you need back: its reply comes to you."),
        )
        .any_repository()
        .property(
            "now",
            json!({"type": "boolean", "description": "Deliver it as soon as the agent's current tool calls finish, instead of when it's done."}),
        )
        .property(
            "pane",
            string("Which agent, when the workspace runs more than one: its terminal's id from get_task."),
        )
        .property(
            "wait",
            json!({"type": "boolean", "description": "Wait for the reply (up to timeout_seconds)."}),
        )
        .property("timeout_seconds", timeout_property())
        .required(&["message"])
        .waits()
        .build(|arguments, context| {
            let mut values = target(arguments, "send")?;
            let message = json::string(arguments.get("message")).unwrap_or_default();
            if message.trim().is_empty() {
                return Err(McpToolError("message is required.".into()));
            }
            if message.len() > BRIEF_LIMIT {
                return Err(McpToolError("The message holds more than 16 KB.".into()));
            }
            values.push(("message", message.to_string()));
            if json::bool(arguments.get("now")) == Some(true) {
                values.push(("now", "1".to_string()));
            }
            if let Some(pane) = json::string(arguments.get("pane")).filter(|p| !p.trim().is_empty()) {
                values.push(("pane", pane.trim().to_string()));
            }
            if json::bool(arguments.get("wait")) == Some(true) {
                values.push(("waitReply", "1".to_string()));
                values.push(("timeout", timeout(arguments).to_string()));
            }
            Ok(request("tasks", context, &values, true))
        }),
        Tool::new(
            "get_task_reply",
            "Read a task agent's reply",
            "The reply to the last message you sent a task's agent (or the main checkout's) with send_to_task: \
             its last message at the end of the turn that handled yours. If it hasn't answered yet, it says so \
             (and how far the message got) rather than giving older text; with `wait`, it waits for the reply up \
             to timeout_seconds. Replies are saved in the repository, so the last one each workspace gave yours is \
             still there after Impulse restarts, or when you ask from another terminal of your workspace: it says \
             when the answer comes from there.",
        )
        .property("task", string(TASK))
        .property("main", main_property())
        .property(
            "wait",
            json!({"type": "boolean", "description": "Wait for the reply when it hasn't come yet."}),
        )
        .any_repository()
        .property("timeout_seconds", timeout_property())
        .read_only()
        .waits()
        .build(|arguments, context| {
            let mut values = target(arguments, "reply")?;
            if json::bool(arguments.get("wait")) == Some(true) {
                values.push(("waitReply", "1".to_string()));
                values.push(("timeout", timeout(arguments).to_string()));
            }
            let wait = values.iter().any(|(key, _)| *key == "waitReply");
            Ok(request("tasks", context, &values, wait))
        }),
        Tool::new(
            "subscribe_task",
            "Subscribe to a task's lifecycle notes",
            "Subscribe (or unsubscribe) your terminal's agent to automatic Impulse notes about a task (or the \
             main checkout with `task: \"main\"`): when its turn finishes without messaging you, fails, pauses on \
             a permission or input prompt, reaches Ready to finish, exits, or is archived. An agent that calls \
             create_task is subscribed automatically to all events; use this to follow another task or narrow \
             which events wake you. Subscriptions that would form a wait/follower cycle are refused.",
        )
        .property("task", string(TASK))
        .property(
            "events",
            json!({
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": ["turn_end", "failed", "needs_input", "finish_ready", "exited", "archived"]
                },
                "description": "Which lifecycle events to receive notes for (default: all six).",
            }),
        )
        .property(
            "unsubscribe",
            json!({
                "type": "boolean",
                "description": "Remove your subscription (or remove only the listed `events`).",
            }),
        )
        .any_repository()
        .required(&["task"])
        .idempotent()
        .build(|arguments, context| {
            let task = required("task", arguments)?;
            if task.contains('\n') {
                return Err(McpToolError("A task's name can't hold a line break.".into()));
            }
            let mut values = if task == "main" {
                vec![("subscribe", String::new()), ("main", "1".to_string())]
            } else {
                vec![("subscribe", task)]
            };
            if let Some(raw_events) = arguments.get("events") {
                let Some(items) = raw_events.as_array() else {
                    return Err(McpToolError("events must be an array of event names.".into()));
                };
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    let Some(name) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        return Err(McpToolError("events holds non-empty event names.".into()));
                    };
                    if !valid_subscription_event(name) {
                        return Err(McpToolError(format!(
                            "Unknown subscription event '{name}' (expected turn_end, failed, needs_input, finish_ready, exited or archived)."
                        )));
                    }
                    parsed.push(name.to_string());
                }
                if !parsed.is_empty() {
                    values.push(("events", parsed.join(",")));
                }
            }
            if json::bool(arguments.get("unsubscribe")) == Some(true) {
                values.push(("unsubscribe", "1".to_string()));
            }
            Ok(request("tasks", context, &values, false))
        }),
        Tool::new(
            "poll_agent_events",
            "Poll structured agent lifecycle events",
            "Read structured hook and task lifecycle events since `cursor` from Impulse's 500-event ring buffer \
             (TurnStarted, TurnFinished, TurnFailed, NeedsInput, InputResolved, SubagentStarted, SubagentStopped, \
             TaskCreated, TaskFinishReady, TaskArchived, FileOverlap, AgentExited), optionally filtered to \
             specific `tasks` or `events`. With `wait: true`, waits up to `timeout_seconds` and returns as soon \
             as a matching event arrives. Pass the returned `cursor` on the next call to continue without gaps.",
        )
        .property(
            "cursor",
            json!({
                "type": "integer",
                "minimum": 0,
                "description": "Return events strictly after this cursor (0 or omitted returns retained events).",
            }),
        )
        .property(
            "tasks",
            json!({
                "type": "array",
                "items": {"type": "string"},
                "description": "Optional task names, `main`, or workspace paths to filter to.",
            }),
        )
        .property(
            "events",
            json!({
                "type": "array",
                "items": {"type": "string"},
                "description": "Optional event kinds to include (snake_case or PascalCase, e.g. turn_finished / TurnFinished, needs_input / NeedsInput).",
            }),
        )
        .property(
            "wait",
            json!({
                "type": "boolean",
                "description": "Long-poll until at least one matching event arrives (up to timeout_seconds).",
            }),
        )
        .property("timeout_seconds", timeout_property())
        .any_repository()
        .read_only()
        .waits()
        .build(|arguments, context| {
            let mut values = vec![("events", "1".to_string())];
            if let Some(cursor_val) = arguments.get("cursor") {
                let Some(cursor) = json::int(Some(cursor_val)).filter(|c| *c >= 0) else {
                    return Err(McpToolError("cursor must be a non-negative integer.".into()));
                };
                values.push(("cursor", cursor.to_string()));
            }
            if let Some(raw_tasks) = arguments.get("tasks") {
                let Some(items) = raw_tasks.as_array() else {
                    return Err(McpToolError("tasks must be an array of task names or paths.".into()));
                };
                let mut names = Vec::new();
                let mut main = false;
                for item in items {
                    let Some(name) = item.as_str().map(str::trim) else {
                        return Err(McpToolError("tasks holds task names or paths.".into()));
                    };
                    if name.is_empty() {
                        continue;
                    }
                    if name.contains('\n') {
                        return Err(McpToolError("A task's name can't hold a line break.".into()));
                    }
                    if name == "main" {
                        main = true;
                    } else {
                        names.push(name.to_string());
                    }
                }
                if !names.is_empty() {
                    values.push(("eventTasks", names.join("\n")));
                }
                if main {
                    values.push(("main", "1".to_string()));
                }
            }
            if let Some(raw_events) = arguments.get("events") {
                let Some(items) = raw_events.as_array() else {
                    return Err(McpToolError("events must be an array of event kinds.".into()));
                };
                let mut kinds = Vec::with_capacity(items.len());
                for item in items {
                    let Some(kind) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        return Err(McpToolError("events holds non-empty event kind names.".into()));
                    };
                    if !valid_lifecycle_event_kind(kind) {
                        return Err(McpToolError(format!(
                            "Unknown event kind '{kind}' (expected TurnStarted, TurnFinished, TurnFailed, NeedsInput, InputResolved, SubagentStarted, SubagentStopped, TaskCreated, TaskFinishReady, TaskArchived, FileOverlap or AgentExited)."
                        )));
                    }
                    kinds.push(kind.to_string());
                }
                if !kinds.is_empty() {
                    values.push(("eventKinds", kinds.join(",")));
                }
            }
            let wait = json::bool(arguments.get("wait")) == Some(true);
            if wait {
                values.push(("waitEvents", "1".to_string()));
                values.push(("timeout", timeout(arguments).to_string()));
            }
            Ok(request("tasks", context, &values, wait))
        }),
    ]
}

/// How the task tools describe `task`.
const TASK: &str = "The task's folder name or branch, as list_tasks shows it; the main checkout's name (or `main`) for the main checkout. Or the absolute path of its folder, in any repository.";

/// How finish_task and archive_task describe `task`.
const TASK_ONLY: &str =
    "The task's folder name or branch, or the absolute path of its folder, in any repository.";

/// How the task tools describe `repository`.
const REPOSITORY: &str = "Another repository than yours: the absolute path of its main checkout or of any of its tasks' folders (as list_workspaces shows them). Names and `main` then mean its tasks and its main checkout.";

fn main_property() -> Value {
    json!({"type": "boolean", "description": "The repository's main checkout, whatever it's called (instead of task)."})
}

fn timeout_property() -> Value {
    json!({
        "type": "integer", "minimum": 1, "maximum": MAX_WAIT,
        "description": format!("How long to wait at most (default {DEFAULT_WAIT})."),
    })
}

fn timeout(arguments: &Arguments) -> i64 {
    json::int(arguments.get("timeout_seconds"))
        .unwrap_or(DEFAULT_WAIT)
        .clamp(1, MAX_WAIT)
}

/// The workspace a task tool names, under `key` (`wait`, `send`,
/// `reply`): `main`, or `task`.
fn target(
    arguments: &Arguments,
    key: &'static str,
) -> Result<Vec<(&'static str, String)>, McpToolError> {
    if json::bool(arguments.get("main")) == Some(true) {
        if json::string(arguments.get("task")).is_some_and(|t| !t.trim().is_empty()) {
            return Err(McpToolError("Give task or main, not both.".into()));
        }
        return Ok(vec![(key, String::new()), ("main", "1".to_string())]);
    }
    let task = json::string(arguments.get("task"))
        .map(str::trim)
        .filter(|task| !task.is_empty())
        .ok_or_else(|| McpToolError("task is required (or main for the main checkout).".into()))?;
    Ok(vec![(key, task.to_string())])
}

// MARK: Showing you things, status, checkpoints

fn extras() -> Vec<McpTool> {
    vec![
        Tool::new(
            "open_file",
            "Open a file for the user",
            "Open a file in Impulse's editor, in your window, at a line if given: to show the user where \
             something is. It doesn't take focus from another app. The file must exist; a folder opens with \
             open_workspace.",
        )
        .property("path", string("The file, absolute or relative to your working directory."))
        .property("line", json!({"type": "integer", "minimum": 1}))
        .property("column", json!({"type": "integer", "minimum": 1}))
        .required(&["path"])
        .idempotent()
        .build(|arguments, context| {
            let path = required("path", arguments)?;
            let mut values = vec![
                ("path", absolute(&path, &context.cwd)),
                ("background", "1".to_string()),
            ];
            if let Some(line) = json::int(arguments.get("line")).filter(|line| *line > 0) {
                values.push(("line", line.to_string()));
            }
            if let Some(column) = json::int(arguments.get("column")).filter(|column| *column > 0) {
                values.push(("column", column.to_string()));
            }
            Ok(request("open", context, &values, false))
        }),
        Tool::new(
            "open_review",
            "Open Review for the user",
            "Open Impulse's Review on changes in your repository, to hand your work to the user: last-turn \
             (what your last turn changed), uncommitted (default), staged or unstaged.",
        )
        .property(
            "scope",
            json!({
                "type": "string", "enum": ["last-turn", "uncommitted", "staged", "unstaged"],
                "description": "Which changes (default uncommitted).",
            }),
        )
        .idempotent()
        .build(|arguments, context| {
            let scope = json::string(arguments.get("scope")).unwrap_or("uncommitted");
            if !["last-turn", "uncommitted", "staged", "unstaged"].contains(&scope) {
                return Err(McpToolError(
                    "scope must be last-turn, uncommitted, staged or unstaged.".into(),
                ));
            }
            Ok(request(
                "review",
                context,
                &[("scope", scope.to_string()), ("background", "1".to_string())],
                false,
            ))
        }),
        Tool::new(
            "set_status",
            "Report your state",
            "Tell Impulse what you're doing, for your terminal's tab and the agent list: working, waiting (you \
             need the user), done or idle, with a short message. Only for agents without Impulse's hooks; when \
             hooks report your state, they win and this changes nothing.",
        )
        .property(
            "state",
            json!({"type": "string", "enum": ["working", "waiting", "done", "idle"]}),
        )
        .property("message", string("Shown with the state; empty clears it."))
        .required(&["state"])
        .idempotent()
        .build(|arguments, context| {
            let state = required("state", arguments)?;
            if !["working", "waiting", "done", "idle"].contains(&state.as_str()) {
                return Err(McpToolError(
                    "state must be working, waiting, done or idle.".into(),
                ));
            }
            Ok(request(
                "status",
                context,
                &[("state", state), ("message", optional("message", arguments))],
                false,
            ))
        }),
        Tool::new(
            "notify",
            "Notify the user",
            "Flag your terminal for the user's attention and send a desktop notification.",
        )
        .property("title", string("The notification's title."))
        .property("message", string("Its text."))
        .required(&["title"])
        .build(|arguments, context| {
            let title = required("title", arguments)?;
            Ok(request(
                "notify",
                context,
                &[("title", title), ("message", optional("message", arguments))],
                false,
            ))
        }),
        Tool::new(
            "create_checkpoint",
            "Checkpoint the repository",
            "Snapshot the repository (tracked and untracked files, without touching them or the index) under \
             refs/impulse/checkpoints/manual/, before a risky step. Answers with the ref; the user can review or \
             restore it from Impulse.",
        )
        .property("message", string("What the checkpoint is for."))
        .build(|arguments, context| {
            Ok(request(
                "checkpoint",
                context,
                &[("message", optional("message", arguments))],
                false,
            ))
        }),
        Tool::new(
            "list_turns",
            "List your turns",
            "The latest agent turns Impulse recorded in your terminal (10 unless you ask for more), oldest first, \
             and how many earlier ones it left out: when each started and ended, and its start and end checkpoint \
             refs, so `git diff <start> <end>` shows what that turn changed.",
        )
        .property(
            "limit",
            json!({"type": "integer", "minimum": 1, "maximum": 500, "description": "How many of the latest turns (default 10)."}),
        )
        .read_only()
        .build(|arguments, context| {
            let mut values = Vec::new();
            if let Some(limit) = json::int(arguments.get("limit")) {
                values.push(("limit", limit.clamp(1, 500).to_string()));
            }
            Ok(request("turns", context, &values, false))
        }),
    ]
}

// MARK: What Impulse knows about the workspace

fn context() -> Vec<McpTool> {
    vec![
        Tool::new(
            "list_review_comments",
            "List review comments",
            "The user's review comments on this repository's changes, written in Impulse's Review: each one's \
             file and lines, the code it was written on, its text, whether it's outdated (those lines changed \
             since), and whether it's been marked addressed. Use it when asked to address the review.",
        )
        .property(
            "path",
            string("Only this file's comments (absolute or relative to your working directory)."),
        )
        .property(
            "include_outdated",
            json!({"type": "boolean", "description": "Include outdated comments (default true)."}),
        )
        .read_only()
        .build(|arguments, context| {
            let mut values = Vec::new();
            if let Some(path) = json::string(arguments.get("path")).filter(|p| !p.is_empty()) {
                values.push(("path", absolute(path, &context.cwd)));
            }
            if json::bool(arguments.get("include_outdated")) == Some(false) {
                values.push(("current", "1".to_string()));
            }
            Ok(request("comments", context, &values, false))
        }),
        Tool::new(
            "resolve_review_comment",
            "Mark a review comment addressed",
            "Mark a review comment addressed, with a note saying what you did. The comment stays: the user \
             sees your note in Review and accepts it (which deletes the comment) or reopens it.",
        )
        .property("id", string("The comment's id, from list_review_comments."))
        .property("note", string("What you changed, or why you didn't."))
        .required(&["id", "note"])
        .idempotent()
        .build(|arguments, context| {
            let id = required("id", arguments)?;
            let note = required("note", arguments)?;
            Ok(request(
                "comments",
                context,
                &[("resolve", id), ("note", note)],
                false,
            ))
        }),
        Tool::new(
            "get_diagnostics",
            "Get language-server problems",
            "The problems Impulse's language servers report in your workspace (what its Problems panel shows): \
             path, line, column, severity, message, source and code, errors first, at most 200. It names the \
             files whose diagnostics are current; a file it doesn't name is unknown, not clean. It never starts \
             a server: in a folder the user hasn't trusted, none run, and the answer says so.",
        )
        .property(
            "path",
            string("Only this file (absolute or relative to your working directory)."),
        )
        .property(
            "severity",
            json!({
                "type": "string", "enum": ["error", "warning", "info", "hint"],
                "description": "This severity and worse (default: all).",
            }),
        )
        .read_only()
        .build(|arguments, context| {
            let mut values = Vec::new();
            if let Some(path) = json::string(arguments.get("path")).filter(|p| !p.is_empty()) {
                values.push(("path", absolute(path, &context.cwd)));
            }
            if let Some(severity) = json::string(arguments.get("severity")) {
                if !["error", "warning", "info", "hint"].contains(&severity) {
                    return Err(McpToolError(
                        "severity must be error, warning, info or hint.".into(),
                    ));
                }
                values.push(("severity", severity.to_string()));
            }
            Ok(request("problems", context, &values, false))
        }),
        Tool::new(
            "list_command_blocks",
            "List terminal commands",
            "The terminals in your workspace (other than yours, and yours too) with their recent commands: each \
             command's block id, text, folder, exit status, start time and duration, and whether it's still \
             running. No output: get it with get_block_output. Use it to see a dev server, test watcher or build \
             the user runs beside you.",
        )
        .read_only()
        .build(|_, context| Ok(request("blocks", context, &[], false))),
        Tool::new(
            "get_block_output",
            "Get a command's output",
            "One command's output, from list_command_blocks: the last 200 lines by default.",
        )
        .property("block", string("The block's id, from list_command_blocks."))
        .property(
            "lines",
            json!({"type": "integer", "minimum": 1, "maximum": 2000, "description": "Last lines to return (default 200)."}),
        )
        .required(&["block"])
        .read_only()
        .build(|arguments, context| {
            let block = required("block", arguments)?;
            let mut values = vec![("show", block)];
            if let Some(lines) = json::int(arguments.get("lines")) {
                values.push(("lines", lines.clamp(1, 2000).to_string()));
            }
            Ok(request("blocks", context, &values, false))
        }),
        Tool::new(
            "list_unsaved_files",
            "List unsaved files",
            "Files in your workspace open in Impulse's editor with edits the user hasn't saved, and whether each \
             also changed on disk. Don't rewrite one: the user would have to reconcile it with their edits. Ask \
             them to save it first.",
        )
        .read_only()
        .build(|_, context| Ok(request("unsaved", context, &[], false))),
        Tool::new(
            "get_project_config",
            "Get the project's scripts",
            "How this repository is set up and checked, from its Impulse project settings: the check and setup \
             scripts, its actions, the commands to run when dependency files change, the env file's name, and \
             for a task its slot and port values. Only from settings the user has trusted; before that, only \
             what Impulse detected (package manager, lock files, a Compose file).",
        )
        .read_only()
        .build(|_, context| Ok(request("project", context, &[], false))),
    ]
}

// MARK: The window: workspaces, terminals, the editor

/// A workspace named by its folder (a path) or by its listed name (no
/// slash).
fn workspace_value(value: &str, cwd: &str) -> String {
    if value.contains('/') || value.starts_with('.') || value.starts_with('~') {
        absolute(value, cwd)
    } else {
        value.to_string()
    }
}

fn window() -> Vec<McpTool> {
    vec![
        Tool::new(
            "list_workspaces",
            "List the window's workspaces",
            "The workspaces open in your Impulse window, whatever their repository: each one's name, folder, kind \
             (folder, task or scratch), branch, whether it's yours or the one shown, whether Impulse trusts it, its \
             tab and unsaved-file counts, the ports its processes listen on, and its agents with their state and \
             terminal id.",
        )
        .read_only()
        .build(|_, context| Ok(request("workspaces", context, &[], false))),
        Tool::new(
            "open_workspace",
            "Open a folder as a workspace",
            "Open a folder as a workspace in your window's sidebar, for the user to switch to: a project your work \
             spans, say. It opens without taking the window from what the user is looking at unless focus is true, \
             and nothing runs in a folder the user hasn't trusted. A folder that's already open is left as it is.",
        )
        .property("path", string("The folder, absolute or relative to your working directory."))
        .property(
            "focus",
            json!({"type": "boolean", "description": "Show it now, taking the window to it (default false)."}),
        )
        .required(&["path"])
        .idempotent()
        .build(|arguments, context| {
            let path = required("path", arguments)?;
            let mut values = vec![("open", absolute(&path, &context.cwd))];
            if json::bool(arguments.get("focus")) == Some(true) {
                values.push(("focus", "1".to_string()));
            }
            Ok(request("workspaces", context, &values, false))
        }),
        Tool::new(
            "close_workspace",
            "Close a workspace",
            "Close a workspace in your window, and its tabs: by folder, or by the name list_workspaces gives. \
             Impulse asks the user first (unless you opened it and nothing runs in it), then about unsaved files \
             and running commands, and offers Undo. Never your own workspace, and never Scratch while it's the \
             only one.",
        )
        .property(
            "workspace",
            string("The workspace's folder (absolute, or relative to your working directory) or its listed name."),
        )
        .required(&["workspace"])
        .destructive()
        .waits()
        .build(|arguments, context| {
            let workspace = required("workspace", arguments)?;
            Ok(request(
                "workspaces",
                context,
                &[("close", workspace_value(&workspace, &context.cwd))],
                true,
            ))
        }),
        Tool::new(
            "open_terminal",
            "Open a terminal for the user",
            "Open a terminal in your workspace, as a new tab or beside your own, for something the user should \
             watch or that keeps running: a dev server, a watcher, a long test run. By default the command is \
             typed into it for the user to run with Return; Impulse's agent_terminal_commands setting can let it \
             run at once. Answers with the terminal's id, for list_command_blocks, get_block_output and \
             close_terminal.",
        )
        .property("command", string("A command for the terminal's shell. Optional."))
        .property(
            "placement",
            json!({
                "type": "string", "enum": ["tab", "right", "down"],
                "description": "A new tab (default), or a split beside your terminal: right or down.",
            }),
        )
        .property(
            "focus",
            json!({"type": "boolean", "description": "Show it and give it the keyboard (default false)."}),
        )
        .build(|arguments, context| {
            let placement = json::string(arguments.get("placement")).unwrap_or("tab");
            if !["tab", "right", "down"].contains(&placement) {
                return Err(McpToolError("placement must be tab, right or down.".into()));
            }
            let mut values = Vec::new();
            let command = optional("command", arguments);
            if !command.trim().is_empty() {
                values.push(("command", command.trim().to_string()));
            }
            if placement != "tab" {
                values.push(("direction", placement.to_string()));
            }
            if json::bool(arguments.get("focus")) != Some(true) {
                values.push(("background", "1".to_string()));
            }
            let command = if placement == "tab" { "tab" } else { "split" };
            Ok(request(command, context, &values, false))
        }),
        Tool::new(
            "close_terminal",
            "Close a terminal you opened",
            "Close a terminal you opened with open_terminal, stopping what runs in it. Only your own terminals.",
        )
        .property("terminal", string("The terminal's id, from open_terminal."))
        .required(&["terminal"])
        .destructive()
        .build(|arguments, context| {
            let terminal = required("terminal", arguments)?;
            Ok(request("close-terminal", context, &[("terminal", terminal)], false))
        }),
        Tool::new(
            "get_editor_context",
            "See what the user has open in the editor",
            "The file the user is looking at in your workspace's editor (or looked at last), its cursor and the \
             text they selected, and the other files open there, with which have unsaved edits. Use it when the \
             user says \"this\" or \"here\".",
        )
        .read_only()
        .build(|_, context| Ok(request("editor", context, &[], false))),
    ]
}

// MARK: Starting and ending tasks

fn task_actions() -> Vec<McpTool> {
    vec![
        Tool::new(
            "create_task",
            "Start a task",
            "Ask Impulse to start a task: a new branch in its own worktree folder beside the repository, opened \
             as a workspace, optionally with an agent started there on a brief you write. Use it to split work \
             into independent pieces that can run in parallel. Impulse shows the user its New Task sheet filled \
             in from this, and waits: the answer is the task they created (with any changes they made) or that \
             they declined. Setup scripts and copied files are the project's own, as for any new task. With \
             `repository` the task is another repository's, which must be open in your window (open_workspace \
             opens it). An agent \
             started with a brief begins on it by itself, with no message from you; if it shows needs input \
             before its first turn, it is asking the user something at start-up (allowing a project's MCP server, \
             say), and starts on the brief once they answer. When the task is archived, Impulse sends you a note \
             saying what became of it.",
        )
        .property(
            "title",
            string("What the task is about; becomes its branch and folder name."),
        )
        .property(
            "base",
            string("The branch or commit to start from (default: what New Task would pick, usually origin/main)."),
        )
        .property(
            "agent",
            string("The agent to start there: claude, codex, gemini, aider, opencode, amp, copilot, cursor, goose, qwen, crush, pi, omp (Oh My Pi) or agy (Antigravity). Omit for a plain terminal."),
        )
        .property(
            "brief",
            string("The agent's first prompt, and the task's description (at most 16 KB)."),
        )
        .property(
            "move_changes",
            json!({"type": "boolean", "description": "Take the main checkout's uncommitted files into the task."}),
        )
        .any_repository()
        .required(&["title"])
        .waits()
        .build(|arguments, context| {
            let title = required("title", arguments)?;
            let mut values = vec![("new", title)];
            if let Some(base) = json::string(arguments.get("base")).filter(|b| !b.is_empty()) {
                values.push(("base", base.to_string()));
            }
            if let Some(agent) = json::string(arguments.get("agent")).filter(|a| !a.is_empty()) {
                values.push(("agent", agent.to_string()));
            }
            if let Some(brief) = json::string(arguments.get("brief")).filter(|b| !b.is_empty()) {
                if brief.len() > BRIEF_LIMIT {
                    return Err(McpToolError("The brief holds more than 16 KB.".into()));
                }
                values.push(("brief", brief.to_string()));
            }
            if json::bool(arguments.get("move_changes")) == Some(true) {
                values.push(("move", "1".to_string()));
            }
            Ok(request("tasks", context, &values, true))
        }),
        Tool::new(
            "finish_task",
            "Finish a task",
            "Open Impulse's Finish for a task and run its steps: everything committed, synced with its base, \
             the project's check passed, then landed (merged and pushed, or pushed for review) and cleaned up. \
             Landing (for a task already merged, the clean-up) always waits for the user. Answers with the step \
             it stopped at and why, so you can fix a failing check and call again. Once the user has landed the \
             task and it's archived, Impulse sends you a note (unless you run in that task, whose terminals \
             close), so end your turn rather than wait for it.",
        )
        .property("task", string(TASK_ONLY))
        .any_repository()
        .required(&["task"])
        .destructive()
        .waits()
        .build(|arguments, context| {
            let task = required("task", arguments)?;
            Ok(request("tasks", context, &[("finish", task)], true))
        }),
        Tool::new(
            "archive_task",
            "Archive a task",
            "Archive a task: close its workspace, snapshot any uncommitted work and remove its folder, keeping \
             its branch. Impulse asks the user first, and offers Undo.",
        )
        .property("task", string(TASK_ONLY))
        .any_repository()
        .required(&["task"])
        .destructive()
        .waits()
        .build(|arguments, context| {
            let task = required("task", arguments)?;
            Ok(request("tasks", context, &[("archive", task)], true))
        }),
    ]
}

// MARK: Building blocks

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    properties: Map<String, Value>,
    required: Vec<&'static str>,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    waits: bool,
}

impl Tool {
    fn new(name: &'static str, title: &'static str, description: &'static str) -> Self {
        Tool {
            name,
            title,
            description,
            properties: Map::new(),
            required: Vec::new(),
            read_only: false,
            destructive: false,
            idempotent: false,
            waits: false,
        }
    }

    fn property(mut self, name: &str, schema: Value) -> Self {
        self.properties.insert(name.to_string(), schema);
        self
    }

    /// The task tools: `repository` names another repository than the
    /// caller's.
    fn any_repository(self) -> Self {
        self.property("repository", string(REPOSITORY))
    }

    fn required(mut self, names: &[&'static str]) -> Self {
        self.required = names.to_vec();
        self
    }

    fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    fn idempotent(mut self) -> Self {
        self.idempotent = true;
        self
    }

    fn waits(mut self) -> Self {
        self.waits = true;
        self
    }

    fn build(self, make_request: MakeRequest) -> McpTool {
        let mut schema = json!({
            "type": "object",
            "properties": Value::Object(self.properties),
            "additionalProperties": false,
        });
        if !self.required.is_empty() {
            schema["required"] = json!(self.required);
        }
        McpTool {
            name: self.name,
            title: self.title,
            description: self.description.to_string(),
            input_schema: schema,
            read_only: self.read_only,
            destructive: self.destructive,
            idempotent: self.idempotent || self.read_only,
            waits: self.waits,
            make_request,
        }
    }
}

fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

/// A string argument that must be there and not blank, trimmed.
fn required(key: &str, arguments: &Arguments) -> Result<String, McpToolError> {
    json::string(arguments.get(key))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(String::from)
        .ok_or_else(|| McpToolError(format!("{key} is required.")))
}

/// A string argument, empty when it's not there.
fn optional(key: &str, arguments: &Arguments) -> String {
    json::string(arguments.get(key))
        .unwrap_or_default()
        .to_string()
}

fn request(
    command: &str,
    context: &McpContext,
    values: &[(&str, String)],
    wait: bool,
) -> ControlRequest {
    let mut arguments: BTreeMap<String, String> = values
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect();
    // The app tells tool calls from commands typed in a shell by this.
    arguments.insert("via".into(), "mcp".into());
    ControlRequest {
        command: command.to_string(),
        token: context.token.clone(),
        cwd: Some(context.cwd.clone()),
        arguments,
        wait,
    }
}

fn normalize_event_token(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn valid_subscription_event(raw: &str) -> bool {
    matches!(
        normalize_event_token(raw).as_str(),
        "all"
            | "turnend"
            | "turnfinished"
            | "stopped"
            | "failed"
            | "turnfailed"
            | "needsinput"
            | "finishready"
            | "taskfinishready"
            | "exited"
            | "agentexited"
            | "archived"
            | "taskarchived"
    )
}

fn valid_lifecycle_event_kind(raw: &str) -> bool {
    matches!(
        normalize_event_token(raw).as_str(),
        "all"
            | "turnstarted"
            | "turnfinished"
            | "turnend"
            | "turnfailed"
            | "failed"
            | "needsinput"
            | "inputresolved"
            | "subagentstarted"
            | "subagentstopped"
            | "taskcreated"
            | "taskfinishready"
            | "finishready"
            | "taskarchived"
            | "archived"
            | "fileoverlap"
            | "agentexited"
            | "exited"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> McpContext {
        McpContext {
            token: Some("tok".into()),
            cwd: "/repo".into(),
        }
    }

    #[test]
    fn subscribe_task_and_poll_agent_events_build_requests_and_validate() {
        let sub = named("subscribe_task").expect("subscribe_task tool");
        let req = sub
            .request(
                &serde_json::from_value(json!({
                    "task": "fix-auth",
                    "events": ["turn_end", "needs_input"],
                    "repository": "/other/repo"
                }))
                .unwrap(),
                &ctx(),
            )
            .unwrap();
        assert_eq!(req.command, "tasks");
        assert!(!req.wait);
        assert_eq!(req.argument("subscribe"), Some("fix-auth"));
        assert_eq!(req.argument("events"), Some("turn_end,needs_input"));
        assert_eq!(req.argument("repository"), Some("/other/repo"));

        let unsub_main = sub
            .request(
                &serde_json::from_value(json!({
                    "task": "main",
                    "unsubscribe": true
                }))
                .unwrap(),
                &ctx(),
            )
            .unwrap();
        assert_eq!(unsub_main.argument("subscribe"), Some(""));
        assert_eq!(unsub_main.argument("main"), Some("1"));
        assert_eq!(unsub_main.argument("unsubscribe"), Some("1"));

        assert!(sub
            .request(
                &serde_json::from_value(json!({"task": "fix-auth", "events": ["bogus"]})).unwrap(),
                &ctx(),
            )
            .is_err());

        let poll = named("poll_agent_events").expect("poll_agent_events tool");
        assert!(poll.read_only && poll.waits);
        let req = poll
            .request(
                &serde_json::from_value(json!({
                    "cursor": 42,
                    "tasks": ["fix-auth", "main"],
                    "events": ["TurnFinished", "needs_input"],
                    "wait": true,
                    "timeout_seconds": 30
                }))
                .unwrap(),
                &ctx(),
            )
            .unwrap();
        assert_eq!(req.command, "tasks");
        assert!(req.wait);
        assert_eq!(req.argument("events"), Some("1"));
        assert_eq!(req.argument("cursor"), Some("42"));
        assert_eq!(req.argument("eventTasks"), Some("fix-auth"));
        assert_eq!(req.argument("main"), Some("1"));
        assert_eq!(req.argument("eventKinds"), Some("TurnFinished,needs_input"));
        assert_eq!(req.argument("waitEvents"), Some("1"));
        assert_eq!(req.argument("timeout"), Some("30"));

        assert!(poll
            .request(
                &serde_json::from_value(json!({"cursor": -1})).unwrap(),
                &ctx(),
            )
            .is_err());
        assert!(poll
            .request(
                &serde_json::from_value(json!({"events": ["NotAnEvent"]})).unwrap(),
                &ctx(),
            )
            .is_err());
    }
}
