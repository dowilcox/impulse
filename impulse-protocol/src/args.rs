//! `impulse`'s command line turned into a request: which words each command
//! takes, its options, and the usage text. Kept here, beside the protocol,
//! so the requests the tool makes are tested headless.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::control::{ControlRequest, BRIEF_LIMIT, TOKEN_KEY};
use crate::json;

pub const USAGE: &str = "impulse — talk to the Impulse window this terminal is in

  impulse open <file>[:line[:column]]   open in the editor
  impulse edit <file>                   open, and wait until its tab closes ($EDITOR)
  impulse review [last-turn|uncommitted|staged|unstaged]
  impulse split [right|down] [command…] split this pane (optionally running a command)
  impulse tab [command…]                new tab in this workspace
  impulse notify <title> [message…]     flag this pane and notify
  impulse status <working|waiting|done|idle> [message…]
                                        report an agent state from a program running
                                        in this pane (it lasts while that program runs)
  impulse checkpoint [message…]         snapshot the repository
  impulse tasks [--json]                this repository's workspaces: branches, agents,
                                        uncommitted files, files shared with yours
  impulse tasks --repo <path> …         any of these for another repository, named by
                                        one of its checkouts
  impulse tasks wait <task>|--main [--timeout <s>]
                                        wait until that workspace's agent stops working
                                        (and answers the messages sent to it)
  impulse tasks show <task> [--json]    one task: its files, commits, merged state, brief
  impulse tasks new <title…> [--from <base>] [--agent <id>] [--brief-file <path> | --brief -]
                    [--move-changes]    ask to start a task (Impulse shows New Task first)
  impulse tasks finish <task>           open Finish for a task (landing asks you)
  impulse tasks archive <task>          archive a task (asks you, with Undo)
  impulse tasks send <task>|--main [--now] [--pane <id>] [--wait [--timeout <s>]]
                    (<message…> | --file <path> | -)
                                        send a message to the agent in a task, or with --main
                                        (or its listed name) the main checkout's; Impulse asks
                                        you first unless you allowed it
  impulse tasks reply <task>|--main [--wait [--timeout <s>]] [--json]
                                        that agent's reply to the last message you sent it
  impulse tasks subscribe <task>|--main [--events <list>] [--unsubscribe] [--json]
                                        subscribe this pane's agent to task lifecycle notes
  impulse tasks events [--cursor <n>] [--task <task>…] [--main] [--events <list>]
                       [--wait | --follow] [--timeout <s>] [--json]
                                        read or long-poll structured agent lifecycle events
  impulse turns [--limit <n>] [--json]  this pane's latest agent turns (10) and their checkpoints
  impulse comments [<file>] [--json]    the repository's review comments
  impulse comments resolve <id> <note…> mark a comment addressed, for you to accept
  impulse problems [<file>] [--errors] [--json]
                                        the language servers' problems in this workspace
  impulse blocks [--json]               this workspace's terminals and their commands
  impulse blocks show <id> [--lines <n>] one command's output
  impulse unsaved [--json]              files open with unsaved edits
  impulse project [--json]              the trusted project settings: scripts, actions
  impulse workspaces [--json]           this window's workspaces: folders, branches, agents
  impulse workspaces open <folder> [--focus]
                                        open a folder as a workspace (in the background
                                        unless --focus)
  impulse workspaces close <folder|name>
                                        close a workspace (asks about unsaved files and
                                        running commands, with Undo)
  impulse editor [--json]               the file open in this workspace's editor, its
                                        cursor and selection, and the other open files
  impulse hook <claude|codex|opencode|pi|omp|agy> [event]
                                        for agent hooks (reads hook input on stdin)
  impulse hook <pi|omp|opencode> inbox [--ack <id>]
                                        for Impulse's extensions: wait for a message
                                        for this pane's agent (one JSON line)
  impulse mcp                           an MCP server (stdio) for agents, with the
                                        same commands as tools

Tasks are named by their folder or branch, as `impulse tasks` lists them;
the main checkout by its listed name too, or --main. A task or main checkout
in any repository can also be named by its folder's absolute path.

Outside an Impulse terminal, `impulse hook` does nothing and exits 0, and
`impulse mcp` offers no tools.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageError {
    pub message: String,
    /// `-h` / `--help`: the usage was asked for (not a mistake).
    pub is_help: bool,
}

impl UsageError {
    pub fn new(message: impl Into<String>) -> Self {
        UsageError {
            message: message.into(),
            is_help: false,
        }
    }

    fn help() -> Self {
        UsageError {
            message: USAGE.to_string(),
            is_help: true,
        }
    }
}

/// A word where an option could go: `-h`/`--help` asks for the usage, and
/// any other `-x` is an option `impulse` doesn't have (rather than, say, a
/// file named `--wait`). A lone `-` isn't an option.
fn option_error(word: Option<&str>, command: &str) -> Option<UsageError> {
    let word = word?;
    if !word.starts_with('-') || word == "-" {
        return None;
    }
    if word == "-h" || word == "--help" {
        return Some(UsageError::help());
    }
    Some(UsageError::new(format!(
        "impulse {command}: unknown option '{word}'\n\n{USAGE}"
    )))
}

/// A command's arguments without the `--` that ends options, or the first
/// option among them as an error. Only the first word is checked unless
/// `check_all` (the rest may be a command with options of its own).
fn operands(args: &[String], command: &str, check_all: bool) -> Result<Vec<String>, UsageError> {
    let Some(first) = args.first() else {
        return Ok(Vec::new());
    };
    if first == "--" {
        return Ok(args[1..].to_vec());
    }
    if !check_all {
        return match option_error(Some(first), command) {
            Some(error) => Err(error),
            None => Ok(args.to_vec()),
        };
    }
    let mut operands = Vec::new();
    let mut options_ended = false;
    for word in args {
        if !options_ended && word == "--" {
            options_ended = true;
            continue;
        }
        if !options_ended {
            if let Some(error) = option_error(Some(word), command) {
                return Err(error);
            }
        }
        operands.push(word.clone());
    }
    Ok(operands)
}

