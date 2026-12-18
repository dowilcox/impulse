// Impulse's Pi extension, for Pi and for Oh My Pi (omp, Pi's fork).
//
// In an Impulse terminal it tells Impulse what Pi is doing (working,
// waiting for you, finished, stopped by an error) by running `impulse hook
// pi <event>`, and reads what Impulse answers: the repository's other
// tasks when a session starts (a section of Pi's system prompt), notes
// after an edit or a shell command (after the tool's output, which the
// model reads next), a question before a command that merges a branch a
// task is still working on (Pi asks you, with Impulse's reason), and
// whether to load the folder's own Pi extensions and settings, as Impulse
// trusts the folder. Impulse's tools are Pi's own here, run through this
// pane's `impulse mcp`. Messages other agents send this one (`impulse tasks
// send`) arrive through `impulse hook pi inbox` and go to Pi as follow-ups
// (or steering, sent with --now); the last thing Pi says in the turn goes
// back as the reply. Pi runs in the pane, as the pane, so Impulse knows
// which terminal is asking. Anywhere else (no IMPULSE_CLI) it does nothing.
//
// A Pi started by this one (a subagent extension's, `pi -p` run by the
// bash tool) isn't the pane's agent: it gets Impulse's tools, and reports
// nothing.
//
// Oh My Pi loads the same file, as `impulse hook omp …`, with its own
// events where Pi's differ: a run ends at an agent_end that won't continue
// (Esc's is an aborted one), a tool call waiting for your approval and its
// ask tool's questions need you, and notes reach the model as the tool
// result's additional context. It has no folder trust to answer. Its task
// tool's subagents run in its process and load this file again: they get
// Impulse's tools and report as subagents of the pane's agent (starts,
// stops, edits, approvals), never as the agent.
//
// Impulse replaces or removes this file as a whole, so changes made to it
// here don't last.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { basename, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";

const cli = process.env.IMPULSE_CLI;

// The agent this file runs in, as Impulse names it: "pi", or "omp".
let agent = "pi";

// Oh My Pi, by what its extension API offers that Pi's has no counterpart
// for. Both run as Bun's single binary or as an npm package under node or
// Bun, so the executable doesn't tell them apart; their events don't either
// until one arrives, and by then the session has started.
function isOhMyPi(pi) {
  return ["registerTodoBackend", "registerFileWriteFallback", "registerTranscriptPresenter"].some(
    (name) => typeof pi[name] === "function",
  );
}

// How long other agents' messages wait for Pi's first prompt to start
// (counted from the session's start, or a start-up dialog's answer), and a
// moment more after a dialog outside a turn closes, for the prompt it held
// to go first.
const FIRST_PROMPT_WAIT = 60_000;
const SETTLE_AFTER_DIALOG = 3_000;

// The tools whose results Impulse may have a note for.
const editTools = new Set(["edit", "write"]);
const shellTool = "bash";

// Calls go one at a time, in the order Pi reported them.
let queue = Promise.resolve();

// Impulse's answer to an event ({} when it has none, or can't be reached).
function hook(event, payload) {
  const call = queue.then(() => run(event, payload));
  queue = call;
  return call;
}

function run(event, payload) {
  return new Promise((done) => {
    let output = "";
    // The CLI itself, by its path: no shell, so no alias or function can
    // stand in for it.
    const child = spawn(cli, ["hook", agent, event], {
      stdio: ["pipe", "pipe", "ignore"],
    });
    // Never keep Pi waiting long.
    const timer = setTimeout(() => child.kill(), 10_000);
    child.stdout.on("data", (chunk) => (output += chunk));
    child.stdin.on("error", () => {});
    child.on("error", () => {
      clearTimeout(timer);
      done({});
    });
    child.on("close", () => {
      clearTimeout(timer);
      try {
        const answer = JSON.parse(output);
        done(answer && typeof answer === "object" ? answer : {});
      } catch {
        done({});
      }
    });
    child.stdin.end(JSON.stringify(payload ?? {}));
  });
}

