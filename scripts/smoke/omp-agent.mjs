#!/usr/bin/env node
// Stand-in for Oh My Pi (omp) in the smoke checks, installed as ~/bin/omp
// in the demo home. It loads Impulse's extension from where omp would
// (~/.omp/agent/extensions/impulse.js, put there by Agent Integration) and
// calls it as omp 19's extension runner does: its API (with the methods Pi
// has no counterpart for, which tell the extension it runs in omp), its
// events in their order (session_start with no reason and not waited
// for before the first turn, a run's end as an
// agent_end that won't continue, Esc's as an aborted one, a tool call's
// approval, before_agent_start with the system prompt as a list), a
// tool_call handler's block, a tool_result handler's additionalContext,
// and a subagent of its task tool as the extension loaded again in the
// same process, with a context that says so. It never talks to any model.
// What the extension hands back is saved in ~/omp/<mode>.json, then it
// waits, like an agent at its prompt.
//
//   omp idle     a session, then waits
//   omp turn     a prompt, a bash call waiting for approval, an edit of a
//                file a task also changes (its path only in the result's
//                details), a subagent that edits and finishes mid-turn,
//                Impulse's list_tasks tool, done
//   omp merge    a prompt, then git merge of a busy task's branch: asked
//                about, approved, run
//   omp failed   a prompt whose run ends on the provider's error
//   omp aborted  a prompt stopped with Esc
//   omp nested   an omp started by the pane's omp: tools, and no reports
//   omp inbox    waits at its prompt for other agents' messages; each runs
//                a turn that answers it

import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const mode = process.argv[2] ?? "idle";
const home = homedir();
const cwd = process.cwd();
const out = join(home, "omp");
const sessionId = `01a28984-smoke-${mode}`;
const sessionFile = join(home, ".omp/agent/sessions", `${sessionId}.jsonl`);
const pause = (seconds) =>
  new Promise((done) => setTimeout(done, seconds * 1000));
const extension = join(home, ".omp/agent/extensions/impulse.js");
mkdirSync(out, { recursive: true });

// One loaded copy of the extension: omp's API for it, and its context.
function host(agent) {
  const handlers = {};
  const tools = new Map();
  const api = {
    on(event, handler) {
      (handlers[event] ??= []).push(handler);
    },
    registerTool(tool) {
      tools.set(tool.name, tool);
    },
    // omp's own: Pi has nothing like them.
    registerTodoBackend() {},
    registerFileWriteFallback() {},
    // omp's: mid-run a message is queued (deliverAs); idle it's a prompt,
    // which settles when its turn does.
    sendUserMessage(text, options) {
      received.push({ text, deliverAs: options?.deliverAs ?? null });
      return answer(text);
    },
  };
  const asked = [];
  const ctx = {
    cwd,
    hasUI: true,
    agent,
    sessionManager: {
      getSessionFile: () =>
        agent.kind === "sub"
          ? join(sessionFile.replace(/\.jsonl$/, ""), `${agent.id}.jsonl`)
          : sessionFile,
      getSessionId: () =>
        agent.kind === "sub" ? `${sessionId}-${agent.id}` : sessionId,
    },
    ui: {
      notify: (message, type) => notes.push({ message, type: type ?? "info" }),
      // omp's dialog: no events of its own; answered after a moment.
      confirm: async (title, message) => {
        asked.push({ title, message });
        await pause(4);
        return true;
      },
    },
  };
  const emit = async (type, event = {}) => {
    let result;
    for (const handler of handlers[type] ?? []) {
      const answer = await handler({ type, ...event }, ctx);
      if (answer !== undefined) result = answer;
    }
    return result;
  };
  // tool_call: the first handler that blocks wins.
  const toolCall = async (toolName, input) => {
    for (const handler of handlers.tool_call ?? []) {
      const result = await handler(
        { type: "tool_call", toolCallId: "call_1", toolName, input },
        ctx,
      );
      if (result?.block) return result;
    }
    return undefined;
  };
  // tool_result: what each handler adds for the model to read.
  const toolResult = async (toolName, input, details) => {
    const added = [];
    for (const handler of handlers.tool_result ?? []) {
      const result = await handler(
        {
          type: "tool_result",
          toolCallId: "call_1",
          toolName,
          input,
          content: [{ type: "text", text: "Done." }],
          details,
          isError: false,
        },
        ctx,
      );
      if (result?.additionalContext) added.push(result.additionalContext);
    }
    return added.join("\n\n");
  };
  const load = async (url) => {
    await (await import(url)).default(api);
  };
  return { api, tools, asked, emit, toolCall, toolResult, load };
}

const received = [];
const notes = [];
const result = {};
let main;