/// Turn command-line arguments into a request. `stdin` is read only by
/// commands that take input (agent hooks, a brief).
pub fn request(
    args: &[String],
    environment: &HashMap<String, String>,
    cwd: &str,
    stdin: &mut dyn FnMut() -> Option<Vec<u8>>,
) -> Result<ControlRequest, UsageError> {
    let Some(command) = args.first().cloned() else {
        return Err(UsageError::new(USAGE));
    };
    let mut rest: Vec<String> = args[1..].to_vec();
    let mut request = ControlRequest {
        command: command.clone(),
        token: environment.get(TOKEN_KEY).cloned(),
        cwd: Some(cwd.to_string()),
        ..Default::default()
    };
    let arguments = &mut request.arguments;

    if command != "hook" && matches!(rest.first().map(String::as_str), Some("-h" | "--help")) {
        return Err(UsageError::help());
    }
    // Commands whose arguments are free words: an option among them is a
    // mistake (`impulse edit --wait file` mustn't open a file named
    // `--wait`), and `--` lets a word start with a dash. (`split` checks
    // after its direction.)
    if ["open", "edit", "tab", "notify", "checkpoint"].contains(&command.as_str()) {
        rest = operands(&rest, &command, command == "open" || command == "edit")?;
    }

    match command.as_str() {
        "open" | "edit" => {
            let Some(target) = rest.first() else {
                return Err(UsageError::new(format!("usage: impulse {command} <file>")));
            };
            let (path, line, column) = split_location(target);
            request.command = "open".to_string();
            arguments.insert("path".into(), absolute(&path, cwd));
            if let Some(line) = line {
                arguments.insert("line".into(), line.to_string());
            }
            if let Some(column) = column {
                arguments.insert("column".into(), column.to_string());
            }
            request.wait = command == "edit";
        }

        "review" => {
            let scope = rest.first().map(String::as_str).unwrap_or("uncommitted");
            if !["last-turn", "uncommitted", "staged", "unstaged"].contains(&scope) {
                return Err(UsageError::new(
                    "usage: impulse review [last-turn|uncommitted|staged|unstaged]",
                ));
            }
            arguments.insert("scope".into(), scope.to_string());
        }

        "split" => {
            let mut words = rest;
            let mut direction = "right".to_string();
            if let Some(first) = words.first() {
                if first == "right" || first == "down" {
                    direction = words.remove(0);
                }
            }
            let words = operands(&words, &command, false)?;
            arguments.insert("direction".into(), direction);
            if !words.is_empty() {
                arguments.insert("command".into(), words.join(" "));
            }
        }

        "tab" => {
            if !rest.is_empty() {
                arguments.insert("command".into(), rest.join(" "));
            }
        }

        "notify" => {
            let Some(title) = rest.first() else {
                return Err(UsageError::new("usage: impulse notify <title> [message…]"));
            };
            arguments.insert("title".into(), title.clone());
            arguments.insert("message".into(), rest[1..].join(" "));
        }

        "status" => {
            let state = rest.first().map(String::as_str);
            let Some(state) = state.filter(|s| ["working", "waiting", "done", "idle"].contains(s))
            else {
                return Err(UsageError::new(
                    "usage: impulse status <working|waiting|done|idle> [message…]",
                ));
            };
            arguments.insert("state".into(), state.to_string());
            arguments.insert("message".into(), rest[1..].join(" "));
        }

        "checkpoint" => {
            arguments.insert("message".into(), rest.join(" "));
        }

        "tasks" => {
            let mut words = rest;
            loop {
                match words.first().map(String::as_str) {
                    Some("--json") => {
                        arguments.insert("json".into(), "1".into());
                        words.remove(0);
                    }
                    // Another repository's tasks, by any of its checkouts.
                    Some("--repo") => {
                        let Some(path) = words.get(1).filter(|p| !p.starts_with('-')) else {
                            return Err(UsageError::new(
                                "usage: impulse tasks --repo <path> [wait|show|new|finish|archive|send|reply|subscribe|events …]",
                            ));
                        };
                        arguments.insert("repository".into(), absolute(path, cwd));
                        words.drain(..2);
                    }
                    _ => break,
                }
            }
            match words.first().map(String::as_str) {
                None => {}
                Some("wait") => {
                    let values = wait_for(&words[1..])?;
                    arguments.extend(values);
                    // Until it stops, or its timeout.
                    request.wait = true;
                }
                Some("send") => {
                    let values = send_message(&words[1..], cwd, stdin)?;
                    arguments.extend(values);
                    // Until you answer, or (--wait) the reply.
                    request.wait = true;
                }
                Some("reply") => {
                    let values = read_reply(&words[1..])?;
                    request.wait = values.iter().any(|(key, _)| key == "waitReply");
                    arguments.extend(values);
                }
                Some(verb @ ("show" | "finish" | "archive")) => {
                    let verb = verb.to_string();
                    if verb == "show" && words.last().map(String::as_str) == Some("--json") {
                        arguments.insert("json".into(), "1".into());
                        words.pop();
                    }
                    if words.len() != 2 || words[1].starts_with('-') {
                        return Err(UsageError::new(format!(
                            "usage: impulse tasks {verb} <task>"
                        )));
                    }
                    arguments.insert(verb.clone(), words[1].clone());
                    // Until you answer Finish's or Archive's questions.
                    request.wait = verb != "show";
                }
                Some("new") => {
                    let values = new_task(&words[1..], cwd, stdin)?;
                    arguments.extend(values);
                    // Until you create the task or cancel.
                    request.wait = true;
                }
                Some("subscribe") => {
                    let values = subscribe_task_args(&words[1..])?;
                    arguments.extend(values);
                    request.wait = false;
                }
                Some("events") => {
                    let values = poll_events_args(&words[1..])?;
                    request.wait = values
                        .iter()
                        .any(|(k, _)| k == "waitEvents" || k == "followEvents");
                    arguments.extend(values);
                }
                Some(word) => {
                    return Err(UsageError::new(format!(
                        "impulse tasks: unknown argument '{word}'\n\n{USAGE}"
                    )));
                }
            }
        }

        "workspaces" => {
            let mut words = rest;
            take_flag("--json", &mut words, arguments, "json");
            match words.first().map(String::as_str) {
                None => {}
                Some("open") => {
                    let usage = "usage: impulse workspaces open <folder> [--focus]";
                    let mut operands: Vec<String> = words[1..].to_vec();
                    if let Some(index) = operands.iter().position(|w| w == "--focus") {
                        operands.remove(index);
                        arguments.insert("focus".into(), "1".into());
                    }
                    if operands.len() != 1 || operands[0].starts_with('-') {
                        return Err(UsageError::new(usage));
                    }
                    arguments.insert("open".into(), absolute(&operands[0], cwd));
                }
                Some("close") => {
                    if words.len() != 2 || words[1].starts_with('-') {
                        return Err(UsageError::new(
                            "usage: impulse workspaces close <folder|name>",
                        ));
                    }
                    let target = &words[1];
                    let value = if target.contains('/')
                        || target.starts_with('.')
                        || target.starts_with('~')
                    {
                        absolute(target, cwd)
                    } else {
                        target.clone()
                    };
                    arguments.insert("close".into(), value);
                    // Until you answer its questions.
                    request.wait = true;
                }
                Some(word) => {
                    return Err(UsageError::new(format!(
                        "impulse workspaces: unknown argument '{word}'\n\n{USAGE}"
                    )));
                }
            }
        }

        "turns" | "unsaved" | "project" | "editor" => {
            let mut words = rest;
            take_flag("--json", &mut words, arguments, "json");
            if command == "turns" {
                if let Some(index) = words.iter().position(|w| w == "--limit") {
                    let limit = words
                        .get(index + 1)
                        .and_then(|w| json::parse_int(w))
                        .filter(|limit| *limit > 0);
                    let Some(limit) = limit else {
                        return Err(UsageError::new(
                            "usage: impulse turns [--limit <n>] [--json]",
                        ));
                    };
                    arguments.insert("limit".into(), limit.to_string());
                    words.drain(index..=index + 1);
                }
            }
            if let Some(word) = words.first() {
                return Err(UsageError::new(format!(
                    "impulse {command}: unknown argument '{word}'\n\n{USAGE}"
                )));
            }
        }

        "comments" => {
            let mut words = rest;
            take_flag("--json", &mut words, arguments, "json");
            if words.first().map(String::as_str) == Some("resolve") {
                if words.len() < 2 || words[1].starts_with('-') {
                    return Err(UsageError::new(
                        "usage: impulse comments resolve <id> <note…>",
                    ));
                }
                arguments.insert("resolve".into(), words[1].clone());
                arguments.insert("note".into(), words[2..].join(" "));
            } else if let Some(word) = words.first() {
                if let Some(error) = option_error(Some(word), &command) {
                    return Err(error);
                }
                if words.len() != 1 {
                    return Err(UsageError::new("usage: impulse comments [<file>] [--json]"));
                }
                arguments.insert("path".into(), absolute(word, cwd));
            }
        }

        "problems" => {
            let mut words = rest;
            take_flag("--json", &mut words, arguments, "json");
            take_flag("--errors", &mut words, arguments, "errors");
            if let Some(word) = words.first() {
                if let Some(error) = option_error(Some(word), &command) {
                    return Err(error);
                }
                if words.len() != 1 {
                    return Err(UsageError::new(
                        "usage: impulse problems [<file>] [--errors] [--json]",
                    ));
                }
                arguments.insert("path".into(), absolute(word, cwd));
            }
        }

        "blocks" => {
            let mut words = rest;
            take_flag("--json", &mut words, arguments, "json");
            if words.first().map(String::as_str) == Some("show") {
                let usage = "usage: impulse blocks show <id> [--lines <n>]";
                let mut operands: Vec<String> = words[1..].to_vec();
                if let Some(index) = operands.iter().position(|w| w == "--lines") {
                    let lines = operands
                        .get(index + 1)
                        .and_then(|w| json::parse_int(w))
                        .filter(|lines| *lines > 0);
                    let Some(lines) = lines else {
                        return Err(UsageError::new(usage));
                    };
                    arguments.insert("lines".into(), lines.to_string());
                    operands.drain(index..=index + 1);
                }
                if operands.len() != 1 || operands[0].starts_with('-') {
                    return Err(UsageError::new(usage));
                }
                arguments.insert("show".into(), operands[0].clone());
            } else if let Some(word) = words.first() {
                return Err(UsageError::new(format!(
                    "impulse blocks: unknown argument '{word}'\n\n{USAGE}"
                )));
            }
        }

        "hook" => {
            let Some(agent) = rest.first().cloned() else {
                return Err(UsageError::new(
                    "usage: impulse hook <claude|codex|opencode|pi|omp|agy> [event]",
                ));
            };
            arguments.insert("agent".into(), agent.clone());
            // An explicit event name, and/or a JSON payload: Codex passes
            // its notification as the last argument; Claude Code, and
            // Impulse's opencode plugin and Pi extension, write hook input
            // to stdin.
            let mut event: Option<String> = None;
            let mut payload: Option<Vec<u8>> = None;
            let mut words = rest[1..].iter();
            while let Some(word) = words.next() {
                if word == "--ack" {
                    // The inbox: the message the extension just delivered.
                    let Some(id) = words.next().filter(|id| !id.is_empty()) else {
                        return Err(UsageError::new(
                            "usage: impulse hook <pi|omp|opencode> inbox [--ack <id>]",
                        ));
                    };
                    arguments.insert("ack".into(), id.clone());
                } else if word.starts_with('{') {
                    payload = Some(word.clone().into_bytes());
                } else if event.is_none() {
                    event = Some(word.clone());
                }
            }
            if event.as_deref() == Some("inbox") {
                // A long poll: answered when a message comes (or after a
                // few minutes with nothing). It reads no input.
                arguments.insert("event".into(), "inbox".into());
                request.wait = true;
                return Ok(request);
            }
            // Codex's hooks (as against its notify program, which passes
            // its JSON as an argument) name their event and write their
            // input to stdin.
            let reads_stdin =
                matches!(agent.as_str(), "claude" | "opencode" | "pi" | "omp" | "agy")
                    || (agent == "codex" && event.is_some());
            if payload.is_none() && reads_stdin {
                payload = stdin();
            }
            let mut message: Option<String> = None;
            let object = payload
                .and_then(|payload| serde_json::from_slice::<serde_json::Value>(&payload).ok())
                .and_then(|value| match value {
                    serde_json::Value::Object(object) => Some(object),
                    _ => None,
                });
            if let Some(object) = object {
                let text = |key: &str| object.get(key).and_then(|v| v.as_str()).map(String::from);
                event = event
                    .or_else(|| text("hook_event_name"))
                    .or_else(|| text("type"));
                message = text("message").or_else(|| text("last-assistant-message"));
                if event.as_deref() == Some("StopFailure") {
                    // The API error that ended a Claude Code turn ("API
                    // Error: Rate limit reached"), or at least its kind
                    // ("rate_limit").
                    message = text("last_assistant_message").or_else(|| text("error"));
                }
                if event.as_deref() == Some("Stop") {
                    // What the agent said last: the reply to a message
                    // another agent sent it (Claude Code, Codex's hooks, and
                    // Impulse's Pi extension).
                    if let Some(last) = text("last_assistant_message") {
                        message = Some(last);
                    }
                    // A Stop hook already made it carry on (Claude Code).
                    if object.get("stop_hook_active").and_then(|v| v.as_bool()) == Some(true) {
                        arguments.insert("stopHookActive".into(), "1".into());
                    }
                }
                if matches!(event.as_deref(), Some("SubagentStop" | "subagent.stop")) {
                    // What the subagent reported (Claude Code's, or opencode's
                    // through Impulse's plugin).
                    message = text("last_assistant_message");
                }
                // Claude Code: the subagent an event comes from (absent for
                // the agent itself), and its type.
                if let Some(subagent) = text("agent_id") {
                    arguments.insert("subagent".into(), subagent);
                }
                if let Some(subagent_type) = text("agent_type") {
                    arguments.insert("subagentType".into(), subagent_type);
                }
                // What a subagent was asked to do, said as it starts, where
                // no Agent call before it said so (Impulse's extension in
                // Oh My Pi).
                if event.as_deref() == Some("SubagentStart") {
                    if let Some(description) = text("description") {
                        arguments.insert("subagentDescription".into(), description);
                    }
                }
                // The subagents a Stop leaves running in the background,
                // which wake the agent when they finish: `[{"id", "agentType",
                // "description"}]`. Absent when Claude Code doesn't say.
                if let Some(serde_json::Value::Array(tasks)) = object.get("background_tasks") {
                    let running: Vec<serde_json::Value> = tasks
                        .iter()
                        .filter(|task| {
                            matches!(
                                task.get("type").and_then(|t| t.as_str()),
                                Some("subagent" | "workflow")
                            )
                        })
                        .map(|task| {
                            let field = |key: &str| task.get(key).and_then(|v| v.as_str());
                            serde_json::json!({
                                "id": field("id").unwrap_or(""),
                                "agentType": field("agent_type").or(field("type")).unwrap_or(""),
                                "description": field("description").or(field("name")).unwrap_or(""),
                            })
                        })
                        .collect();
                    arguments.insert(
                        "background".into(),
                        serde_json::Value::Array(running).to_string(),
                    );
                }
                if let Some(session) = text("session_id").or_else(|| text("thread-id")) {
                    arguments.insert("session".into(), session);
                }
                if let Some(reason) = text("reason") {
                    arguments.insert("reason".into(), reason);
                }
                // Tool events: which tool, on what (a shell command, a file).
                if let Some(tool) = text("tool_name") {
                    arguments.insert("tool".into(), tool);
                }
                // Claude Code's Agent tool (`Task` before), opencode's
                // `subagent`.
                let starts_subagent = matches!(
                    text("tool_name").as_deref(),
                    Some("Agent" | "Task" | "subagent")
                );
                let is_permission_request = event.as_deref() == Some("PermissionRequest");
                if let Some(serde_json::Value::Object(input)) = object.get("tool_input") {
                    let field =
                        |key: &str| input.get(key).and_then(|v| v.as_str()).map(String::from);
                    if let Some(command) = field("command") {
                        arguments.insert("toolCommand".into(), command);
                    }
                    if let Some(file) = field("file_path").or_else(|| field("notebook_path")) {
                        arguments.insert("toolFile".into(), file);
                    }
                    if is_permission_request {
                        if let Some(description) = field("description")
                            .or_else(|| field("url"))
                            .or_else(|| field("prompt"))
                        {
                            arguments.insert("toolDescription".into(), description);
                        }
                        if !input.is_empty() {
                            if let Ok(serialized) = serde_json::to_string(input) {
                                let clipped: String = serialized.chars().take(2048).collect();
                                arguments.insert("toolInput".into(), clipped);
                            }
                        }
                    }
                    // An Agent call: what it asks for, the subagent's type,
                    // and whether it works in a folder of its own (its own
                    // worktree, or one the call names).
                    if starts_subagent {
                        if let Some(description) = field("description") {
                            arguments.insert("toolDescription".into(), description);
                        }
                        if let Some(subagent_type) = field("subagent_type") {
                            arguments.insert("toolSubagentType".into(), subagent_type);
                        }
                        if field("isolation").is_some() || field("cwd").is_some() {
                            arguments.insert("toolIsolated".into(), "1".into());
                        }
                    }
                }
                // The subagent an Agent call started.
                if starts_subagent {
                    if let Some(serde_json::Value::Object(response)) = object.get("tool_response") {
                        if let Some(id) = response.get("agentId").and_then(|v| v.as_str()) {
                            arguments.insert("launched".into(), id.to_string());
                        }
                        // In the background: Claude Code tells the agent
                        // when it finishes, in a turn of its own.
                        if response.get("isAsync").and_then(|v| v.as_bool()) == Some(true) {
                            arguments.insert("launchedAsync".into(), "1".into());
                        }
                    }
                }
                if let Some(hook_cwd) = text("cwd") {
                    arguments.insert("hookCwd".into(), hook_cwd);
                }
                // A turn Claude Code starts to tell the agent that subagents
                // in the background finished, or the results opencode's
                // plugin saw reach the agent: their ids, comma-separated.
                let mut notified = if event.as_deref() == Some("UserPromptSubmit") {
                    text("prompt")
                        .map(|prompt| task_notifications(&prompt))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                if let Some(serde_json::Value::Array(ids)) = object.get("subagents_reported") {
                    notified.extend(ids.iter().filter_map(|id| id.as_str()).map(String::from));
                }
                if !notified.is_empty() {
                    arguments.insert("notified".into(), notified.join(","));
                }
                if agent == "agy" {
                    event = agy_arguments(&object, event, &mut message, arguments);
                }
            }
            let Some(event) = event.filter(|event| !event.is_empty()) else {
                return Err(UsageError::new(
                    "usage: impulse hook <claude|codex|opencode|pi|omp|agy> <event>",
                ));
            };
            arguments.insert("event".into(), event);
            if let Some(message) = message {
                arguments.insert("message".into(), message);
            }
        }

        "-h" | "--help" | "help" => return Err(UsageError::new(USAGE)),

        _ => {
            return Err(UsageError::new(format!(
                "impulse: unknown command '{command}'\n\n{USAGE}"
            )));
        }
    }
    Ok(request)
}

/// Antigravity's hook input (protojson: camelCase, 64-bit numbers maybe
/// as strings) as the arguments Impulse reads for every agent's hooks:
/// its conversation is the session, its tool call the tool and what it
/// acts on (a relative file under the hook's folder), a PreInvocation's
/// `invocation` and a Stop's `termination`, and the transcript the reply
/// is read from. Returns the event.
fn agy_arguments(
    object: &serde_json::Map<String, serde_json::Value>,
    event: Option<String>,
    message: &mut Option<String>,
    arguments: &mut std::collections::BTreeMap<String, String>,
) -> Option<String> {
    use serde_json::Value;
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(String::from)
    };
    let number = |value: Option<&Value>| match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    };
    let event = event.or_else(|| text(object.get("hookEventName")));
    if let Some(conversation) = text(object.get("conversationId")) {
        arguments.insert("session".into(), conversation);
    }
    let cwd = text(object.get("cwd"));
    if let Some(cwd) = &cwd {
        arguments.insert("hookCwd".into(), cwd.clone());
    }
    if let Some(invocation) = number(object.get("invocationNum")) {
        arguments.insert("invocation".into(), invocation.to_string());
    }
    if let Some(Value::Object(call)) = object.get("toolCall") {
        let tool = text(call.get("name"));
        if let Some(tool) = &tool {
            arguments.insert("tool".into(), tool.clone());
        }
        if let Some(Value::Object(input)) = call.get("args") {
            let field = |key: &str| text(input.get(key));
            if let Some(command) = field("CommandLine") {
                arguments.insert("toolCommand".into(), command);
            }
            if tool.as_deref() == Some("run_command") {
                if let Some(tool_cwd) = field("Cwd") {
                    let resolved = match &cwd {
                        Some(cwd) if !tool_cwd.starts_with('/') => absolute(&tool_cwd, cwd),
                        _ => tool_cwd,
                    };
                    arguments.insert("hookCwd".into(), resolved);
                }
            }
            if let Some(file) = field("Path").or_else(|| field("TargetFile")) {
                let file = match &cwd {
                    Some(cwd) if !file.starts_with('/') => absolute(&file, cwd),
                    _ => file,
                };
                arguments.insert("toolFile".into(), file);
            }
            if tool.as_deref() == Some("invoke_subagent") {
                if let Some(role) = field("Role") {
                    arguments.insert("toolDescription".into(), role);
                }
                if let Some(kind) = field("TypeName") {
                    arguments.insert("toolSubagentType".into(), kind);
                }
                // "inherit" works in the agent's checkout; "branch" and
                // "share" in one of the subagent's own.
                if matches!(field("Workspace").as_deref(), Some("branch" | "share")) {
                    arguments.insert("toolIsolated".into(), "1".into());
                }
            }
        }
    }
    if event.as_deref() == Some("PostToolUse") {
        let error = match object.get("error") {
            Some(Value::String(error)) => !error.trim().is_empty(),
            Some(Value::Object(error)) => text(error.get("message")).is_some() || !error.is_empty(),
            Some(Value::Bool(true)) => true,
            _ => false,
        };
        if error {
            arguments.insert("toolError".into(), "1".into());
        }
    }
    if event.as_deref() == Some("Stop") {
        if let Some(reason) = text(object.get("terminationReason")) {
            arguments.insert("termination".into(), reason);
        }
        // An error says why the turn failed; otherwise the reply is the
        // transcript's last response, which the CLI reads.
        let error = match object.get("error") {
            Some(Value::String(error)) => Some(error.clone()),
            Some(Value::Object(error)) => text(error.get("message")),
            _ => None,
        }
        .filter(|e| !e.trim().is_empty());
        *message = error.clone();
        if error.is_none() {
            if let Some(path) = text(object.get("transcriptPath")) {
                arguments.insert("transcriptPath".into(), path);
            }
        }
        if object.get("continuationActive").and_then(Value::as_bool) == Some(true) {
            arguments.insert("stopHookActive".into(), "1".into());
        }
        if let Some(idle) = object.get("fullyIdle").and_then(Value::as_bool) {
            arguments.insert("fullyIdle".into(), if idle { "1" } else { "0" }.into());
        }
    }
    event
}