// Impulse's MCP server, started from this pane: its tools, and the calls
// to them.
function mcpServer() {
  const child = spawn(cli, ["mcp"], { stdio: ["pipe", "pipe", "ignore"] });
  const waiting = new Map();
  let lastID = 0;
  let stopped = false;
  const stop = () => {
    stopped = true;
    for (const done of waiting.values()) {
      done({ error: { message: "Impulse's MCP server stopped." } });
    }
    waiting.clear();
  };
  child.on("error", stop);
  child.on("exit", stop);
  child.stdin.on("error", () => {});
  createInterface({ input: child.stdout }).on("line", (line) => {
    try {
      const message = JSON.parse(line);
      waiting.get(message.id)?.(message);
      waiting.delete(message.id);
    } catch {}
  });
  const send = (message) => {
    if (!stopped) child.stdin.write(JSON.stringify(message) + "\n");
  };
  const request = (method, params, signal) =>
    new Promise((done) => {
      if (stopped) {
        return done({ error: { message: "Impulse's MCP server stopped." } });
      }
      const id = ++lastID;
      waiting.set(id, done);
      // Esc: the server stops waiting (for you in Impulse, say) too.
      signal?.addEventListener(
        "abort",
        () => {
          if (!waiting.delete(id)) return;
          send({
            jsonrpc: "2.0",
            method: "notifications/cancelled",
            params: { requestId: id, reason: `Cancelled in ${agent === "omp" ? "Oh My Pi" : "Pi"}` },
          });
          done({ error: { message: "Cancelled." } });
        },
        { once: true },
      );
      send({ jsonrpc: "2.0", id, method, params });
    });
  return {
    async start() {
      const init = await request("initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: {
          name: `${agent === "omp" ? "Oh My Pi" : "Pi"} (Impulse's extension)`,
          version: "1",
        },
      });
      send({ jsonrpc: "2.0", method: "notifications/initialized" });
      const list = await request("tools/list", {});
      return {
        instructions: init.result?.instructions,
        tools: list.result?.tools ?? [],
      };
    },
    async call(name, args, signal) {
      const reply = await request(
        "tools/call",
        { name, arguments: args ?? {} },
        signal,
      );
      if (reply.error) {
        return { isError: true, text: reply.error.message };
      }
      return {
        isError: reply.result?.isError === true,
        text: text(reply.result?.content),
        structured: reply.result?.structuredContent,
      };
    },
    stop() {
      stopped = true;
      child.kill();
    },
  };
}

function text(content) {
  if (typeof content === "string") return content;
  return (Array.isArray(content) ? content : [])
    .filter((part) => part?.type === "text")
    .map((part) => part.text)
    .join("\n");
}

// Pi's tool names for Impulse's: `impulse_` in front, so they never take
// the place of another extension's tool.
const piName = (name) => `impulse_${name}`;

// `words` with each of Impulse's tool names as Pi knows it. A name like
// list_tasks wherever it stands; one that's an ordinary word too (notify)
// only as code, `notify`, so a sentence or `impulse notify` keeps it.
function renamed(words, tools) {
  let out = words ?? "";
  for (const tool of tools) {
    const name = tool.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const pattern = tool.name.includes("_") ? `\\b${name}\\b` : `(?<=\`)${name}(?=\`)`;
    out = out.replace(new RegExp(pattern, "g"), piName(tool.name));
  }
  return out;
}

// The file an edit or write names, as an absolute path (models sometimes
// put an @ in front, which Pi's own tools drop).
function editedFile(input, cwd) {
  const path = input?.path ?? input?.file_path;
  if (typeof path !== "string" || path === "") return undefined;
  return resolve(cwd, path.replace(/^@/, ""));
}

// The files an Oh My Pi edit or write changed, as absolute paths: its edit
// tool's input is often a patch naming them, so they're read from what it
// did (`details`), else from the input.
function editedFiles(input, details, cwd) {
  const paths = [details?.path, ...(details?.perFileResults ?? []).map((file) => file?.path)];
  const files = paths
    .filter((path) => typeof path === "string" && path !== "" && !path.includes("://"))
    .map((path) => resolve(cwd, path.replace(/^@/, "")));
  if (files.length > 0) return [...new Set(files)];
  const file = editedFile(input, cwd);
  return file && !(input?.path ?? "").includes("://") ? [file] : [];
}

