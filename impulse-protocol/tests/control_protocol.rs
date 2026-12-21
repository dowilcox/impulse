//! `impulse`'s command line as requests, and the lines on the socket (the
//! Swift `ControlProtocolTests`, plus the wire format byte for byte).

use std::collections::{BTreeMap, HashMap};

use impulse_protocol::args::{self, split_location, UsageError};
use impulse_protocol::command::{
    AgentStatus, Blocks, Command, Comments, NewTask, ReviewScope, SendMessage, Target, Tasks,
    Workspaces,
};
use impulse_protocol::control::{self, BRIEF_LIMIT, TOKEN_KEY};
use impulse_protocol::{ControlRequest, ControlResponse};

fn env() -> HashMap<String, String> {
    HashMap::from([(TOKEN_KEY.to_string(), "TOKEN-1".to_string())])
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

fn run(args: &[&str], cwd: &str, stdin: Option<&str>) -> Result<ControlRequest, UsageError> {
    let mut input = || stdin.map(|s| s.as_bytes().to_vec());
    args::request(&words(args), &env(), cwd, &mut input)
}

fn parse(args: &[&str]) -> Option<ControlRequest> {
    run(args, "/repo/sub", None).ok()
}

fn parse_stdin(args: &[&str], stdin: &str) -> Option<ControlRequest> {
    run(args, "/repo/sub", Some(stdin)).ok()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn arguments(args: &[&str]) -> Option<BTreeMap<String, String>> {
    parse(args).map(|r| r.arguments)
}

#[test]
fn open_and_edit_resolve_paths_and_positions() {
    let open = parse(&["open", "../src/a.swift:12:3"]).unwrap();
    assert_eq!(open.command, "open");
    assert_eq!(
        open.arguments,
        map(&[
            ("path", "/repo/src/a.swift"),
            ("line", "12"),
            ("column", "3")
        ])
    );
    assert_eq!(open.token.as_deref(), Some("TOKEN-1"));
    assert!(!open.wait);
    let edit = parse(&["edit", "~/notes.md"]).unwrap();
    assert_eq!(edit.command, "open");
    assert!(edit.wait);
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        edit.argument("path"),
        Some(format!("{}/notes.md", home.trim_end_matches('/')).as_str())
    );
}

#[test]
fn pane_commands() {
    assert_eq!(
        arguments(&["split", "down", "npm", "test"]),
        Some(map(&[("direction", "down"), ("command", "npm test")]))
    );
    assert_eq!(arguments(&["split"]), Some(map(&[("direction", "right")])));
    assert_eq!(
        arguments(&["tab", "htop"]),
        Some(map(&[("command", "htop")]))
    );
    assert_eq!(
        arguments(&["review", "last-turn"]),
        Some(map(&[("scope", "last-turn")]))
    );
    assert_eq!(parse(&["review", "everything"]), None);
    assert_eq!(
        arguments(&["status", "waiting", "need", "a", "key"]),
        Some(map(&[("state", "waiting"), ("message", "need a key")]))
    );
    assert_eq!(parse(&["status", "busy"]), None);
    assert_eq!(
        arguments(&["notify", "Build", "done"]),
        Some(map(&[("title", "Build"), ("message", "done")]))
    );
}

#[test]
fn claude_hooks_read_stdin() {
    let stop = parse_stdin(
        &["hook", "claude", "Stop"],
        r#"{"session_id":"s1","hook_event_name":"Stop"}"#,
    )
    .unwrap();
    assert_eq!(stop.argument("event"), Some("Stop"));
    assert_eq!(stop.argument("session"), Some("s1"));
    let notification = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}"#,
    )
    .unwrap();
    assert_eq!(notification.argument("event"), Some("Notification"));
    assert_eq!(
        notification.argument("message"),
        Some("Claude needs your permission to use Bash")
    );
    let failure = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"StopFailure","error":"rate_limit","last_assistant_message":"API Error: Rate limit reached"}"#,
    )
    .unwrap();
    assert_eq!(failure.argument("event"), Some("StopFailure"));
    assert_eq!(
        failure.argument("message"),
        Some("API Error: Rate limit reached")
    );
    let bare = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"StopFailure","error":"overloaded"}"#,
    )
    .unwrap();
    assert_eq!(bare.argument("message"), Some("overloaded"));
}

#[test]
fn pi_extension_events_read_stdin() {
    // The event is the extension's argument; what it's about, stdin.
    let start = parse_stdin(
        &["hook", "pi", "SessionStart"],
        r#"{"session_id":"0193f5a2-7c1e","cwd":"/repo","source":"startup"}"#,
    )
    .unwrap();
    assert_eq!(start.argument("agent"), Some("pi"));
    assert_eq!(start.argument("event"), Some("SessionStart"));
    assert_eq!(start.argument("session"), Some("0193f5a2-7c1e"));
    assert_eq!(start.argument("hookCwd"), Some("/repo"));
    let asking = parse_stdin(
        &["hook", "pi", "prompt.start"],
        r#"{"message":"Impulse asks before this merge"}"#,
    )
    .unwrap();
    assert_eq!(
        asking.argument("message"),
        Some("Impulse asks before this merge")
    );
    let failure = parse_stdin(
        &["hook", "pi", "StopFailure"],
        r#"{"error":"429 rate limited","last_assistant_message":"429 rate limited"}"#,
    )
    .unwrap();
    assert_eq!(failure.argument("message"), Some("429 rate limited"));
    let shell = parse_stdin(
        &["hook", "pi", "PreToolUse"],
        r#"{"tool_name":"bash","tool_input":{"command":"git merge upgrade"}}"#,
    )
    .unwrap();
    assert_eq!(shell.argument("tool"), Some("bash"));
    assert_eq!(shell.argument("toolCommand"), Some("git merge upgrade"));
    let write = parse_stdin(
        &["hook", "pi", "PostToolUse"],
        r#"{"tool_name":"write","tool_input":{"file_path":"/repo/src/a.ts"}}"#,
    )
    .unwrap();
    assert_eq!(write.argument("toolFile"), Some("/repo/src/a.ts"));
}