/// The text of Antigravity's last response in a turn, from its
/// transcript (`transcript.jsonl`, or the end of it): the content of the
/// last `PLANNER_RESPONSE` after the last `USER_INPUT`, at most `limit`
/// bytes. `None` when there's none (the turn ended in a tool call).
pub fn agy_transcript_reply(transcript: &str, limit: usize) -> Option<String> {
    use serde_json::Value;
    let mut reply: Option<String> = None;
    for line in transcript.lines() {
        let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => reply = None,
            Some("PLANNER_RESPONSE") => {
                let content = match entry.get("content") {
                    Some(Value::String(text)) => Some(text.clone()),
                    // Parts: their text, in order.
                    Some(Value::Array(parts)) => Some(
                        parts
                            .iter()
                            .filter_map(|part| match part {
                                Value::String(text) => Some(text.as_str()),
                                Value::Object(part) => part.get("text").and_then(Value::as_str),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(""),
                    ),
                    _ => None,
                };
                if let Some(content) = content.filter(|c| !c.trim().is_empty()) {
                    reply = Some(content);
                }
            }
            _ => {}
        }
    }
    let mut reply = reply?;
    if reply.len() > limit {
        let mut end = limit;
        while !reply.is_char_boundary(end) {
            end -= 1;
        }
        reply.truncate(end);
    }
    Some(reply)
}

/// Remove `flag` wherever it is among `words`, noting it as `key`.
fn take_flag(
    flag: &str,
    words: &mut Vec<String>,
    arguments: &mut std::collections::BTreeMap<String, String>,
    key: &str,
) {
    if !words.iter().any(|w| w == flag) {
        return;
    }
    words.retain(|w| w != flag);
    arguments.insert(key.into(), "1".into());
}

/// The task ids of the `<task-notification>`s in a prompt Claude Code
/// submits for itself: `<task-notification>\n<task-id>a1…</task-id>…`.
fn task_notifications(prompt: &str) -> Vec<String> {
    prompt
        .split("<task-notification>")
        .skip(1)
        .filter_map(|block| {
            let block = block.split("</task-notification>").next()?;
            let start = block.find("<task-id>")? + "<task-id>".len();
            let end = start + block[start..].find("</task-id>")?;
            Some(block[start..end].trim().to_string())
        })
        .filter(|id| !id.is_empty())
        .collect()
}

/// A task named by its folder or branch, or the main checkout (`--main`):
/// `name` and `main` as the request carries them. `--main` with a name too
/// is a mistake.
fn target(
    name: Option<&String>,
    main: bool,
    usage: &str,
) -> Result<Vec<(String, String)>, UsageError> {
    match (name, main) {
        (Some(name), false) if !name.is_empty() => Ok(Vec::new()),
        (None, true) => Ok(vec![("main".into(), "1".into())]),
        _ => Err(UsageError::new(usage)),
    }
}

/// A `--timeout <seconds>` value: a positive number.
fn timeout_value(word: Option<&String>, usage: &str) -> Result<String, UsageError> {
    word.and_then(|w| w.parse::<f64>().ok())
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(|t| t.to_string())
        .ok_or_else(|| UsageError::new(usage))
}

/// `impulse tasks wait`'s words: one or more tasks (names, or paths in any
/// repository) and `--main`, waited on until the first stops.
fn wait_for(words: &[String]) -> Result<Vec<(String, String)>, UsageError> {
    let usage = "usage: impulse tasks wait (<task>|<path>|--main)... [--timeout <seconds>]";
    let mut values = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut main = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--main" => main = true,
            "--timeout" => values.push(("timeout".into(), timeout_value(words.next(), usage)?)),
            _ if word.starts_with('-') || word.trim().is_empty() || word.contains('\n') => {
                return Err(UsageError::new(usage))
            }
            _ => names.push(word),
        }
    }
    if names.is_empty() && !main {
        return Err(UsageError::new(usage));
    }
    if main {
        values.push(("main".into(), "1".into()));
    }
    values.push(("wait".into(), names.join("\n")));
    Ok(values)
}