// Messages from other agents, as Impulse hands them out: one per call,
// which waits a few minutes for one; the next call says the last one was
// delivered (one never acknowledged goes back in Impulse's queue).
// `deliver` returns (or promises) whether Pi took it.
function inbox(deliver) {
  let stopped = false;
  let child;
  let ack;
  const ask = () => {
    if (stopped) return;
    const args = ["hook", agent, "inbox"];
    if (ack) args.push("--ack", ack);
    ack = undefined;
    const started = Date.now();
    let output = "";
    child = spawn(cli, args, { stdio: ["ignore", "pipe", "ignore"] });
    child.stdout.on("data", (chunk) => (output += chunk));
    child.on("error", () => {});
    child.on("close", async () => {
      child = undefined;
      if (stopped) return;
      let message;
      try {
        message = JSON.parse(output);
      } catch {}
      if (typeof message?.id === "string" && typeof message.text === "string") {
        if (await deliver(message)) {
          ack = message.id;
          return ask();
        }
        // Pi couldn't take it now (compacting, say): Impulse hands it out
        // again.
        return setTimeout(ask, 2_000);
      }
      // Nothing came: ask again, slowly if Impulse answered at once (it's
      // not listening, or refused).
      setTimeout(ask, Date.now() - started < 5_000 ? 5_000 : 0);
    });
  };
  ask();
  return {
    stop() {
      stopped = true;
      child?.kill();
    },
  };
}

// What the assistant said last in a run: the reply to a message another
// agent sent.
function lastText(messages) {
  const last = [...(messages ?? [])]
    .reverse()
    .find((message) => message?.role === "assistant");
  const content = last?.content;
  if (typeof content === "string") return content;
  return (Array.isArray(content) ? content : [])
    .filter((part) => part?.type === "text" && typeof part.text === "string")
    .map((part) => part.text)
    .join("\n");
}

// The error the last of a run's messages ended on, if it did.
function failure(messages) {
  const last = [...(messages ?? [])]
    .reverse()
    .find((message) => message?.role === "assistant");
  if (last?.stopReason !== "error") return undefined;
  return last.errorMessage || "Pi stopped on an error";
}

// How an Oh My Pi run ended, from its last message: "stopped" (Esc, or its
// own quiet stop), "failed" with the error, or "done".
const ompStops = new Set([
  "",
  "Interrupted by user",
  "Stopped by parent agent",
  "Operation aborted",
  "Request was aborted",
  "__omp.silent_abort__",
]);
function ompEnding(messages) {
  const last = [...(messages ?? [])]
    .reverse()
    .find((message) => message?.role === "assistant");
  if (last?.stopReason === "error") {
    return { how: "failed", error: last.errorMessage || "Oh My Pi stopped on an error" };
  }
  if (last?.stopReason === "aborted") {
    const why = typeof last.errorMessage === "string" ? last.errorMessage : "";
    return ompStops.has(why) ? { how: "stopped" } : { how: "failed", error: why };
  }
  return { how: "done" };
}