#[test]
fn oh_my_pi_events_read_stdin_and_name_its_subagents() {
    // The same extension, as `impulse hook omp`.
    let start = parse_stdin(
        &["hook", "omp", "SessionStart"],
        r#"{"session_id":"01a28984-817c","cwd":"/repo","source":"startup"}"#,
    )
    .unwrap();
    assert_eq!(start.argument("agent"), Some("omp"));
    assert_eq!(start.argument("session"), Some("01a28984-817c"));
    // A subagent of its task tool: its id and type, and no session of
    // the pane's to change.
    let started = parse_stdin(
        &["hook", "omp", "SubagentStart"],
        r#"{"agent_id":"0-Explore","agent_type":"explore","cwd":"/repo","description":"0-Explore"}"#,
    )
    .unwrap();
    assert_eq!(started.argument("subagentDescription"), Some("0-Explore"));
    let stop = parse_stdin(
        &["hook", "omp", "SubagentStop"],
        r#"{"agent_id":"0-Explore","agent_type":"explore","cwd":"/repo","last_assistant_message":"Found it."}"#,
    )
    .unwrap();
    assert_eq!(stop.argument("subagent"), Some("0-Explore"));
    assert_eq!(stop.argument("subagentType"), Some("explore"));
    assert_eq!(stop.argument("message"), Some("Found it."));
    assert_eq!(stop.argument("session"), None);
    let inbox = parse_stdin(&["hook", "omp", "inbox"], "never read").unwrap();
    assert!(inbox.wait);
}