/// `impulse tasks subscribe (<task>|<path>|--main) [--events <list>] [--unsubscribe] [--json]`
fn subscribe_task_args(words: &[String]) -> Result<Vec<(String, String)>, UsageError> {
    let usage =
        "usage: impulse tasks subscribe (<task>|<path>|--main) [--events <e1,e2,...>] [--unsubscribe] [--json]";
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    let mut task_name: Option<String> = None;
    let mut main = false;
    let mut events: Vec<String> = Vec::new();
    let mut iter = words.iter();
    while let Some(word) = iter.next() {
        match word.as_str() {
            "-h" | "--help" => return Err(UsageError::help()),
            "--main" => main = true,
            "--unsubscribe" => {
                values.insert("unsubscribe".into(), "1".into());
            }
            "--json" => {
                values.insert("json".into(), "1".into());
            }
            "--events" => {
                let Some(raw) = iter.next().filter(|s| !s.starts_with('-')) else {
                    return Err(UsageError::new(usage));
                };
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    events.push(part.to_string());
                }
            }
            _ if word.starts_with('-') || word.trim().is_empty() || word.contains('\n') => {
                return Err(UsageError::new(usage));
            }
            _ => {
                if task_name.is_some() {
                    return Err(UsageError::new(usage));
                }
                task_name = Some(word.clone());
            }
        }
    }
    values.extend(target(task_name.as_ref(), main, usage)?);
    values.insert("subscribe".into(), task_name.unwrap_or_default());
    if !events.is_empty() {
        values.insert("events".into(), events.join(","));
    }
    Ok(values.into_iter().collect())
}