// Starts `server` (Impulse's MCP server) and registers its tools as the
// agent's own; `undefined` (and the server stopped) when Impulse offers
// none. Pi's tools are grouped under Impulse, with the tools' hints;
// Oh My Pi's are plain tools.
async function registerTools(pi, server, grouped) {
  // The agent waits for this to start: never long, as with the hooks.
  const catalog = await Promise.race([
    server.start(),
    new Promise((done) => setTimeout(done, 10_000, { tools: [] })),
  ]).catch(() => ({ tools: [] }));
  if (catalog.tools.length === 0) {
    server.stop();
    return undefined;
  }
  const tools = catalog.tools.filter((tool) => typeof tool?.name === "string");
  if (tools.length === 0) return { tools, instructions: undefined };
  const instructions = renamed(catalog.instructions, tools);
  const namespace = {
    name: "impulse",
    description:
      "Impulse, the terminal IDE Pi is running in: tasks, review comments, problems, terminals' output, unsaved files and project scripts.",
    instructions,
  };
  for (const tool of tools) {
    const { title, ...annotations } = tool.annotations ?? {};
    pi.registerTool({
      name: piName(tool.name),
      label: tool.title ?? title ?? tool.name,
      description: renamed(tool.description, tools),
      parameters: tool.inputSchema ?? { type: "object", properties: {} },
      ...(grouped ? { annotations, namespace } : {}),
      async execute(_id, params, signal) {
        const answer = await server.call(tool.name, params, signal);
        if (answer.isError) throw new Error(answer.text || "Impulse refused.");
        const result = {
          content: [{ type: "text", text: answer.text || "Done." }],
          details: undefined,
        };
        if (answer.structured && typeof answer.structured === "object") {
          result.structuredContent = answer.structured;
        }
        return result;
      },
    });
  }
  return { tools, instructions };
}

