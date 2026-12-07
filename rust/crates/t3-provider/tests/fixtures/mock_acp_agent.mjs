// The mock ACP agent for `tests/acp_transport.rs`: newline-delimited JSON-RPC 2.0 over stdio.
//
// - `initialize` answers with protocol version 1.
// - `session/new` answers `{"sessionId":"s1"}`.
// - `session/prompt` sends two `session/update` notifications (`agent_message_chunk`), then
//   answers `{"stopReason":"end_turn"}` after a short delay; a `session/cancel` that arrives
//   before the delay ends the prompt with `{"stopReason":"cancelled"}` instead.
// - `test/spawnGrandchild` spawns `sleep 300` and answers its pid.
// - `test/hang` never answers (the transport must fail pending requests with `Closed`).
// - `test/error` answers a JSON-RPC error.

import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
let pendingPrompt = null;

function send(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

rl.on("line", (line) => {
  line = line.trim();
  if (!line) return;
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params } = message;
  switch (method) {
    case "initialize":
      send({
        jsonrpc: "2.0",
        id,
        result: { protocolVersion: 1, agentCapabilities: {} },
      });
      break;
    case "session/new":
      send({ jsonrpc: "2.0", id, result: { sessionId: "s1" } });
      break;
    case "session/prompt": {
      send({
        jsonrpc: "2.0",
        method: "test/promptStarted",
        params: { sessionId: params.sessionId },
      });
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: params.sessionId,
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "chunk one" },
          },
        },
      });
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: params.sessionId,
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "chunk two" },
          },
        },
      });
      const timer = setTimeout(() => {
        if (pendingPrompt && pendingPrompt.id === id) {
          send({ jsonrpc: "2.0", id, result: { stopReason: "end_turn" } });
          pendingPrompt = null;
        }
      }, 150);
      pendingPrompt = { id, timer };
      break;
    }
    case "session/cancel": {
      if (pendingPrompt) {
        clearTimeout(pendingPrompt.timer);
        send({
          jsonrpc: "2.0",
          id: pendingPrompt.id,
          result: { stopReason: "cancelled" },
        });
        pendingPrompt = null;
      }
      break;
    }
    case "test/spawnGrandchild": {
      const child = spawn("sleep", ["300"]);
      child.unref();
      send({ jsonrpc: "2.0", id, result: { pid: child.pid } });
      break;
    }
    case "test/hang":
      send({
        jsonrpc: "2.0",
        method: "test/hangAck",
        params: {},
      });
      break;
    case "test/error":
      send({
        jsonrpc: "2.0",
        id,
        error: { code: -32000, message: "mock failure" },
      });
      break;
    default:
      send({
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `method not found: ${method}` },
      });
  }
});