/// `impulse tasks events [--cursor <n>] [--task <task>...] [--main] [--events <list>] [--wait|--follow] [--timeout <s>] [--json]`
fn poll_events_args(words: &[String]) -> Result<Vec<(String, String)>, UsageError> {
    let usage = "usage: impulse tasks events [--cursor <n>] [--task <task>…] [--main] [--events <e1,e2,...>] [--wait | --follow] [--timeout <seconds>] [--json]";
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    let mut tasks: Vec<String> = Vec::new();
    let mut kinds: Vec<String> = Vec::new();
    let mut iter = words.iter();
    while let Some(word) = iter.next() {
        match word.as_str() {
            "-h" | "--help" => return Err(UsageError::help()),
            "--json" => {
                values.insert("json".into(), "1".into());
            }
            "--main" => {
                values.insert("main".into(), "1".into());
            }
            "--wait" => {
                values.insert("waitEvents".into(), "1".into());
            }
            "--follow" => {
                values.insert("waitEvents".into(), "1".into());
                values.insert("followEvents".into(), "1".into());
            }
            "--timeout" => {
                values.insert("timeout".into(), timeout_value(iter.next(), usage)?);
            }
            "--cursor" | "--since" => {
                let Some(raw) = iter.next() else {
                    return Err(UsageError::new(usage));
                };
                let Ok(cursor) = raw.parse::<u64>() else {
                    return Err(UsageError::new(usage));
                };
                values.insert("cursor".into(), cursor.to_string());
            }
            "--task" => {
                let Some(task) = iter
                    .next()
                    .filter(|t| !t.starts_with('-') && !t.trim().is_empty() && !t.contains('\n'))
                else {
                    return Err(UsageError::new(usage));
                };
                tasks.push(task.clone());
            }
            "--events" => {
                let Some(raw) = iter.next().filter(|s| !s.starts_with('-')) else {
                    return Err(UsageError::new(usage));
                };
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    kinds.push(part.to_string());
                }
            }
            _ if word.starts_with('-') || word.trim().is_empty() || word.contains('\n') => {
                return Err(UsageError::new(usage));
            }
            _ => tasks.push(word.clone()),
        }
    }
    values.insert("events".into(), "1".into());
    if !tasks.is_empty() {
        values.insert("eventTasks".into(), tasks.join("\n"));
    }
    if !kinds.is_empty() {
        values.insert("eventKinds".into(), kinds.join(","));
    }
    Ok(values.into_iter().collect())
}

