#!/usr/bin/env node
// Stand-in for Antigravity's CLI (agy) in the smoke checks, installed as
// ~/bin/agy in the demo home. It reads the hooks Agent Integration put in
// ~/.gemini/config/hooks.json and runs them as agy does: each named hook's
// command for the event (a tool event's only where its matcher matches the
// tool), with the event's camelCase JSON on stdin, its output read back
// strictly (anything but the keys agy knows fails). Its MCP server, from
// ~/.gemini/config/mcp_config.json, is started the same way, with the
// terminal's own environment. It never talks to any model. What the hooks
// answered is saved in ~/agy/<mode>.json, then it waits like an agent at
// its prompt (but `idle`, which quits).
//
//   agy idle      a session starts (an older Impulse's hooks: out of date)
//   agy turn      a session, a prompt, an edit of a file a task also
//                 changes (its note comes with the next model call),
//                 Impulse's list_tasks through the MCP server, done
//   agy merge     a prompt, then git merge of a busy task's branch: asked
//   agy canceled  a prompt stopped with Esc
//   agy failed    a prompt whose turn ends on the provider's error
//   agy subagent  invoke_subagent: the subagent's own conversation edits a
//                 file, waits for ~/agy/subagent-go, and finishes; the
//                 agent's turn and session are its own throughout
//   agy background  invoke_subagent, and the turn stops while the subagent
//                 runs on (proto3-omitted fullyIdle); once ~/agy/background-go
//                 appears it finishes, and a turn of the agent's own
//                 takes its result and ends fully idle
//   agy inbox     a prompt that works until ~/agy/inbox-go appears: its
//                 Stop gets the message waiting for it, it carries on and
//                 answers in its transcript

import { spawn, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const mode = process.argv[2] ?? "idle";
const home = homedir();
const cwd = process.cwd();
const out = join(home, "agy");
mkdirSync(out, { recursive: true });
const conversation = `8b0e7c1a-smoke-${mode}`;
const transcript = join(out, `${mode}-transcript.jsonl`);
writeFileSync(transcript, "");
const pause = (seconds) => new Promise((done) => setTimeout(done, seconds * 1000));
const result = { hooks: [], invalid: [] };

// What agy accepts from each event's hook (protojson, unknown keys fail).
const ALLOWED = {
  SessionStart: ["injectSteps"],
  PreInvocation: ["injectSteps"],
  PreToolUse: ["decision", "reason"],
  PostToolUse: [],
  Stop: ["decision", "reason"],
};

const config = (() => {
  try {
    return JSON.parse(readFileSync(join(home, ".gemini/config/hooks.json"), "utf8"));
  } catch {
    return {};
  }
})();

// Each named hook's handlers for the event and tool, as agy picks them.
function handlers(event, tool) {
  const found = [];
  for (const events of Object.values(config)) {
    for (const entry of events?.[event] ?? []) {
      if (entry.hooks) {
        if (tool && entry.matcher && !new RegExp(`^(?:${entry.matcher})$`).test(tool)) continue;
        found.push(...entry.hooks);
      } else {
        found.push(entry);
      }
    }
  }
  return found.filter((h) => h.type === "command");
}

// Run an event's hooks; their answers, merged.
function hook(event, fields = {}, conversationId = conversation) {
  const input = {
    hookEventName: event,
    conversationId,
    cwd,
    transcriptPath: transcript,
    workspacePaths: [cwd],
    modelName: "gemini-smoke",
    lastUserInput: "Add photos",
    ...fields,
  };
  const merged = {};
  for (const handler of handlers(event, fields.toolCall?.name)) {
    const run = spawnSync("sh", ["-c", handler.command], {
      input: JSON.stringify(input),
      encoding: "utf8",
    });
    const text = run.stdout.trim();
    let answer;
    try {
      answer = JSON.parse(text);
    } catch {
      answer = undefined;
    }
    const known = ALLOWED[event] ?? [];
    if (
      run.status !== 0 ||
      answer === null ||
      typeof answer !== "object" ||
      Object.keys(answer).some((key) => !known.includes(key))
    ) {
      result.invalid.push({ event, status: run.status, text });
      continue;
    }
    Object.assign(merged, answer);
  }
  result.hooks.push({ event, conversationId, tool: fields.toolCall?.name ?? null, answer: merged });
  return merged;
}

const injected = (answer) =>
  (answer.injectSteps ?? []).map((step) => step.systemMessage?.systemMessage ?? "").join("\n");
const say = (type, content) =>
  appendFileSync(transcript, JSON.stringify({ type, content }) + "\n");
const tool = (name, args) => ({ toolCall: { id: `t-${name}`, name, args } });

// Impulse's tools, from the MCP server agy starts.
async function listTasks() {
  let server;
  try {
    const entry = JSON.parse(readFileSync(join(home, ".gemini/config/mcp_config.json"), "utf8"))
      .mcpServers?.impulse;
    if (!entry) return null;
    server = spawn(entry.command, entry.args ?? [], {
      stdio: ["pipe", "pipe", "inherit"],
      env: entry.env ? { ...process.env, ...entry.env } : process.env,
    });
  } catch {
    return null;
  }
  let buffer = "";
  const replies = new Map();
  server.stdout.on("data", (data) => {
    buffer += data;
    let end;
    while ((end = buffer.indexOf("\n")) >= 0) {
      const line = buffer.slice(0, end);
      buffer = buffer.slice(end + 1);
      try {
        const message = JSON.parse(line);
        if (message.id !== undefined) replies.set(message.id, message);
      } catch {}
    }
  });
  const send = (message) => server.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
  send({ id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {} } });
  send({ method: "notifications/initialized" });
  send({ id: 2, method: "tools/call", params: { name: "list_tasks", arguments: {} } });
  for (let i = 0; i < 100 && !replies.has(2); i++) await pause(0.1);
  server.stdin.end();
  server.kill();
  const reply = replies.get(2);
  return reply?.result?.content?.map((part) => part.text).join("\n") ?? null;
}