// A run's end: only one that won't continue ends it.
const end = async (instance, message) => {
  await instance.emit("agent_end", { messages: [message], willContinue: true });
  await pause(0.5);
  await instance.emit("agent_end", { messages: [message] });
};
const prompt = async (instance) => {
  const answer = await instance.emit("before_agent_start", {
    reason: "prompt",
    prompt: "Add photos",
    systemPrompt: ["You are omp."],
  });
  await instance.emit("agent_start");
  return answer?.systemPrompt ?? null;
};

if (mode === "nested") {
  // The pane's omp started this one.
  process.env.IMPULSE_PI_PID = String(process.ppid || 1);
}
// Let Impulse notice the process before the first hook arrives.
await pause(2.5);
main = host({ kind: "main", id: "main", name: "main", depth: 0 });
await main.load(pathToFileURL(extension).href);
// omp doesn't wait for session_start's handlers before the first turn
// (`omp -- <brief>`, `omp -p`): that turn begins at once.
const sessionStarted = main.emit("session_start");
const first = mode === "turn" || mode === "nested" ? prompt(main) : undefined;
await sessionStarted;
result.tools = [...main.tools.keys()];
console.log(`omp (stand-in): ${mode}`);

if (mode === "turn" || mode === "nested") {
  result.systemPrompt = await first;
  // A bash call waits for the user's approval.
  await main.emit("tool_approval_requested", {
    sessionId,
    approvalId: "a1",
    toolName: "bash",
    toolCallId: "call_0",
    approvalMode: "write",
    prompt: { full: "Run ls?", compact: "ls" },
    answerable: true,
  });
  writeFileSync(join(out, `${mode}-approval.json`), "{}");
  await pause(4);
  await main.emit("tool_approval_resolved", {
    sessionId,
    approvalId: "a1",
    toolCallId: "call_0",
    toolName: "bash",
    approved: true,
    by: "local",
  });
  // Overlaps are worked out in the background: give them a moment.
  await pause(3);
  // Its edit tool's input is a patch; the file is in what it did.
  result.editNote = await main.toolResult(
    "edit",
    { input: "@@ src/photos.ts\n-a\n+b\n" },
    { path: join(cwd, "src/photos.ts"), diff: "-a\n+b" },
  );
  // A subagent of the task tool: the extension again, in this process.
  const sub = host({
    kind: "sub",
    id: "0-Photos",
    name: "task",
    depth: 1,
    parentId: "main",
  });
  await sub.load(`${pathToFileURL(extension).href}?subagent`);
  await sub.emit("session_start");
  result.subagentTools = [...sub.tools.keys()];
  result.subagentPrompt = await prompt(sub);
  result.subagentEdit = await sub.toolResult(
    "write",
    { path: "src/photos.ts", content: "b" },
    {},
  );
  await end(sub, {
    role: "assistant",
    stopReason: "stop",
    content: [{ type: "text", text: "Photos added." }],
  });
  writeFileSync(join(out, `${mode}-subagent-done.json`), "{}");
  await pause(3);
  const listTasks = main.tools.get("impulse_list_tasks");
  result.listTasks = listTasks
    ? (await listTasks.execute("call_2", {}, undefined, undefined, {})).content
        .map((part) => part.text)
        .join("\n")
    : null;
  await end(main, {
    role: "assistant",
    stopReason: "stop",
    content: [{ type: "text", text: "Done." }],
  });
  console.log("Done.");
} else if (mode === "merge") {
  await prompt(main);
  result.blocked =
    (await main.toolCall("bash", { command: "git merge add-trail-photos" })) ??
    null;
  result.asked = main.asked;
  await end(main, { role: "assistant", stopReason: "stop" });
  console.log("Done.");
} else if (mode === "failed") {
  await prompt(main);
  await end(main, {
    role: "assistant",
    stopReason: "error",
    errorMessage: "429 Too Many Requests: rate limited",
  });
  console.log("Error: 429 Too Many Requests: rate limited");
} else if (mode === "aborted") {
  await prompt(main);
  await pause(2);
  // omp's words for a run stopped with Esc.
  await main.emit("agent_end", {
    messages: [
      {
        role: "assistant",
        stopReason: "aborted",
        errorMessage: "Interrupted by user",
        content: [],
      },
    ],
  });
  console.log("Interrupted by user");
}

writeFileSync(join(out, `${mode}.json`), JSON.stringify(result));
setInterval(() => {}, 1000);

// A turn for a message, ending on omp's answer to it.
async function answer(text) {
  await main.emit("agent_start");
  console.log(
    `Message: ${text.split("\n").find((line) => line.trim() && !line.startsWith("Message from")) ?? ""}`,
  );
  await pause(1);
  await end(main, {
    role: "assistant",
    stopReason: "stop",
    content: [
      { type: "text", text: `Hello from omp (message ${received.length}).` },
    ],
  });
  console.log("Done.");
  writeFileSync(
    join(out, `${mode}-received.json`),
    JSON.stringify({ received, notes }),
  );
}