/// `impulse tasks send`'s words: the task (unless `--main`), the options
/// anywhere before `--`, and the message: the rest of the words, `-` for
/// standard input, or `--file` (read by the command-line tool,
/// `messageFile`).
fn send_message(
    words: &[String],
    cwd: &str,
    stdin: &mut dyn FnMut() -> Option<Vec<u8>>,
) -> Result<Vec<(String, String)>, UsageError> {
    let usage = "usage: impulse tasks send <task>|--main [--now] [--pane <id>] [--wait [--timeout <seconds>]] (<message…> | --file <path> | -)";
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    let mut operands: Vec<&String> = Vec::new();
    let mut main = false;
    let mut options_ended = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if options_ended || !word.starts_with('-') || word == "-" {
            operands.push(word);
            continue;
        }
        match word.as_str() {
            "--" => options_ended = true,
            "--main" => main = true,
            "--now" => {
                values.insert("now".into(), "1".into());
            }
            "--wait" => {
                values.insert("waitReply".into(), "1".into());
            }
            "--json" => {
                values.insert("json".into(), "1".into());
            }
            "--timeout" => {
                values.insert("timeout".into(), timeout_value(words.next(), usage)?);
            }
            "--pane" => {
                let Some(pane) = words.next().filter(|p| !p.is_empty()) else {
                    return Err(UsageError::new(usage));
                };
                values.insert("pane".into(), pane.clone());
            }
            "--file" => {
                let Some(path) = words.next() else {
                    return Err(UsageError::new(usage));
                };
                values.insert("messageFile".into(), absolute(path, cwd));
            }
            _ => {
                return Err(option_error(Some(word), "tasks send")
                    .unwrap_or_else(|| UsageError::new(usage)))
            }
        }
    }
    if values.contains_key("timeout") && !values.contains_key("waitReply") {
        return Err(UsageError::new(
            "impulse tasks send: --timeout goes with --wait",
        ));
    }
    let name = if main {
        None
    } else {
        operands.first().copied()
    };
    let message: Vec<&String> = operands.iter().skip(usize::from(!main)).copied().collect();
    values.extend(target(name, main, usage)?);
    values.insert("send".into(), name.cloned().unwrap_or_default());
    let from_file = values.contains_key("messageFile");
    let text = match message.as_slice() {
        [] if from_file => return Ok(values.into_iter().collect()),
        [] => return Err(UsageError::new(usage)),
        _ if from_file => {
            return Err(UsageError::new(
                "impulse tasks send: give the message as words, --file or -, not more than one",
            ))
        }
        [dash] if dash.as_str() == "-" => {
            String::from_utf8_lossy(&stdin().unwrap_or_default()).into_owned()
        }
        words => words
            .iter()
            .map(|w| w.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    };
    if text.len() > BRIEF_LIMIT {
        return Err(UsageError::new(
            "impulse tasks send: the message holds more than 16 KB",
        ));
    }
    if text.trim().is_empty() {
        return Err(UsageError::new("impulse tasks send: the message is empty"));
    }
    values.insert("message".into(), text);
    Ok(values.into_iter().collect())
}