#[test]
fn antigravity_hooks_read_their_camel_case_input() {
    let common = r#""conversationId":"8b0e7c1a-4f2d","cwd":"/repo","transcriptPath":"/home/me/.gemini/t.jsonl","workspacePaths":["/repo"],"modelName":"gemini-3-pro","lastUserInput":"fix it""#;
    let hook = |json: String| parse_stdin(&["hook", "agy"], &json).unwrap();
    let start = hook(format!(r#"{{"hookEventName":"SessionStart",{common}}}"#));
    assert_eq!(start.argument("agent"), Some("agy"));
    assert_eq!(start.argument("event"), Some("SessionStart"));
    assert_eq!(start.argument("session"), Some("8b0e7c1a-4f2d"));
    assert_eq!(start.argument("hookCwd"), Some("/repo"));
    // Only a Stop's transcript is read.
    assert_eq!(start.argument("transcriptPath"), None);

    // 64-bit numbers may come as strings, and proto3 omits 0.
    let first = hook(format!(
        r#"{{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":4,{common}}}"#
    ));
    assert_eq!(first.argument("invocation"), Some("0"));
    let omitted_invocation = hook(format!(
        r#"{{"hookEventName":"PreInvocation","initialNumSteps":4,{common}}}"#
    ));
    assert_eq!(omitted_invocation.argument("invocation"), None);
    let later = hook(format!(
        r#"{{"hookEventName":"PreInvocation","invocationNum":"2",{common}}}"#
    ));
    assert_eq!(later.argument("invocation"), Some("2"));

    let shell = hook(format!(
        r#"{{"hookEventName":"PreToolUse","toolCall":{{"id":"t1","name":"run_command","args":{{"CommandLine":"git merge upgrade","Cwd":"/other/repo"}}}},"stepIdx":3,{common}}}"#
    ));
    assert_eq!(shell.argument("tool"), Some("run_command"));
    assert_eq!(shell.argument("toolCommand"), Some("git merge upgrade"));
    assert_eq!(shell.argument("hookCwd"), Some("/other/repo"));
    let shell_rel = hook(format!(
        r#"{{"hookEventName":"PreToolUse","toolCall":{{"id":"t1b","name":"run_command","args":{{"CommandLine":"git merge upgrade","Cwd":"../other"}}}},{common}}}"#
    ));
    assert_eq!(shell_rel.argument("hookCwd"), Some("/other"));
    let edit = hook(format!(
        r#"{{"hookEventName":"PostToolUse","toolCall":{{"id":"t2","name":"edit_file","args":{{"Path":"src/a.ts"}}}},{common}}}"#
    ));
    assert_eq!(edit.argument("toolFile"), Some("/repo/src/a.ts"));
    assert_eq!(edit.argument("toolError"), None);
    let failed_tool = hook(format!(
        r#"{{"hookEventName":"PostToolUse","toolCall":{{"id":"t3","name":"invoke_subagent","args":{{"Role":"write it","TypeName":"coder"}}}},"error":"denied",{common}}}"#
    ));
    assert_eq!(failed_tool.argument("toolError"), Some("1"));
    let failed_tool_obj = hook(format!(
        r#"{{"hookEventName":"PostToolUse","toolCall":{{"id":"t4","name":"invoke_subagent","args":{{"Role":"write it"}}}},"error":{{"message":"rejected"}},{common}}}"#
    ));
    assert_eq!(failed_tool_obj.argument("toolError"), Some("1"));
    let write = hook(format!(
        r#"{{"hookEventName":"PostToolUse","toolCall":{{"name":"write_to_file","args":{{"TargetFile":"/repo/b.md"}}}},{common}}}"#
    ));
    assert_eq!(write.argument("toolFile"), Some("/repo/b.md"));

    let shared = hook(format!(
        r#"{{"hookEventName":"PreToolUse","toolCall":{{"name":"invoke_subagent","args":{{"Role":"write the parser","TypeName":"coder","Workspace":"inherit"}}}},{common}}}"#
    ));
    assert_eq!(shared.argument("toolDescription"), Some("write the parser"));
    assert_eq!(shared.argument("toolSubagentType"), Some("coder"));
    assert_eq!(shared.argument("toolIsolated"), None);
    for workspace in ["branch", "share"] {
        let own = hook(format!(
            r#"{{"hookEventName":"PreToolUse","toolCall":{{"name":"invoke_subagent","args":{{"Role":"r","Workspace":"{workspace}"}}}},{common}}}"#
        ));
        assert_eq!(own.argument("toolIsolated"), Some("1"));
    }

    // A Stop: why it ended, and where its reply is when there's no error.
    let stop = hook(format!(
        r#"{{"hookEventName":"Stop","executionNum":1,"terminationReason":"NO_TOOL_CALL","fullyIdle":true,"continuationActive":true,{common}}}"#
    ));
    assert_eq!(stop.argument("termination"), Some("NO_TOOL_CALL"));
    assert_eq!(
        stop.argument("transcriptPath"),
        Some("/home/me/.gemini/t.jsonl")
    );
    assert_eq!(stop.argument("stopHookActive"), Some("1"));
    assert_eq!(stop.argument("fullyIdle"), Some("1"));
    assert_eq!(stop.argument("message"), None);
    let stop_false = hook(format!(
        r#"{{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,{common}}}"#
    ));
    assert_eq!(stop_false.argument("fullyIdle"), Some("0"));
    let stop_omitted = hook(format!(
        r#"{{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL",{common}}}"#
    ));
    assert_eq!(stop_omitted.argument("fullyIdle"), None);
    let failed = hook(format!(
        r#"{{"hookEventName":"Stop","terminationReason":"ERROR","error":"429: quota exhausted",{common}}}"#
    ));
    assert_eq!(failed.argument("message"), Some("429: quota exhausted"));
    assert_eq!(failed.argument("transcriptPath"), None);

    assert!(run(&["hook", "agy"], "/repo", Some("{}"))
        .unwrap_err()
        .message
        .contains("agy"));
}

#[test]
fn antigravity_replies_come_from_the_transcript() {
    let transcript = [
        r#"{"type":"USER_INPUT","content":"first"}"#,
        r#"{"type":"PLANNER_RESPONSE","content":"old answer"}"#,
        r#"{"type":"USER_INPUT","content":"check the parser"}"#,
        r#"{"type":"PLANNER_RESPONSE","content":"Looking."}"#,
        r#"{"type":"TOOL_RESULT","content":"…"}"#,
        r#"{"type":"PLANNER_RESPONSE","content":"The parser is fine."}"#,
        r#"{"type":"PLANNER_RESPONSE","content":""}"#,
        "not json",
    ]
    .join("\n");
    assert_eq!(
        args::agy_transcript_reply(&transcript, BRIEF_LIMIT).as_deref(),
        Some("The parser is fine.")
    );
    // A new prompt with no response yet: nothing to reply with.
    let pending = format!(
        "{transcript}\n{}",
        r#"{"type":"USER_INPUT","content":"and?"}"#
    );
    assert_eq!(args::agy_transcript_reply(&pending, BRIEF_LIMIT), None);
    // Long replies are cut at a character's edge.
    let long = format!(
        r#"{{"type":"PLANNER_RESPONSE","content":"{}"}}"#,
        "é".repeat(20)
    );
    assert_eq!(args::agy_transcript_reply(&long, 5).as_deref(), Some("éé"));
    let parts = r#"{"type":"PLANNER_RESPONSE","content":[{"text":"a"},"b"]}"#;
    assert_eq!(
        args::agy_transcript_reply(parts, BRIEF_LIMIT).as_deref(),
        Some("ab")
    );
}

#[test]
fn tool_hooks_carry_the_tool_and_what_it_acts_on() {
    let bash = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git merge upgrade"},"cwd":"/repo"}"#,
    )
    .unwrap();
    assert_eq!(bash.argument("event"), Some("PreToolUse"));
    assert_eq!(bash.argument("tool"), Some("Bash"));
    assert_eq!(bash.argument("toolCommand"), Some("git merge upgrade"));
    assert_eq!(bash.argument("hookCwd"), Some("/repo"));
    let edit = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PostToolUse","tool_name":"Edit","tool_input":{"file_path":"/repo/src/a.ts"}}"#,
    )
    .unwrap();
    assert_eq!(edit.argument("toolFile"), Some("/repo/src/a.ts"));
}

