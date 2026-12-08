#!/usr/bin/env node
// The mock provider for `tests/acp_and_pi_drivers.rs`: newline-delimited JSON over stdio,
// speaking either the ACP JSON-RPC 2.0 protocol or the Pi RPC protocol depending on the mode.
//
// Usage: `node acp_pi_mock.mjs <mode>` (or set `T3_MOCK_MODE`; the mode argument may also
// arrive after provider launch arguments the driver prepends, so the env var wins).
//
// ACP modes:
// - `acp-happy`: initialize -> session/new -> a prompt that streams thought/message chunks,
//   a tool call, a plan and a usage update, then answers `end_turn`.
// - `acp-resume`: like `acp-happy`, but `initialize` advertises `loadSession` so the driver
//   resumes with `session/load`.
// - `acp-permission`: the prompt opens a tool call and awaits `session/request_permission`;
//   the turn continues based on the selected option.
// - `acp-interrupt`: the prompt streams one chunk, then waits for `session/cancel`; the cancel
//   ends the prompt with `stopReason: "cancelled"`.
// - `acp-bad-utf8`: the prompt streams one chunk, writes a raw line of invalid UTF-8 bytes,
//   then streams a second chunk and ends the prompt.
// - `acp-crash`: the prompt streams one chunk, then writes to stderr and exits nonzero.
//
// Pi modes:
// - `pi-happy`: get_state -> a prompt that streams thinking/text deltas, runs a tool, and
//   ends with an assistant `message_end` (`stopReason: "stop"`, usage) and `agent_end`.
// - `pi-approval`: the prompt opens an `extension_ui_request` (`confirm`) and waits for the
//   `extension_ui_response` before finishing.
// - `pi-approval-twice`: the prompt opens two `extension_ui_request`s (`ui-1`, `ui-2`) at once
//   and finishes once both are answered, naming the order the answers arrived in.
// - `pi-interrupt`: the prompt waits for the driver's `abort`, then emits `agent_end`.
// - `pi-replay`: plays the recorded transcript named by `T3_MOCK_TRANSCRIPT` over stdio:
//   each `expect_outbound` consumes the driver's next stdin line (remembering command ids so
//   recorded `response` frames are rewritten with them), each `emit_inbound` is written to
//   stdout, and the replay stops after the first `agent_end`.
// - `pi-crash`: the prompt writes to stderr and exits nonzero.
//
// When `T3_MOCK_TRACE` names a file, every received frame (plus progress markers) is appended
// to it as one JSON line, so tests can synchronize on the mock's state.

import { appendFileSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";

const mode = process.env.T3_MOCK_MODE ?? process.argv[2] ?? "";
const tracePath = process.env.T3_MOCK_TRACE;

function trace(record) {
  if (!tracePath) return;
  appendFileSync(tracePath, `${JSON.stringify(record)}\n`);
}

function send(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

const rl = createInterface({ input: process.stdin });
const piAnswers = [];

// ---------------------------------------------------------------------------
// ACP
// ---------------------------------------------------------------------------

let acpSessionId = "acp-session-1";
let acpPromptCancelled = false;
let acpPromptDone = false;
let acpPermissionCancelled = false;

function acpUpdate(update) {
  send({
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId: acpSessionId, update },
  });
}

function acpFinishPrompt(stopReason) {
  if (acpPromptDone) return;
  acpPromptDone = true;
  const resolve = acpPromptResult;
  acpPromptResult = () => {};
  resolve({ stopReason });
}
let acpPromptResult = () => {};

// The driver answers `session/request_permission` with a JSON-RPC response (no method);
// route it back into the pending prompt.
function acpAnswerPermission(message) {
  if (message.id !== "perm-1") return;
  const outcome = message.result?.outcome ?? {};
  const optionId = outcome.optionId;
  if (outcome.outcome === "selected" && optionId !== undefined) {
    acpUpdate({
      sessionUpdate: "tool_call_update",
      toolCallId: "tc1",
      status: "completed",
      rawOutput: optionId === "no" ? "denied" : "allowed",
    });
    acpUpdate({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: optionId === "no" ? "denied" : "allowed" },
    });
  } else {
    acpUpdate({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "cancelled" },
    });
    // The driver sends `session/cancel` before the cancelled outcome, so the prompt ends cancelled.
    acpPermissionCancelled = true;
    trace({ marker: "acp-permission-cancelled" });
    acpFinishPrompt("cancelled");
    return;
  }
  acpFinishPrompt("end_turn");
}