/// `impulse tasks reply`'s words.
fn read_reply(words: &[String]) -> Result<Vec<(String, String)>, UsageError> {
    let usage = "usage: impulse tasks reply <task>|--main [--wait [--timeout <seconds>]] [--json]";
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    let mut name: Option<&String> = None;
    let mut main = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--main" => main = true,
            "--json" => {
                values.insert("json".into(), "1".into());
            }
            "--wait" => {
                values.insert("waitReply".into(), "1".into());
            }
            "--timeout" => {
                values.insert("timeout".into(), timeout_value(words.next(), usage)?);
            }
            _ if word.starts_with('-') => return Err(UsageError::new(usage)),
            _ if name.is_none() => name = Some(word),
            _ => return Err(UsageError::new(usage)),
        }
    }
    if values.contains_key("timeout") && !values.contains_key("waitReply") {
        return Err(UsageError::new(
            "impulse tasks reply: --timeout goes with --wait",
        ));
    }
    values.extend(target(name, main, usage)?);
    values.insert("reply".into(), name.cloned().unwrap_or_default());
    Ok(values.into_iter().collect())
}

/// `impulse tasks new`'s words: the title, and its options anywhere among
/// them. `--brief -` reads the brief from standard input; `--brief-file` is
/// read by the command-line tool (`briefFile`).
fn new_task(
    words: &[String],
    cwd: &str,
    stdin: &mut dyn FnMut() -> Option<Vec<u8>>,
) -> Result<Vec<(String, String)>, UsageError> {
    let usage_line = "usage: impulse tasks new <title…> [--from <base>] [--agent <id>] [--brief-file <path> | --brief -] [--move-changes]";
    let mut arguments: std::collections::BTreeMap<String, String> = Default::default();
    let mut title: Vec<&str> = Vec::new();
    let mut words = words.iter();
    let mut options_ended = false;
    while let Some(word) = words.next() {
        if options_ended || !word.starts_with('-') || word == "-" {
            title.push(word);
            continue;
        }
        match word.as_str() {
            "--" => options_ended = true,
            "--move-changes" => {
                arguments.insert("move".into(), "1".into());
            }
            "--from" | "--agent" => {
                let Some(given) = words.next().filter(|given| !given.is_empty()) else {
                    return Err(UsageError::new(usage_line));
                };
                let key = if word == "--from" { "base" } else { "agent" };
                arguments.insert(key.into(), given.clone());
            }
            "--brief-file" => {
                let Some(path) = words.next() else {
                    return Err(UsageError::new(usage_line));
                };
                arguments.insert("briefFile".into(), absolute(path, cwd));
            }
            "--brief" => {
                if words.next().map(String::as_str) != Some("-") {
                    return Err(UsageError::new(
                        "impulse tasks new: --brief takes - (standard input); use --brief-file for a file",
                    ));
                }
                let data = stdin().unwrap_or_default();
                if data.len() > BRIEF_LIMIT {
                    return Err(UsageError::new(
                        "impulse tasks new: the brief holds more than 16 KB",
                    ));
                }
                arguments.insert("brief".into(), String::from_utf8_lossy(&data).into_owned());
            }
            _ => {
                if let Some(error) = option_error(Some(word), "tasks new") {
                    return Err(error);
                }
            }
        }
    }
    if arguments.contains_key("brief") && arguments.contains_key("briefFile") {
        return Err(UsageError::new(
            "impulse tasks new: give --brief or --brief-file, not both",
        ));
    }
    let joined = title.join(" ");
    let joined = joined.trim_matches(is_horizontal_space);
    if joined.is_empty() {
        return Err(UsageError::new(usage_line));
    }
    arguments.insert("new".into(), joined.to_string());
    Ok(arguments.into_iter().collect())
}