#[test]
fn subagent_hooks_say_which_subagent() {
    let call = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PreToolUse","tool_name":"Agent","tool_input":{"description":"write c","prompt":"…","isolation":"worktree","subagent_type":"general-purpose"}}"#,
    )
    .unwrap();
    assert_eq!(call.argument("toolDescription"), Some("write c"));
    assert_eq!(call.argument("toolSubagentType"), Some("general-purpose"));
    assert_eq!(call.argument("toolIsolated"), Some("1"));
    let launched = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PostToolUse","tool_name":"Agent","tool_input":{"description":"write b"},"tool_response":{"status":"async_launched","agentId":"ae2e9"}}"#,
    )
    .unwrap();
    assert_eq!(launched.argument("launched"), Some("ae2e9"));
    assert_eq!(launched.argument("toolIsolated"), None);
    assert_eq!(launched.argument("launchedAsync"), None);
    let in_background = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PostToolUse","tool_name":"Agent","tool_input":{"description":"write b"},"tool_response":{"isAsync":true,"status":"async_launched","agentId":"ae2e9"}}"#,
    )
    .unwrap();
    assert_eq!(in_background.argument("launchedAsync"), Some("1"));
    // The turn Claude Code takes when subagents in the background finish
    // names them; one the user typed names none.
    let notification = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"UserPromptSubmit","prompt":"<task-notification>\n<task-id>ae2e9</task-id>\n<status>completed</status>\n</task-notification>\n<task-notification>\n<task-id>a7cfe</task-id>\n</task-notification>"}"#,
    )
    .unwrap();
    assert_eq!(notification.argument("notified"), Some("ae2e9,a7cfe"));
    // As Claude Code 2.1.312 sends it: the task id is the Agent call's
    // agentId, and the result can hold anything, tags included.
    let real = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"UserPromptSubmit","prompt":"<task-notification>\n<task-id>aa8f7404d79c625df</task-id>\n<tool-use-id>toolu_01DcmzBubEEeQUeq7T6gMXK1</tool-use-id>\n<output-file>/private/tmp/claude-501/work/tasks/aa8f7404d79c625df.output</output-file>\n<status>completed</status>\n<summary>Agent \"Say pong\" finished</summary>\n<note>A task-notification fires each time this agent stops with no live background children of its own. The user can send it another message and resume it, so the same task-id may notify more than once.</note>\n<result>pong <task-id>not-this</task-id></result>\n<usage><subagent_tokens>11136</subagent_tokens><tool_uses>0</tool_uses><duration_ms>2765</duration_ms></usage>\n</task-notification>"}"#,
    )
    .unwrap();
    assert_eq!(real.argument("notified"), Some("aa8f7404d79c625df"));
    let typed = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"UserPromptSubmit","prompt":"what does <task-id>x</task-id> mean?"}"#,
    )
    .unwrap();
    assert_eq!(typed.argument("notified"), None);
    // opencode's subagent tool, as Impulse's plugin reports it, and a
    // background subagent's result reaching the agent.
    let opencode = parse_stdin(
        &["hook", "opencode", "tool.execute.after"],
        r#"{"tool_name":"subagent","tool_input":{"description":"write b","subagent_type":"general"},"tool_response":{"agentId":"ses_b","isAsync":true}}"#,
    )
    .unwrap();
    assert_eq!(opencode.argument("toolDescription"), Some("write b"));
    assert_eq!(opencode.argument("toolSubagentType"), Some("general"));
    assert_eq!(opencode.argument("launched"), Some("ses_b"));
    assert_eq!(opencode.argument("launchedAsync"), Some("1"));
    let reported = parse_stdin(
        &["hook", "opencode", "subagent.stop"],
        r#"{"agent_id":"ses_b","last_assistant_message":"wrote b","subagents_reported":["ses_b"]}"#,
    )
    .unwrap();
    assert_eq!(reported.argument("subagent"), Some("ses_b"));
    assert_eq!(reported.argument("notified"), Some("ses_b"));
    assert_eq!(reported.argument("message"), Some("wrote b"));
    // A shell command's description is no Agent call's.
    let bash = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls","description":"List files"}}"#,
    )
    .unwrap();
    assert_eq!(bash.argument("toolDescription"), None);
    let inside = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"PostToolUse","tool_name":"Write","agent_id":"ae2e9","agent_type":"general-purpose","tool_input":{"file_path":"/r/b.txt"}}"#,
    )
    .unwrap();
    assert_eq!(inside.argument("subagent"), Some("ae2e9"));
    assert_eq!(inside.argument("subagentType"), Some("general-purpose"));
    let stopped = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"SubagentStop","agent_id":"ae2e9","agent_type":"general-purpose","last_assistant_message":"Created b.txt"}"#,
    )
    .unwrap();
    assert_eq!(stopped.argument("message"), Some("Created b.txt"));
    let stop = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"Stop","background_tasks":[{"id":"a1","type":"subagent","status":"running","description":"write c","agent_type":"general-purpose"},{"id":"b2","type":"shell","status":"running","description":"npm run dev","command":"npm run dev"}]}"#,
    )
    .unwrap();
    let background: serde_json::Value =
        serde_json::from_str(stop.argument("background").unwrap()).unwrap();
    assert_eq!(
        background,
        serde_json::json!([{"id": "a1", "agentType": "general-purpose", "description": "write c"}])
    );
    let quiet = parse_stdin(&["hook", "claude"], r#"{"hook_event_name":"Stop"}"#).unwrap();
    assert_eq!(quiet.argument("background"), None);
}

#[test]
fn tasks_lists_and_waits() {
    assert_eq!(arguments(&["tasks"]), Some(map(&[])));
    assert_eq!(arguments(&["tasks", "--json"]), Some(map(&[("json", "1")])));
    let wait = parse(&["tasks", "wait", "interia-upgrade"]).unwrap();
    assert_eq!(wait.arguments, map(&[("wait", "interia-upgrade")]));
    assert!(wait.wait);
    assert_eq!(parse(&["tasks", "wait"]), None);
    assert_eq!(parse(&["tasks", "everything"]), None);
}

