#!/usr/bin/env node
// Pi RPC mocks for the interrupt/flag-injection cases in `tests/acp_and_pi_drivers.rs`.
// The mode comes from `T3_MOCK_MODE` (or the first argv position); every received frame is
// appended to `T3_MOCK_TRACE` as one JSON line when that variable names a file.
//
// Modes:
// - `pi-ignore-abort`: get_state, then a prompt that streams one chunk and never finishes.
//   `abort` is deliberately ignored so the driver must kill the process group.
// - `pi-eof-abort`: like the above, but `abort` closes stdout (EOF without `agent_end`).
// - `pi-tool-without-iserror`: get_state, then a prompt whose `tool_execution_end` frames
//   omit `isError` (or report `false`), then `agent_end`.

import { appendFileSync } from "node:fs";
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

function handle(frame) {
  switch (frame.type) {
    case "get_state":
      send({
        type: "response",
        id: frame.id,
        command: "get_state",
        success: true,
        data: { sessionId: "pi-session-1", sessionFile: "/pi-sessions/pi-session-1.jsonl" },
      });
      break;
    case "prompt":
      send({ type: "agent_start" });
      send({
        type: "message_update",
        assistantMessageEvent: { type: "text_delta", delta: "working" },
      });
      if (mode === "pi-tool-without-iserror") {
        send({
          type: "tool_execution_start",
          toolCallId: "tc-plain",
          toolName: "bash",
          args: { cmd: "ls" },
        });
        // No `isError` key at all: Pi reports success by omission.
        send({ type: "tool_execution_end", toolCallId: "tc-plain", result: "out" });
        send({
          type: "tool_execution_start",
          toolCallId: "tc-false",
          toolName: "bash",
          args: { cmd: "pwd" },
        });
        send({
          type: "tool_execution_end",
          toolCallId: "tc-false",
          result: "out",
          isError: false,
        });
        send({
          type: "tool_execution_start",
          toolCallId: "tc-error",
          toolName: "bash",
          args: { cmd: "false" },
        });
        send({
          type: "tool_execution_end",
          toolCallId: "tc-error",
          result: "boom",
          isError: true,
        });
        send({ type: "message_end", message: { role: "assistant", stopReason: "stop" } });
        send({ type: "agent_end", messages: [] });
        return;
      }
      trace({ marker: "pi-prompt-started" });
      // Both interrupt modes wait for `abort`; only the abort decides what happens next.
      break;
    case "abort":
      trace({ frame });
      if (mode === "pi-eof-abort") {
        // The process dies before it can answer, so stdout reaches EOF.
        process.exit(0);
      }
      // `pi-ignore-abort` ignores it on purpose.
      break;
    default:
      break;
  }
}

createInterface({ input: process.stdin }).on("line", (line) => {
  line = line.trim();
  if (!line) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  trace(frame);
  handle(frame);
});