export default function (pi) {
  if (!cli) return;
  if (isOhMyPi(pi)) {
    agent = "omp";
    return ohMyPi(pi);
  }
  // The first Pi in the pane is its agent; the ones it starts aren't.
  const owner = process.env.IMPULSE_PI_PID;
  const nested = owner !== undefined && owner !== String(process.pid);
  if (!nested) process.env.IMPULSE_PI_PID = String(process.pid);

  // The session to resume this pane's Pi with (none for one that isn't
  // saved), and the folder it works in.
  let session;
  let cwd = process.cwd();
  const send = (event, extra = {}) =>
    hook(event, { session_id: session, cwd, ...extra });

  // The repository's other tasks (from when the session started) and how
  // to use Impulse's tools, beside Pi's system prompt.
  let summary;
  let instructions;
  // Whether a turn runs (agent_start until agent_settled), the error the
  // last run ended on, and what it said last.
  let working = false;
  let failed;
  let said;
  // Other agents' messages, while a session runs.
  let messages;
  // Pi was started with a first prompt (`pi -- <brief>`, as New Task starts
  // it). Until its run starts, a message given to Pi makes it drop that
  // prompt ("Agent is already processing"): an extension can hold the
  // prompt back, asking a question at start-up (an MCP server's approval)
  // or starting its servers. So messages wait for that run, for a dialog
  // up outside a turn, and for a moment after one closes.
  const firstPrompt = (() => {
    const at = process.argv.indexOf("--");
    return at >= 0 && process.argv.slice(at + 1).some((word) => word.trim() !== "");
  })();
  let awaitingFirst = firstPrompt;
  // A turn has started in this session; dialogs up outside a turn; when
  // messages may go at the latest while the first prompt is awaited.
  let started = false;
  let dialogs = 0;
  let asked = false;
  let holdUntil = 0;
  const mayDeliver = () =>
    working || (dialogs === 0 && (!awaitingFirst || Date.now() >= holdUntil));
  // Impulse's MCP server and its tools, for this session.
  let mcp;
  let tools = [];

  const startTools = async () => {
    mcp?.stop();
    mcp = mcpServer();
    const server = mcp;
    const started = await registerTools(pi, server, true);
    if (!started) {
      tools = [];
      if (mcp === server) mcp = undefined;
      return;
    }
    tools = started.tools;
    if (tools.length === 0) return;
    instructions = started.instructions;
  };

  pi.on("session_start", async (event, ctx) => {
    cwd = ctx.cwd ?? cwd;
    // Before any wait: a start-up dialog may open meanwhile. Only the
    // session Pi starts with has a first prompt.
    if (event.reason !== "startup") {
      awaitingFirst = false;
      started = false;
      dialogs = 0;
      asked = false;
    }
    holdUntil = Math.max(holdUntil, Date.now() + FIRST_PROMPT_WAIT);
    await startTools();
    if (nested) return;
    messages?.stop();
    messages = inbox((message) => {
      // Impulse hands it out again shortly.
      if (!mayDeliver()) return false;
      try {
        pi.sendUserMessage(message.text, {
          deliverAs: message.mode === "steer" ? "steer" : "followUp",
        });
      } catch {
        return false;
      }
      if (ctx.hasUI) {
        ctx.ui.notify(`Message from ${message.sender ?? "another agent"}, through Impulse`, "info");
      }
      return true;
    });
    session = ctx.sessionManager.getSessionFile()
      ? ctx.sessionManager.getSessionId()
      : undefined;
    working = false;
    const answer = await send("SessionStart", { source: event.reason });
    summary =
      typeof answer.context === "string" && answer.context
        ? renamed(answer.context, tools)
        : undefined;
  });

  pi.on("session_shutdown", async () => {
    mcp?.stop();
    mcp = undefined;
    messages?.stop();
    messages = undefined;
  });

  // The folder's own extensions, settings and skills: loaded when Impulse
  // trusts the folder, never in one it keeps restricted (a task made from
  // someone else's branch); otherwise Pi asks, as it does.
  pi.on("project_trust", async (event) => {
    if (nested) return { trusted: "undecided" };
    const answer = await hook("ProjectTrust", { cwd: event.cwd });
    if (answer.trusted === "yes" || answer.trusted === "no") {
      return { trusted: answer.trusted };
    }
    return { trusted: "undecided" };
  });

  pi.on("before_agent_start", async (event) => {
    const parts = [summary, tools.length > 0 ? instructions : undefined];
    const section = parts.filter(Boolean).join("\n\n");
    if (section) event.systemPromptOptions.sections.impulse = section;
    else delete event.systemPromptOptions.sections.impulse;
  });

  if (nested) return;

  // A run starts; retries and queued messages start more before it settles.
  pi.on("agent_start", async () => {
    failed = undefined;
    said = undefined;
    started = true;
    awaitingFirst = false;
    if (working) return;
    working = true;
    await send("UserPromptSubmit");
  });

  pi.on("agent_end", async (event) => {
    failed = failure(event.messages);
    said = lastText(event.messages);
  });

  pi.on("agent_settled", async (event) => {
    if (!working) return;
    working = false;
    // Stopped with Esc: back to idle, as Claude Code's turns end then.
    if (event.aborted) {
      await send("Interrupted");
    } else if (failed) {
      await send("StopFailure", { error: failed, last_assistant_message: failed });
    } else {
      await send("Stop", { last_assistant_message: said ?? "" });
    }
  });

  // A dialog (an extension's question, the merge question below) waits for
  // you mid-turn, or before the first turn: an extension asking at
  // start-up holds Pi's first prompt until you answer. One you open
  // between turns yourself isn't reported.
  pi.on("ui_prompt_start", async (event) => {
    if (!working) dialogs += 1;
    if (working || !started) {
      if (!working) asked = true;
      await send("prompt.start", { message: event.title ?? "" });
    }
  });
  pi.on("ui_prompt_end", async () => {
    if (working) {
      await send("prompt.end");
      return;
    }
    dialogs = Math.max(0, dialogs - 1);
    if (dialogs > 0) return;
    // The first prompt goes on now: messages wait a moment longer.
    holdUntil = Math.max(
      Date.now() + SETTLE_AFTER_DIALOG,
      awaitingFirst ? Date.now() + FIRST_PROMPT_WAIT : 0,
    );
    if (asked) {
      asked = false;
      await send("prompt.closed");
    }
  });

  // Before a shell command: whether it merges a branch a task is still
  // working on. Then you're asked, with Impulse's reason; without a UI to
  // ask in, it doesn't run.
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName !== shellTool) return;
    const command = event.input?.command;
    if (typeof command !== "string") return;
    const answer = await send("PreToolUse", {
      tool_name: shellTool,
      tool_input: { command },
    });
    if (typeof answer.ask !== "string" || !answer.ask) return;
    const reason = answer.ask;
    if (!ctx.hasUI) return { block: true, reason };
    const go = await ctx.ui.confirm("Impulse asks before this merge", reason);
    if (!go) return { block: true, reason: `You declined: ${reason}` };
  });

  // After an edit or a shell command: Impulse's notes (another task
  // changes this file; dependency files changed) after what the tool
  // returned, which the model reads next.
  pi.on("tool_result", async (event, ctx) => {
    if (event.isError) return;
    let input;
    if (event.toolName === shellTool) {
      input = { command: event.input?.command };
    } else if (editTools.has(event.toolName)) {
      const file = editedFile(event.input, ctx.cwd ?? cwd);
      if (!file) return;
      input = { file_path: file };
    } else {
      return;
    }
    const answer = await send("PostToolUse", {
      tool_name: event.toolName,
      tool_input: input,
    });
    if (typeof answer.context !== "string" || !answer.context) return;
    return {
      content: [
        ...(event.content ?? []),
        { type: "text", text: renamed(answer.context, tools) },
      ],
      structuredContent: event.structuredContent,
    };
  });
}