#[test]
fn tasks_take_another_repository() {
    assert_eq!(
        arguments(&["tasks", "--repo", "../app", "--json"]),
        Some(map(&[("repository", "/repo/app"), ("json", "1")]))
    );
    assert_eq!(
        arguments(&["tasks", "--json", "--repo", "/code/app", "show", "fix"]),
        Some(map(&[
            ("json", "1"),
            ("repository", "/code/app"),
            ("show", "fix")
        ]))
    );
    let send = arguments(&["tasks", "--repo", "/code/app", "send", "--main", "Hi"]).unwrap();
    assert_eq!(
        send.get("repository").map(String::as_str),
        Some("/code/app")
    );
    assert_eq!(send.get("main").map(String::as_str), Some("1"));
    assert_eq!(parse(&["tasks", "--repo"]), None);
    assert_eq!(parse(&["tasks", "--repo", "--json"]), None);
}

#[test]
fn tasks_send_and_reply() {
    let send = parse(&["tasks", "send", "fix-login", "Also", "add", "a", "test"]).unwrap();
    assert_eq!(
        send.arguments,
        map(&[("send", "fix-login"), ("message", "Also add a test")])
    );
    assert!(send.wait, "until the user answers");
    // Options anywhere before `--`; the main checkout by --main.
    assert_eq!(
        arguments(&[
            "tasks",
            "send",
            "--main",
            "--now",
            "--pane",
            "1a2b3c4d",
            "--wait",
            "--timeout",
            "90",
            "Done?",
            "--",
            "--really"
        ]),
        Some(map(&[
            ("send", ""),
            ("main", "1"),
            ("now", "1"),
            ("pane", "1a2b3c4d"),
            ("waitReply", "1"),
            ("timeout", "90"),
            ("message", "Done? --really"),
        ]))
    );
    assert_eq!(
        parse_stdin(&["tasks", "send", "fix", "-"], "From\nstdin\n")
            .unwrap()
            .argument("message"),
        Some("From\nstdin\n")
    );
    assert_eq!(
        arguments(&["tasks", "send", "fix", "--file", "note.md"]),
        Some(map(&[
            ("send", "fix"),
            ("messageFile", "/repo/sub/note.md")
        ]))
    );
    // Mistakes.
    assert_eq!(parse(&["tasks", "send", "fix"]), None, "no message");
    assert_eq!(parse(&["tasks", "send"]), None);
    assert_eq!(parse(&["tasks", "send", "fix", "--file", "a", "b"]), None);
    assert_eq!(
        parse(&["tasks", "send", "fix", "--timeout", "5", "x"]),
        None
    );
    assert_eq!(
        parse(&["tasks", "send", "fix", "--timeout", "-1", "--wait", "x"]),
        None
    );
    assert_eq!(parse(&["tasks", "send", "fix", "--force", "x"]), None);
    assert_eq!(parse(&["tasks", "send", "fix", "   "]), None);
    let large = "x".repeat(BRIEF_LIMIT + 1);
    assert_eq!(parse(&["tasks", "send", "fix", &large]), None);

    let reply = parse(&["tasks", "reply", "fix", "--json"]).unwrap();
    assert_eq!(reply.arguments, map(&[("reply", "fix"), ("json", "1")]));
    assert!(!reply.wait);
    let waiting = parse(&["tasks", "reply", "--main", "--wait"]).unwrap();
    assert_eq!(
        waiting.arguments,
        map(&[("reply", ""), ("main", "1"), ("waitReply", "1")])
    );
    assert!(waiting.wait);
    assert_eq!(parse(&["tasks", "reply"]), None);
    assert_eq!(parse(&["tasks", "reply", "a", "b"]), None);
    assert_eq!(
        parse(&["tasks", "reply", "a", "--main"]),
        None,
        "one or the other"
    );
    assert_eq!(
        arguments(&["tasks", "wait", "--main"]),
        Some(map(&[("wait", ""), ("main", "1")]))
    );
    assert_eq!(parse(&["tasks", "wait", "a", "--timeout"]), None);
    assert_eq!(
        arguments(&["tasks", "wait", "a", "/r/b", "--main"]),
        Some(map(&[("wait", "a\n/r/b"), ("main", "1")]))
    );
}

#[test]
fn the_inbox_waits_and_acknowledges() {
    let inbox = parse_stdin(&["hook", "pi", "inbox", "--ack", "m3"], "never read").unwrap();
    assert_eq!(
        inbox.arguments,
        map(&[("agent", "pi"), ("event", "inbox"), ("ack", "m3")])
    );
    assert!(inbox.wait);
    assert_eq!(
        arguments(&["hook", "opencode", "inbox"]),
        Some(map(&[("agent", "opencode"), ("event", "inbox")]))
    );
    assert_eq!(parse(&["hook", "pi", "inbox", "--ack"]), None);
}

#[test]
fn stop_hooks_carry_the_last_message() {
    let stop = parse_stdin(
        &["hook", "claude"],
        r#"{"hook_event_name":"Stop","last_assistant_message":"Added it.","stop_hook_active":true}"#,
    )
    .unwrap();
    assert_eq!(stop.argument("message"), Some("Added it."));
    assert_eq!(stop.argument("stopHookActive"), Some("1"));
    // Codex's Stop hook names its event and writes its input to stdin.
    let codex = parse_stdin(
        &["hook", "codex", "Stop"],
        r#"{"hook_event_name":"Stop","last_assistant_message":"Done.","stop_hook_active":false,"session_id":"t1"}"#,
    )
    .unwrap();
    assert_eq!(
        codex.arguments,
        map(&[
            ("agent", "codex"),
            ("event", "Stop"),
            ("message", "Done."),
            ("session", "t1")
        ])
    );
}