function handleAcp(message) {
  const { id, method, params } = message;
  if (method === undefined) {
    // A response to a request the mock sent (the permission answer).
    acpAnswerPermission(message);
    return;
  }
  switch (method) {
    case "initialize":
      send({
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: 2,
          agentCapabilities: { loadSession: mode === "acp-resume" },
        },
      });
      break;
    case "session/new":
      send({ jsonrpc: "2.0", id, result: { sessionId: acpSessionId } });
      break;
    case "session/load":
      acpSessionId = params.sessionId;
      send({ jsonrpc: "2.0", id, result: {} });
      break;
    case "session/prompt": {
      acpSessionId = params.sessionId;
      acpPromptResult = (result) => send({ jsonrpc: "2.0", id, result });
      if (mode === "acp-interrupt") {
        acpUpdate({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "partial" },
        });
        trace({ marker: "acp-prompt-started" });
        // The cancel arrives as a notification; it ends the prompt.
        return;
      }
      if (mode === "acp-crash") {
        acpUpdate({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "before the crash" },
        });
        process.stderr.write("mock acp crash\n");
        process.exit(3);
        return;
      }
      if (mode === "acp-bad-utf8") {
        acpUpdate({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "first" },
        });
        // A raw line of invalid UTF-8 between the two chunks; the driver must skip it.
        process.stdout.write(Buffer.from([0xff, 0xfe, 0x0a]));
        acpUpdate({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: "second" },
        });
        acpFinishPrompt("end_turn");
        return;
      }
      if (mode === "acp-permission") {
        acpUpdate({
          sessionUpdate: "tool_call",
          toolCallId: "tc1",
          title: "Run command",
          rawInput: { cmd: "rm -rf /" },
        });
        send({
          jsonrpc: "2.0",
          id: "perm-1",
          method: "session/request_permission",
          params: {
            sessionId: acpSessionId,
            toolCall: { toolCallId: "tc1", title: "Run command" },
            options: [
              { optionId: "once", kind: "allow_once" },
              { optionId: "always", kind: "allow_always" },
              { optionId: "no", kind: "reject_once" },
            ],
          },
        });
        return;
      }
      // acp-happy / acp-resume
      acpUpdate({
        sessionUpdate: "agent_thought_chunk",
        content: { type: "text", text: "hmm " },
      });
      acpUpdate({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "hi " },
      });
      acpUpdate({
        sessionUpdate: "tool_call",
        toolCallId: "tc1",
        title: "bash",
        rawInput: { cmd: "ls" },
      });
      acpUpdate({
        sessionUpdate: "tool_call_update",
        toolCallId: "tc1",
        status: "completed",
        rawOutput: "out",
      });
      acpUpdate({
        sessionUpdate: "plan",
        entries: [{ content: "step one", status: "pending" }],
      });
      acpUpdate({
        sessionUpdate: "usage_update",
        input: 3,
        output: 2,
      });
      acpUpdate({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "there" },
      });
      acpFinishPrompt("end_turn");
      break;
    }
    case "session/cancel":
      if (
        (mode === "acp-interrupt" || (mode === "acp-permission" && acpPermissionCancelled)) &&
        !acpPromptDone
      ) {
        acpFinishPrompt("cancelled");
      }
      break;
    default:
      if (id !== undefined) {
        send({
          jsonrpc: "2.0",
          id,
          error: { code: -32601, message: "method not found" },
        });
      }
      break;
  }
}

// ---------------------------------------------------------------------------
// Pi
// ---------------------------------------------------------------------------

let piAwaitingResponse = null; // resolve function for the pending UI request