// Let Impulse notice the process before the first hook arrives.
await pause(2.5);
result.start = injected(hook("SessionStart"));
console.log(`Antigravity (stand-in): ${mode}`);

if (mode !== "idle") {
  say("USER_INPUT", "Add photos");
  hook("PreInvocation", { invocationNum: 0, initialNumSteps: 0 });
}

if (mode === "turn") {
  // Overlaps are worked out in the background: give them a moment.
  await pause(3);
  const edit = tool("edit_file", { Path: "src/photos.ts" });
  result.beforeEdit = hook("PreToolUse", edit);
  result.afterEdit = hook("PostToolUse", edit);
  result.nextCall = injected(hook("PreInvocation", { invocationNum: "1" }));
  result.listTasks = await listTasks();
  say("PLANNER_RESPONSE", "Photos added.");
  result.stop = hook("Stop", { executionNum: 1, terminationReason: "NO_TOOL_CALL", fullyIdle: true });
  console.log("Done.");
} else if (mode === "merge") {
  const mergeCmd = tool("run_command", { CommandLine: "git merge add-trail-photos" });
  result.merge = hook("PreToolUse", mergeCmd);
  hook("PostToolUse", mergeCmd);
  say("PLANNER_RESPONSE", "Merged.");
  hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true });
  console.log("Done.");
} else if (mode === "canceled") {
  await pause(4);
  result.stop = hook("Stop", { terminationReason: "USER_CANCELED", fullyIdle: true });
  console.log("Canceled.");
} else if (mode === "failed") {
  await pause(1);
  result.stop = hook("Stop", {
    terminationReason: "ERROR",
    error: "429 Too Many Requests: quota exhausted",
    fullyIdle: true,
  });
  console.log("Error: 429 Too Many Requests: quota exhausted");
} else if (mode === "subagent") {
  const call = tool("invoke_subagent", { Role: "write the notes", TypeName: "coder", Workspace: "inherit" });
  result.launch = hook("PreToolUse", call);
  // The subagent: a conversation of its own, through the same hooks.
  const child = `${conversation}-child`;
  result.childStart = hook("SessionStart", {}, child);
  hook("PreInvocation", { invocationNum: 0 }, child);
  const write = tool("write_to_file", { TargetFile: join(cwd, "NOTES.md") });
  hook("PreToolUse", write, child);
  hook("PostToolUse", write, child);
  writeFileSync(join(out, "subagent-ready"), "");
  while (!existsSync(join(out, "subagent-go"))) await pause(0.5);
  say("PLANNER_RESPONSE", "Notes written.");
  result.childStop = hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true }, child);
  hook("PostToolUse", call);
  hook("PreInvocation", { invocationNum: 1 });
  say("PLANNER_RESPONSE", "The subagent wrote the notes.");
  result.stop = hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true });
  console.log("Done.");
} else if (mode === "background") {
  const call = tool("invoke_subagent", { Role: "survey the code", TypeName: "coder", Workspace: "inherit" });
  hook("PreToolUse", call);
  const child = `${conversation}-child`;
  hook("SessionStart", {}, child);
  // Proto3 omits invocationNum when 0 and fullyIdle when false.
  hook("PreInvocation", {}, child);
  hook("PostToolUse", call);
  say("PLANNER_RESPONSE", "The subagent is surveying the code.");
  result.firstStop = hook("Stop", { terminationReason: "NO_TOOL_CALL" });
  writeFileSync(join(out, "background-waiting"), "");
  while (!existsSync(join(out, "background-go"))) await pause(0.5);
  result.childStop = hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true }, child);
  writeFileSync(join(out, "background-child-done"), "");
  // Antigravity hands the result to a turn of the agent's own.
  hook("PreInvocation", {});
  say("PLANNER_RESPONSE", "The survey is in.");
  result.stop = hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true });
  console.log("Done.");
} else if (mode === "inbox") {
  writeFileSync(join(out, "inbox-working"), "");
  while (!existsSync(join(out, "inbox-go"))) await pause(0.5);
  say("PLANNER_RESPONSE", "Working on photos.");
  result.firstStop = hook("Stop", { terminationReason: "NO_TOOL_CALL", fullyIdle: true });
  if (result.firstStop.decision === "continue") {
    // Carries on with the message as agy does: a call to the model, and
    // its answer.
    console.log(`Message: ${result.firstStop.reason.split("\n").find((l) => l.trim()) ?? ""}`);
    say("USER_INPUT", result.firstStop.reason);
    hook("PreInvocation", { invocationNum: 0 });
    await pause(1);
    say("PLANNER_RESPONSE", "Hello from Antigravity.");
    result.secondStop = hook("Stop", {
      terminationReason: "NO_TOOL_CALL",
      fullyIdle: true,
      continuationActive: true,
    });
  }
  console.log("Done.");
}

writeFileSync(join(out, `${mode}.json`), JSON.stringify(result));
if (mode !== "idle") setInterval(() => {}, 1000);