#[test]
fn tasks_show_new_finish_and_archive() {
    assert_eq!(
        arguments(&["tasks", "show", "fix-elevation"]),
        Some(map(&[("show", "fix-elevation")]))
    );
    assert_eq!(
        arguments(&["tasks", "show", "fix-elevation", "--json"]),
        Some(map(&[("show", "fix-elevation"), ("json", "1")]))
    );
    assert_eq!(parse(&["tasks", "show"]), None);
    assert!(parse(&["tasks", "finish", "x"]).unwrap().wait);
    assert_eq!(
        arguments(&["tasks", "archive", "x"]),
        Some(map(&[("archive", "x")]))
    );
    let new = parse(&[
        "tasks",
        "new",
        "Fix",
        "the",
        "units",
        "--from",
        "origin/main",
        "--agent",
        "claude",
        "--move-changes",
    ])
    .unwrap();
    assert_eq!(
        new.arguments,
        map(&[
            ("new", "Fix the units"),
            ("base", "origin/main"),
            ("agent", "claude"),
            ("move", "1")
        ])
    );
    assert!(new.wait);
    let piped = parse_stdin(&["tasks", "new", "Docs", "--brief", "-"], "Write the docs.").unwrap();
    assert_eq!(piped.argument("brief"), Some("Write the docs."));
    assert_eq!(
        parse(&["tasks", "new", "Docs", "--brief-file", "notes.md"])
            .unwrap()
            .argument("briefFile"),
        Some("/repo/sub/notes.md")
    );
    assert_eq!(
        parse(&["tasks", "new", "Docs", "--brief", "notes.md"]),
        None
    );
    assert_eq!(parse(&["tasks", "new", "--agent", "claude"]), None);
    assert_eq!(parse(&["tasks", "new", "x", "--force"]), None);
    assert_eq!(
        parse(&["tasks", "new", "--", "--odd", "title"])
            .unwrap()
            .argument("new"),
        Some("--odd title")
    );
    let large = "x".repeat(BRIEF_LIMIT + 1);
    assert_eq!(
        parse_stdin(&["tasks", "new", "x", "--brief", "-"], &large),
        None
    );
}

#[test]
fn workspace_commands() {
    assert_eq!(arguments(&["turns", "--json"]), Some(map(&[("json", "1")])));
    assert_eq!(parse(&["turns", "extra"]), None);
    assert_eq!(arguments(&["comments"]), Some(map(&[])));
    assert_eq!(
        arguments(&["comments", "../src/a.ts", "--json"]),
        Some(map(&[("path", "/repo/src/a.ts"), ("json", "1")]))
    );
    assert_eq!(
        arguments(&["comments", "resolve", "c1", "Fixed", "it"]),
        Some(map(&[("resolve", "c1"), ("note", "Fixed it")]))
    );
    assert_eq!(parse(&["comments", "resolve"]), None);
    assert_eq!(
        arguments(&["problems", "--errors"]),
        Some(map(&[("errors", "1")]))
    );
    assert_eq!(parse(&["problems", "a.ts", "b.ts"]), None);
    assert_eq!(
        arguments(&["blocks", "show", "ab12:7", "--lines", "20"]),
        Some(map(&[("show", "ab12:7"), ("lines", "20")]))
    );
    assert_eq!(
        parse(&["blocks", "show", "ab12:7", "--lines", "none"]),
        None
    );
    assert_eq!(parse(&["blocks", "everything"]), None);
    assert_eq!(
        arguments(&["turns", "--limit", "3", "--json"]),
        Some(map(&[("limit", "3"), ("json", "1")]))
    );
    assert_eq!(parse(&["turns", "--limit", "0"]), None);
    assert_eq!(
        parse(&["unsaved", "--limit", "3"]),
        None,
        "only turns takes a limit"
    );
    assert_eq!(parse(&["unsaved"]).unwrap().command, "unsaved");
    assert_eq!(
        arguments(&["project", "--json"]),
        Some(map(&[("json", "1")]))
    );
    assert_eq!(parse(&["editor", "--json"]).unwrap().command, "editor");
    assert_eq!(parse(&["editor", "now"]), None);
}

#[test]
fn window_workspaces() {
    assert_eq!(arguments(&["workspaces"]), Some(map(&[])));
    assert_eq!(
        arguments(&["workspaces", "--json"]),
        Some(map(&[("json", "1")]))
    );
    let open = parse(&["workspaces", "open", "../web", "--focus"]).unwrap();
    assert_eq!(
        open.arguments,
        map(&[("open", "/repo/web"), ("focus", "1")])
    );
    assert!(!open.wait);
    assert_eq!(parse(&["workspaces", "open"]), None);
    assert_eq!(parse(&["workspaces", "open", "a", "b"]), None);
    let close = parse(&["workspaces", "close", "web"]).unwrap();
    assert_eq!(close.arguments, map(&[("close", "web")]), "a listed name");
    assert!(close.wait);
    assert_eq!(
        arguments(&["workspaces", "close", "../web"]),
        Some(map(&[("close", "/repo/web")])),
        "a folder"
    );
    assert_eq!(parse(&["workspaces", "close"]), None);
    assert_eq!(parse(&["workspaces", "shut", "web"]), None);
}