// Oh My Pi. The pane's omp reports as Pi does, by omp's events; one its
// bash tool started reports nothing, and its task tool's subagents (this
// file loaded again in the same process, told by their context) report
// as subagents.
function ohMyPi(pi) {
  const owner = process.env.IMPULSE_PI_PID;
  const nested = owner !== undefined && owner !== String(process.pid);
  if (!nested) process.env.IMPULSE_PI_PID = String(process.pid);

  // This instance is a subagent's: its id (the short name the model gave
  // its task, "FixParser", which labels it) and type, once its session says.
  let subagent;
  let session;
  let cwd = process.cwd();
  const send = (event, extra = {}) =>
    hook(event, {
      ...(subagent
        ? { agent_id: subagent.id, agent_type: subagent.type }
        : { session_id: session }),
      cwd,
      ...extra,
    });
  const reports = () => !nested;
  // A subagent's context says so (omp's `ctx.agent`); an omp without it
  // keeps a subagent's session file in a folder named after its parent's
  // (`<parent>/<spawn key>.jsonl`).
  const identify = (ctx) => {
    if (subagent || !ctx) return;
    if (ctx.agent?.kind === "sub") {
      subagent = {
        id: String(ctx.agent.id ?? ctx.sessionManager?.getSessionId?.() ?? "subagent"),
        type: String(ctx.agent.name ?? "task"),
      };
      return;
    }
    if (ctx.agent?.kind !== undefined) return;
    let file;
    try {
      file = ctx.sessionManager?.getSessionFile?.();
    } catch {}
    if (typeof file === "string" && file.endsWith(".jsonl") && existsSync(`${dirname(file)}.jsonl`)) {
      subagent = { id: basename(file, ".jsonl"), type: "task" };
    }
  };

  let summary;
  let instructions;
  let mcp;
  let tools = [];
  // A run goes on (agent_start until an agent_end that won't continue); a
  // subagent's has begun (it starts once).
  let working = false;
  let began = false;
  // Dialogs Impulse was told of, by what they wait on, to say when each
  // is answered.
  const waiting = new Set();
  let messages;
  // As for Pi: messages wait for the first prompt `omp -- <brief>` gave it.
  const firstPrompt = (() => {
    const at = process.argv.indexOf("--");
    return at >= 0 && process.argv.slice(at + 1).some((word) => word.trim() !== "");
  })();
  let awaitingFirst = firstPrompt;
  let holdUntil = 0;
  const mayDeliver = () => working || !awaitingFirst || Date.now() >= holdUntil;

  const startTools = async () => {
    mcp?.stop();
    mcp = mcpServer();
    const server = mcp;
    const started = await registerTools(pi, server, false);
    if (!started) {
      tools = [];
      if (mcp === server) mcp = undefined;
      return;
    }
    tools = started.tools;
    if (tools.length > 0) instructions = started.instructions;
  };

  // Something waits for you (a tool call to approve, a question), then
  // it's answered. Only with a UI to answer in: without one, omp decides
  // at once.
  const asking = async (key, title, ctx) => {
    if (!reports() || !ctx?.hasUI || waiting.has(key)) return;
    waiting.add(key);
    await send("prompt.start", { message: title });
  };
  const answered = async (key) => {
    if (!waiting.delete(key)) return;
    await send("prompt.end");
  };

  // A session starts (omp's start), or the pane's omp moves to another
  // (/new, /resume, a fork or a branch). omp doesn't wait for this before
  // the first turn (`omp -- <brief>`, `omp -p`), so the turn waits for it
  // (`starting`, in before_agent_start); the tools and Impulse's summary
  // are asked for together, as `impulse mcp` takes a while to start.
  let starting;
  const sessionStarts = (reason, ctx) => {
    starting = sessionBegins(reason, ctx);
    return starting;
  };
  const sessionBegins = async (reason, ctx) => {
    cwd = ctx?.cwd ?? cwd;
    identify(ctx);
    if (reason !== "startup") awaitingFirst = false;
    holdUntil = Math.max(holdUntil, Date.now() + FIRST_PROMPT_WAIT);
    if (!reports() || subagent) {
      await startTools();
      return;
    }
    messages?.stop();
    messages = inbox(async (message) => {
      if (!mayDeliver()) return false;
      try {
        // Idle, a message starts a turn; mid-turn it waits for the turn's
        // end, or steers it (--now).
        const sent = working
          ? pi.sendUserMessage(message.text, {
              deliverAs: message.mode === "steer" ? "steer" : "followUp",
            })
          : pi.sendUserMessage(message.text);
        if (sent && typeof sent.then === "function") {
          // A turn it starts settles when the turn does: taken, unless
          // refused at once.
          const refused = await Promise.race([
            sent.then(
              () => false,
              () => true,
            ),
            new Promise((done) => setTimeout(done, 1_500, false)),
          ]);
          if (refused) return false;
        }
      } catch {
        return false;
      }
      if (ctx?.hasUI) {
        ctx.ui.notify(`Message from ${message.sender ?? "another agent"}, through Impulse`, "info");
      }
      return true;
    });
    session = ctx?.sessionManager?.getSessionFile?.()
      ? ctx.sessionManager.getSessionId()
      : undefined;
    working = false;
    waiting.clear();
    const [, answer] = await Promise.all([startTools(), send("SessionStart", { source: reason })]);
    summary =
      typeof answer.context === "string" && answer.context
        ? renamed(answer.context, tools)
        : undefined;
  };
  pi.on("session_start", (_event, ctx) => sessionStarts("startup", ctx));
  pi.on("session_switch", (event, ctx) => sessionStarts(event?.reason ?? "resume", ctx));
  pi.on("session_branch", (event, ctx) => sessionStarts(event?.reason ?? "fork", ctx));

  pi.on("session_shutdown", async () => {
    mcp?.stop();
    mcp = undefined;
    messages?.stop();
    messages = undefined;
  });

  // The other tasks' summary and how to use Impulse's tools, at the end of
  // omp's system prompt (a list of its parts). A subagent says it started
  // here, before its first request, and gets Impulse's note about the
  // checkout it shares, if there is one.
  pi.on("before_agent_start", async (event, ctx) => {
    // Never long, as with the hooks.
    let cap;
    await Promise.race([
      starting?.catch(() => {}),
      new Promise((done) => {
        cap = setTimeout(done, 10_000);
      }),
    ]);
    clearTimeout(cap);
    identify(ctx);
    let note;
    if (subagent && reports() && !began) {
      began = true;
      const answer = await send("SubagentStart", { description: subagent.id });
      if (typeof answer.context === "string" && answer.context) {
        note = renamed(answer.context, tools);
      }
    }
    const parts = [subagent ? note : summary, tools.length > 0 ? instructions : undefined];
    const section = parts.filter(Boolean).join("\n\n");
    if (!section) return undefined;
    const prompt = event?.systemPrompt;
    const base = Array.isArray(prompt) ? prompt : typeof prompt === "string" ? [prompt] : [];
    return { systemPrompt: [...base, section] };
  });

  pi.on("agent_start", async (_event, ctx) => {
    identify(ctx);
    awaitingFirst = false;
    if (!reports() || working) return;
    working = true;
    if (subagent) {
      if (began) return;
      began = true;
      await send("SubagentStart", { description: subagent.id });
    } else {
      await send("UserPromptSubmit");
    }
  });

  // A run pauses (for background work it waits on) or ends.
  pi.on("agent_end", async (event) => {
    if (event?.willContinue === true || !reports() || !working) return;
    working = false;
    for (const key of [...waiting]) await answered(key);
    const ending = ompEnding(event?.messages);
    const said = lastText(event?.messages).trim();
    if (subagent) {
      await send("SubagentStop", {
        last_assistant_message: ending.how === "failed" ? ending.error : said,
      });
    } else if (ending.how === "stopped") {
      await send("Interrupted");
    } else if (ending.how === "failed") {
      await send("StopFailure", { error: ending.error, last_assistant_message: ending.error });
    } else {
      await send("Stop", { last_assistant_message: said ?? "" });
    }
  });

  // A tool call waits for your approval; its ask tool's questions.
  pi.on("tool_approval_requested", async (event, ctx) => {
    const tool = event?.toolName ?? "a tool";
    await asking(`approval:${event?.approvalId ?? tool}`, `approve ${tool}`, ctx);
  });
  pi.on("tool_approval_resolved", async (event) => {
    await answered(`approval:${event?.approvalId ?? event?.toolName ?? "a tool"}`);
  });
  pi.on("tool_execution_start", async (event, ctx) => {
    if (event?.toolName !== "ask") return;
    await asking(`ask:${event.toolCallId}`, "a question for you", ctx);
  });
  pi.on("tool_execution_end", async (event) => {
    if (event?.toolName !== "ask") return;
    await answered(`ask:${event.toolCallId}`);
  });

  // Before a shell command: whether it merges a branch a task is still on
  // (then you're asked, with Impulse's reason; without a UI it doesn't
  // run). Before an edit of a file another agent in this checkout just
  // changed: stopped once, so the model reads it again.
  pi.on("tool_call", async (event, ctx) => {
    if (!reports()) return;
    if (event.toolName === shellTool) {
      const command = event.input?.command;
      if (typeof command !== "string") return;
      const answer = await send("PreToolUse", {
        tool_name: shellTool,
        tool_input: { command },
      });
      if (typeof answer.ask !== "string" || !answer.ask) return;
      const reason = answer.ask;
      if (!ctx?.hasUI) return { block: true, reason };
      await send("prompt.start", { message: "Impulse asks before this merge" });
      let go = false;
      try {
        go = await ctx.ui.confirm("Impulse asks before this merge", reason);
      } finally {
        await send("prompt.end");
      }
      if (!go) return { block: true, reason: `You declined: ${reason}` };
      return;
    }
    if (!editTools.has(event.toolName)) return;
    const path = event.input?.path;
    if (typeof path !== "string" || path.includes("://")) return;
    const file = editedFile(event.input, ctx?.cwd ?? cwd);
    if (!file) return;
    const answer = await send("PreToolUse", {
      tool_name: event.toolName,
      tool_input: { file_path: file },
    });
    if (typeof answer.deny === "string" && answer.deny) {
      return { block: true, reason: renamed(answer.deny, tools) };
    }
  });

  // After an edit or a shell command: Impulse's notes, as context the
  // model reads with the tool's result.
  pi.on("tool_result", async (event, ctx) => {
    if (!reports() || event.isError) return;
    const notes = [];
    const note = async (input) => {
      const answer = await send("PostToolUse", { tool_name: event.toolName, tool_input: input });
      if (typeof answer.context === "string" && answer.context) {
        notes.push(renamed(answer.context, tools));
      }
    };
    if (event.toolName === shellTool) {
      await note({ command: event.input?.command });
    } else if (editTools.has(event.toolName)) {
      for (const file of editedFiles(event.input, event.details, ctx?.cwd ?? cwd)) {
        await note({ file_path: file });
      }
    } else {
      return;
    }
    if (notes.length === 0) return;
    return { additionalContext: notes.join("\n\n") };
  });
}