/// Foundation's `.whitespaces`: spaces and tabs, not line breaks.
fn is_horizontal_space(c: char) -> bool {
    c == '\t'
        || (c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ))
}

/// `"src/a.swift:12:3"` → `("src/a.swift", 12, 3)`. A trailing non-number
/// isn't a position (`C:` style names stay intact).
pub fn split_location(target: &str) -> (String, Option<i64>, Option<i64>) {
    let mut parts: Vec<&str> = target.split(':').collect();
    let mut numbers: Vec<i64> = Vec::new();
    while parts.len() > 1 && numbers.len() < 2 {
        let Some(value) = parts.last().and_then(|last| json::parse_int(last)) else {
            break;
        };
        numbers.insert(0, value);
        parts.pop();
    }
    (
        parts.join(":"),
        numbers.first().copied(),
        numbers.get(1).copied(),
    )
}

/// `path` made absolute against `cwd`, `~` expanded and `.` and `..`
/// resolved, as Foundation's `standardizingPath` does it.
pub fn absolute(path: &str, cwd: &str) -> String {
    let expanded = expand_tilde(path);
    let joined = if expanded.starts_with('/') {
        expanded
    } else if cwd.ends_with('/') {
        format!("{cwd}{expanded}")
    } else {
        format!("{cwd}/{expanded}")
    };
    standardize(&joined)
}

fn expand_tilde(path: &str) -> String {
    let home = || {
        std::env::var("HOME")
            .ok()
            .filter(|home| !home.is_empty())
            .map(|home| home.trim_end_matches('/').to_string())
    };
    if path == "~" {
        if let Some(home) = home() {
            return home;
        }
    } else if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home() {
            return format!("{home}/{rest}");
        }
    }
    path.to_string()
}

/// An absolute path with `.`, `..` and repeated or trailing slashes
/// removed. On the Mac, a leading `/private` goes when the path exists
/// without it (`/private/tmp/x` is `/tmp/x`), as Foundation has it.
fn standardize(path: &str) -> String {
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(name) => parts.push(name),
            Component::ParentDir => {
                parts.pop();
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    let mut result = PathBuf::from("/");
    for part in parts {
        result.push(part);
    }
    let result = result.to_string_lossy().into_owned();
    if cfg!(target_os = "macos") {
        if let Some(rest) = result.strip_prefix("/private/") {
            let without = format!("/{rest}");
            if Path::new(&without).exists() {
                return without;
            }
        }
    }
    result
}

#[cfg(test)]
mod lifecycle_args_tests {
    use super::*;
    use crate::command::{Command, Target, Tasks};

    #[test]
    fn parses_permission_request_and_session_end_hooks() {
        let env = HashMap::new();
        let mut stdin = || {
            Some(
                br#"{"session_id":"s1","cwd":"/repo","hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"rm -rf tmp","description":"clean temp dir"}}"#
                    .to_vec(),
            )
        };
        let req = request(&["hook".into(), "claude".into()], &env, "/repo", &mut stdin).unwrap();
        assert_eq!(req.argument("event"), Some("PermissionRequest"));
        assert_eq!(req.argument("tool"), Some("Bash"));
        assert_eq!(req.argument("toolCommand"), Some("rm -rf tmp"));
        assert_eq!(req.argument("toolDescription"), Some("clean temp dir"));
        assert!(req
            .argument("toolInput")
            .unwrap()
            .contains("\"command\":\"rm -rf tmp\""));
        let Command::Hook(hook) = req.parsed() else {
            panic!("expected Hook command");
        };
        assert_eq!(hook.event, "PermissionRequest");
        assert_eq!(hook.tool.as_deref(), Some("Bash"));
        assert!(hook.tool_input.is_some());

        let mut end_stdin = || {
            Some(
                br#"{"session_id":"s1","cwd":"/repo","hook_event_name":"SessionEnd","reason":"prompt_input_exit"}"#
                    .to_vec(),
            )
        };
        let end_req = request(
            &["hook".into(), "claude".into()],
            &env,
            "/repo",
            &mut end_stdin,
        )
        .unwrap();
        let Command::Hook(end_hook) = end_req.parsed() else {
            panic!("expected Hook command");
        };
        assert_eq!(end_hook.event, "SessionEnd");
        assert_eq!(end_hook.reason.as_deref(), Some("prompt_input_exit"));
    }

    #[test]
    fn parses_tasks_subscribe_and_events_subcommands() {
        let env = HashMap::new();
        let mut no_stdin = || None;
        let sub = request(
            &[
                "tasks".into(),
                "subscribe".into(),
                "fix-login".into(),
                "--events".into(),
                "turn_end,needs_input".into(),
                "--json".into(),
            ],
            &env,
            "/repo",
            &mut no_stdin,
        )
        .unwrap();
        assert!(!sub.wait);
        assert_eq!(sub.argument("json"), Some("1"));
        assert_eq!(
            sub.parsed(),
            Command::Tasks(Tasks::Subscribe {
                task: Target::Named("fix-login".into()),
                events: vec!["turn_end".into(), "needs_input".into()],
                unsubscribe: false,
            })
        );

        let ev = request(
            &[
                "tasks".into(),
                "events".into(),
                "--cursor".into(),
                "15".into(),
                "--task".into(),
                "fix-login".into(),
                "--main".into(),
                "--events".into(),
                "turn_finished,needs_input".into(),
                "--wait".into(),
                "--timeout".into(),
                "25".into(),
            ],
            &env,
            "/repo",
            &mut no_stdin,
        )
        .unwrap();
        assert!(ev.wait);
        assert_eq!(
            ev.parsed(),
            Command::Tasks(Tasks::Events {
                cursor: 15,
                tasks: vec![Target::Named("fix-login".into()), Target::MainCheckout],
                kinds: vec!["turn_finished".into(), "needs_input".into()],
                wait: true,
                timeout: Some(25.0),
            })
        );
    }
}