#[test]
fn responses_carry_structured_data() {
    let response = ControlResponse {
        ok: true,
        message: Some("text".into()),
        data: Some(br#"{"a":1}"#.to_vec()),
    };
    let line = control::encode_line(&response);
    let decoded: ControlResponse = control::decode(&line[..line.len() - 1]).unwrap();
    assert_eq!(decoded, response);
    // An older app's answer has no data.
    let old: ControlResponse = control::decode(br#"{"ok":true,"message":"hi"}"#).unwrap();
    assert_eq!(old.data, None);
}

#[test]
fn opencode_plugin_events_read_stdin() {
    let edit = parse_stdin(
        &["hook", "opencode", "tool.execute.after"],
        r#"{"session_id":"ses_1","cwd":"/repo","tool_name":"write","tool_input":{"file_path":"/repo/src/a.ts"}}"#,
    )
    .unwrap();
    assert_eq!(
        edit.arguments,
        map(&[
            ("agent", "opencode"),
            ("event", "tool.execute.after"),
            ("session", "ses_1"),
            ("hookCwd", "/repo"),
            ("tool", "write"),
            ("toolFile", "/repo/src/a.ts"),
        ])
    );
    let start = parse_stdin(&["hook", "opencode", "start"], r#"{"cwd":"/repo"}"#).unwrap();
    assert_eq!(start.argument("event"), Some("start"));
    assert_eq!(start.argument("session"), None);
    assert_eq!(
        parse_stdin(&["hook", "opencode"], "{}"),
        None,
        "the plugin always names its event"
    );
}

#[test]
fn codex_notify_passes_json_as_an_argument() {
    let turn = parse(&[
        "hook",
        "codex",
        r#"{"type":"agent-turn-complete","last-assistant-message":"All done"}"#,
    ]);
    assert_eq!(
        turn.map(|t| t.arguments),
        Some(map(&[
            ("agent", "codex"),
            ("event", "agent-turn-complete"),
            ("message", "All done")
        ]))
    );
}

#[test]
fn usage_errors() {
    assert_eq!(parse(&[]), None);
    assert_eq!(parse(&["open"]), None);
    assert_eq!(parse(&["frobnicate"]), None);
    let mut no_input = || None;
    let error =
        args::request(&words(&["--help"]), &HashMap::new(), "/", &mut no_input).unwrap_err();
    assert!(error.message.contains("impulse open"));
}

#[test]
fn unknown_options_are_usage_errors() {
    let error = |args: &[&str]| run(args, "/repo", None).err();
    // There's no `edit --wait`: it mustn't open a file named "--wait".
    assert!(error(&["edit", "--wait", "notes.md"])
        .unwrap()
        .message
        .starts_with("impulse edit: unknown option '--wait'"));
    assert!(!error(&["open", "notes.md", "-n"]).unwrap().is_help);
    assert!(error(&["tab", "--new"]).is_some());
    assert!(error(&["split", "down", "-x"]).is_some());
    assert!(error(&["notify", "-t", "Build"]).is_some());
    assert!(error(&["checkpoint", "--all"]).is_some());
    // Help after a command is a request for usage, not a mistake.
    assert!(error(&["edit", "--help"]).unwrap().is_help);
    assert!(error(&["review", "-h"]).unwrap().is_help);
    // `--` ends options; a command's own options pass through.
    assert_eq!(
        parse(&["open", "--", "-odd-name.txt"])
            .unwrap()
            .argument("path"),
        Some("/repo/sub/-odd-name.txt")
    );
    assert_eq!(
        arguments(&["tab", "ls", "-la"]),
        Some(map(&[("command", "ls -la")]))
    );
    assert_eq!(
        parse(&["split", "right", "npm", "test", "--", "--watch"])
            .unwrap()
            .argument("command"),
        Some("npm test -- --watch")
    );
    assert_eq!(
        parse(&["checkpoint", "--", "-v2 rework"])
            .unwrap()
            .argument("message"),
        Some("-v2 rework")
    );
}

#[test]
fn lines_round_trip() {
    let request = ControlRequest {
        command: "open".into(),
        token: Some("t".into()),
        cwd: Some("/x".into()),
        arguments: map(&[("path", "/x/y")]),
        wait: true,
    };
    let line = control::encode_line(&request);
    assert_eq!(line.last(), Some(&b'\n'));
    let decoded: ControlRequest = control::decode(&line[..line.len() - 1]).unwrap();
    assert_eq!(decoded, request);
    assert_eq!(
        split_location("a:b.swift"),
        ("a:b.swift".to_string(), None, None)
    );
}

// Beyond the Swift tests: the bytes themselves, and the typed view.

#[test]
fn lines_are_the_swift_apps_byte_for_byte() {
    let request = ControlRequest {
        command: "open".into(),
        token: Some("t".into()),
        cwd: Some("/x".into()),
        arguments: map(&[("path", "/x/y"), ("line", "3")]),
        wait: true,
    };
    assert_eq!(
        String::from_utf8(control::encode_line(&request)).unwrap(),
        "{\"arguments\":{\"line\":\"3\",\"path\":\"\\/x\\/y\"},\"command\":\"open\",\"cwd\":\"\\/x\",\"token\":\"t\",\"wait\":true}\n"
    );
    // Absent fields are left out, as Swift's encoder leaves out nil.
    assert_eq!(
        String::from_utf8(control::encode_line(&ControlRequest::new("ping"))).unwrap(),
        "{\"arguments\":{},\"command\":\"ping\",\"wait\":false}\n"
    );
    // Data is base64, as JSONEncoder writes it.
    let response = ControlResponse {
        ok: true,
        message: Some("a/b".into()),
        data: Some(br#"{"a":1}"#.to_vec()),
    };
    assert_eq!(
        String::from_utf8(control::encode_line(&response)).unwrap(),
        "{\"data\":\"eyJhIjoxfQ==\",\"message\":\"a\\/b\",\"ok\":true}\n"
    );
    // What the Swift app sends decodes, escaped slashes and all.
    let swift: ControlResponse =
        control::decode(br#"{"data":"eyJhIjoxfQ==","message":"a\/b","ok":false}"#).unwrap();
    assert_eq!(swift.message.as_deref(), Some("a/b"));
    assert_eq!(swift.data_json(), Some(serde_json::json!({"a": 1})));
    // A request without its arguments isn't one (Swift requires them too).
    assert!(control::decode::<ControlRequest>(br#"{"command":"ping"}"#).is_err());
    assert!(control::decode::<ControlResponse>(br#"{"ok":true,"data":"not base64!"}"#).is_err());
}

#[test]
fn requests_read_as_commands() {
    let command = |args: &[&str]| parse(args).unwrap().parsed();
    assert_eq!(
        command(&["open", "a.rs:3"]),
        Command::Open {
            path: Some("/repo/sub/a.rs".into()),
            line: Some(3),
            column: None,
            background: false
        }
    );
    assert_eq!(
        command(&["review", "staged"]),
        Command::Review {
            scope: ReviewScope::Staged,
            background: false
        }
    );
    assert_eq!(
        command(&["status", "waiting"]),
        Command::Status {
            state: AgentStatus::NeedsInput,
            message: None
        }
    );
    assert_eq!(command(&["tasks"]), Command::Tasks(Tasks::List));
    assert_eq!(
        command(&["tasks", "wait", "x"]),
        Command::Tasks(Tasks::Wait {
            tasks: vec![Target::Named("x".into())],
            timeout: None
        })
    );
    assert_eq!(
        command(&["tasks", "wait", "--main", "--timeout", "30"]),
        Command::Tasks(Tasks::Wait {
            tasks: vec![Target::MainCheckout],
            timeout: Some(30.0)
        })
    );
    // Several, in any repository by path, waited on until the first stops.
    assert_eq!(
        command(&["tasks", "wait", "a", "/r/b.worktrees/fix", "--main"]),
        Command::Tasks(Tasks::Wait {
            tasks: vec![
                Target::Named("a".into()),
                Target::Named("/r/b.worktrees/fix".into()),
                Target::MainCheckout
            ],
            timeout: None
        })
    );
    assert_eq!(
        command(&["tasks", "send", "fix", "--now", "--wait", "Also", "this"]),
        Command::Tasks(Tasks::Send(SendMessage {
            task: Target::Named("fix".into()),
            message: "Also this".into(),
            now: true,
            pane: None,
            wait: Some(None),
        }))
    );
    assert_eq!(
        command(&["tasks", "reply", "--main", "--wait", "--timeout", "5"]),
        Command::Tasks(Tasks::Reply {
            task: Target::MainCheckout,
            wait: Some(Some(5.0)),
        })
    );
    assert_eq!(
        command(&["tasks", "reply", "fix"]),
        Command::Tasks(Tasks::Reply {
            task: Target::Named("fix".into()),
            wait: None,
        })
    );
    assert_eq!(
        command(&["tasks", "new", "Fix", "--agent", "claude"]),
        Command::Tasks(Tasks::New(NewTask {
            title: "Fix".into(),
            agent: Some("claude".into()),
            ..Default::default()
        }))
    );
    assert_eq!(
        command(&["comments", "resolve", "c1", "Done"]),
        Command::Comments(Comments::Resolve {
            id: "c1".into(),
            note: "Done".into()
        })
    );
    assert_eq!(
        command(&["blocks", "show", "ab:1", "--lines", "5"]),
        Command::Blocks(Blocks::Show {
            id: "ab:1".into(),
            lines: Some(5)
        })
    );
    assert_eq!(
        command(&["workspaces", "open", "/w", "--focus"]),
        Command::Workspaces(Workspaces::Open {
            path: "/w".into(),
            focus: true
        })
    );
    assert_eq!(
        command(&["workspaces", "close", "web"]),
        Command::Workspaces(Workspaces::Close("web".into()))
    );
    assert_eq!(
        command(&["workspaces"]),
        Command::Workspaces(Workspaces::List)
    );
    assert_eq!(command(&["editor"]), Command::Editor);
    assert_eq!(
        command(&["tab", "npm", "start"]),
        Command::Tab {
            command: Some("npm start".into()),
            background: false
        }
    );
    let mut close = ControlRequest::new("close-terminal");
    close.arguments.insert("terminal".into(), "1a2b".into());
    assert_eq!(
        close.parsed(),
        Command::CloseTerminal {
            terminal: "1a2b".into()
        }
    );
    assert_eq!(ControlRequest::new("mcp-tools").parsed(), Command::McpTools);
    assert_eq!(
        ControlRequest::new("frobnicate").parsed(),
        Command::Unknown("frobnicate".into())
    );
    assert!(parse(&["turns", "--json"]).unwrap().wants_json());
}