function handlePi(frame) {
  switch (frame.type) {
    case "get_state":
      send({
        type: "response",
        id: frame.id,
        command: "get_state",
        success: true,
        data: {
          sessionId: "pi-session-1",
          sessionFile: "/pi-sessions/pi-session-1.jsonl",
        },
      });
      break;
    case "prompt":
      if (mode === "pi-crash") {
        process.stderr.write("mock pi crash\n");
        process.exit(3);
        return;
      }
      if (mode === "pi-interrupt") {
        trace({ marker: "pi-prompt-started" });
        // The abort arrives later and ends the turn.
        return;
      }
      if (mode === "pi-approval-twice") {
        send({ type: "agent_start" });
        for (const id of ["ui-1", "ui-2"]) {
          send({ type: "extension_ui_request", id, method: "confirm", title: `Allow ${id}?` });
        }
        trace({ marker: "pi-ui-requested-twice" });
        return;
      }
      if (mode === "pi-approval") {
        send({ type: "agent_start" });
        send({
          type: "extension_ui_request",
          id: "ui-1",
          method: "confirm",
          title: "Allow bash?",
        });
        trace({ marker: "pi-ui-requested" });
        return;
      }
      // pi-happy
      send({ type: "agent_start" });
      send({
        type: "message_update",
        assistantMessageEvent: { type: "thinking_delta", delta: "thinking " },
      });
      send({
        type: "message_update",
        assistantMessageEvent: { type: "text_delta", delta: "hello " },
      });
      send({
        type: "tool_execution_start",
        toolCallId: "tc1",
        toolName: "bash",
        args: { cmd: "ls" },
      });
      send({
        type: "tool_execution_end",
        toolCallId: "tc1",
        result: "out",
        isError: false,
      });
      send({
        type: "message_update",
        assistantMessageEvent: { type: "text_delta", delta: "world" },
      });
      send({
        type: "message_end",
        message: {
          role: "assistant",
          stopReason: "stop",
          usage: { input: 10, output: 5, totalTokens: 15 },
        },
      });
      send({ type: "agent_end", messages: [] });
      break;
    case "abort":
      if (mode === "pi-interrupt") {
        send({ type: "agent_end", messages: [], aborted: true });
      }
      break;
    case "extension_ui_response":
      if (mode === "pi-approval-twice") {
        piAnswers.push(frame.id);
        if (piAnswers.length < 2) break;
        send({
          type: "message_update",
          assistantMessageEvent: { type: "text_delta", delta: piAnswers.join(",") },
        });
        send({ type: "message_end", message: { role: "assistant", stopReason: "stop" } });
        send({ type: "agent_end", messages: [] });
        break;
      }
      if (mode === "pi-approval") {
        send({
          type: "message_update",
          assistantMessageEvent: {
            type: "text_delta",
            delta: frame.cancelled === true ? "denied" : "allowed",
          },
        });
        send({
          type: "message_end",
          message: { role: "assistant", stopReason: "stop" },
        });
        send({ type: "agent_end", messages: [] });
      }
      break;
    default:
      break;
  }
}

// ---------------------------------------------------------------------------
// Pi replay
// ---------------------------------------------------------------------------

const stdinQueue = [];
let stdinWaiter = null;

function offerStdinLine(line) {
  if (stdinWaiter) {
    const waiter = stdinWaiter;
    stdinWaiter = null;
    waiter(line);
    return;
  }
  stdinQueue.push(line);
}

function drainStdinLine() {
  return stdinQueue.length > 0 ? stdinQueue.shift() : null;
}

async function readStdinLine() {
  const queued = drainStdinLine();
  if (queued !== null) return queued;
  return new Promise((resolve) => {
    stdinWaiter = resolve;
    const timer = setTimeout(() => {
      if (stdinWaiter === resolve) stdinWaiter = null;
      resolve(null);
    }, 10_000);
    timer.unref();
  });
}

async function runPiReplay(transcriptPath) {
  const records = readFileSync(transcriptPath, "utf8")
    .split("\n")
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line));
  // The id the driver actually sent per command name; recorded `response` frames are
  // rewritten with it so the driver matches them.
  const sentIds = new Map();
  let firstExpect = true;
  for (const record of records) {
    if (record.type === "expect_outbound") {
      const frame = record.frame ?? {};
      if (frame.type === "process_start") continue;
      // The recorded session sends commands this driver never sends, so only the first
      // command is awaited; the rest are consumed opportunistically from the queue.
      const line = firstExpect ? await readStdinLine() : drainStdinLine();
      firstExpect = false;
      if (line === null) continue;
      let command;
      try {
        command = JSON.parse(line);
      } catch {
        continue;
      }
      trace(command);
      if (command && typeof command.id !== "undefined" && typeof command.type === "string") {
        sentIds.set(command.type, command.id);
      }
    } else if (record.type === "emit_inbound") {
      let frame = record.frame;
      if (frame.type === "response" && sentIds.has(frame.command)) {
        frame = { ...frame, id: sentIds.get(frame.command) };
      }
      send(frame);
      if (frame.type === "agent_end") break;
    }
  }
}

rl.on("line", (line) => {
  line = line.trim();
  if (!line) return;
  if (mode === "pi-replay") {
    offerStdinLine(line);
    return;
  }
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  trace(frame);
  if (mode.startsWith("acp")) handleAcp(frame);
  else handlePi(frame);
});

if (mode === "pi-replay") {
  runPiReplay(process.env.T3_MOCK_TRANSCRIPT ?? "").catch((error) => {
    process.stderr.write(`pi replay failed: ${error}\n`);
    process.exit(1);
  });
}