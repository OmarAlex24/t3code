// Mock provider agent for `tests/claude_codex_opencode_drivers.rs` (no npm deps).
//
// Usage: node claude_codex_mock.mjs <scripted|replay> <path> [log-path]
//
// When log-path is given, every stdin line and emitted frame is appended there as JSON.
//   {"on":"start","delayMs":0,"emit":frame|[frames],"stderr":"text","exitAfter":bool}
//   {"on":"request","match":"<method>","emit":frame|[frames]}   // driver JSON-RPC request
//   {"on":"response","match":"<id>","emit":frame|[frames]}      // driver response to a server request
//   {"on":"stdin","match":"<substring>","emit":frame|[frames]}  // any stdin line containing the substring
//
// scripted: <path> is an NDJSON script. Each entry is processed in order:
//
// In emitted frames the string "$reqId" is replaced with the id of the matched request.
//
// replay: <path> is a recorded transcript NDJSON. For every `emit_inbound` frame the frame is
// written to stdout; for every `expect_outbound` frame that is a JSON-RPC request the mock waits
// for the driver to send a request with the same method and rewrites the response ids to the ids
//
// the driver actually sent. Claude transcripts (SDK-level frames) are drained instead.
//
// When MOCK_LOG is set, every stdin line and emitted frame is appended there as JSON.

import { appendFileSync } from "node:fs";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";

const argv = process.argv.slice(2);
// Tolerate a leading subcommand argument (the codex driver prepends `app-server`).
const modeIndex = argv.findIndex((arg) => arg === "scripted" || arg === "replay");
if (modeIndex === -1) {
  console.error("usage: claude_codex_mock.mjs <scripted|replay> <path> [log-path]");
  process.exit(2);
}
const [mode, path, logArg] = [argv[modeIndex], argv[modeIndex + 1], argv[modeIndex + 2]];
const logPath = logArg ?? (process.env.MOCK_LOG || null);

function log(entry) {
  if (logPath) appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

function send(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
  log({ kind: "emit", frame });
}

const rl = createInterface({ input: process.stdin });
const pendingLines = [];
let wake = null;

rl.on("line", (raw) => {
  const line = raw.trim();
  if (!line) return;
  log({ kind: "stdin", line });
  let obj = null;
  try {
    obj = JSON.parse(line);
  } catch {
    obj = null;
  }
  pendingLines.push({ line, obj });
  if (wake) {
    const resolve = wake;
    wake = null;
    resolve();
  }
});

rl.on("close", () => {
  if (wake) {
    const resolve = wake;
    wake = null;
    resolve();
  }
});

async function nextLine() {
  while (pendingLines.length === 0) {
    if (rl.closed) return null;
    await new Promise((resolve) => {
      wake = resolve;
    });
  }
  return pendingLines.shift();
}

function substitute(value, reqId) {
  if (typeof value === "string") {
    // An exact "$reqId" keeps the request id's original JSON type (numbers stay numbers).
    if (value === "$reqId") return reqId;
    return value.split("$reqId").join(String(reqId));
  }
  if (Array.isArray(value)) return value.map((item) => substitute(item, reqId));
  if (value && typeof value === "object") {
    const out = {};
    for (const [key, item] of Object.entries(value)) out[key] = substitute(item, reqId);
    return out;
  }
  return value;
}

function emitFrames(emit, reqId) {
  const frames = Array.isArray(emit) ? emit : [emit];
  for (const frame of frames) send(substitute(frame, reqId));
}

async function runScripted() {
  const script = readFileSync(path, "utf8")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => JSON.parse(line));
  let index = 0;
  for (;;) {
    while (index < script.length && script[index].on === "start") {
      const entry = script[index];
      const delay = entry.delayMs ?? 0;
      if (delay > 0) await new Promise((resolve) => setTimeout(resolve, delay));
      if (entry.stderr) process.stderr.write(`${entry.stderr}\n`);
      emitFrames(entry.emit);
      index += 1;
      if (entry.exitAfter) {
        // Let queued stdout writes flush before the process ends.
        setTimeout(() => process.exit(0), 0);
        return;
      }
    }
    if (index >= script.length) return;
    const entry = script[index];
    let matchedId = null;
    for (;;) {
      const line = await nextLine();
      if (line === null) return;
      if (entry.on === "stdin") {
        if (line.line.includes(entry.match)) break;
        continue;
      }
      const obj = line.obj;
      if (obj === null) continue;
      if (entry.on === "request" && obj.method === entry.match && obj.id !== undefined) {
        matchedId = obj.id;
        break;
      }
      if (entry.on === "response" && obj.id !== undefined && String(obj.id) === String(entry.match)) {
        break;
      }
    }
    emitFrames(entry.emit, matchedId);
    index += 1;
    if (entry.stderr) {
      process.stderr.write(`${entry.stderr}\n`);
    }
    if (entry.exitAfter) {
      // Let queued stdout writes flush before the process ends.
      setTimeout(() => process.exit(0), 0);
      return;
    }
  }
}

async function runReplay() {
  const frames = readFileSync(path, "utf8")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => JSON.parse(line));
  const start = frames.find((frame) => frame.type === "transcript_start");
  const provider = start ? String(start.provider ?? "") : "codex";
  const inbound = frames.filter((frame) => frame.type === "emit_inbound");
  if (provider.startsWith("claude")) {
    // The driver writes raw CLI stream-json lines the transcript never saw; just drain them.
    for (const frame of inbound) send(frame.frame);
    for (;;) {
      const line = await nextLine();
      if (line === null) return;
    }
  }
  const expectsByLabel = new Map();
  for (const frame of frames) {
    if (frame.type !== "expect_outbound") continue;
    const wire = frame.frame;
    if (wire && wire.method !== undefined && wire.id !== undefined) {
      const queue = expectsByLabel.get(frame.label) ?? [];
      queue.push(wire);
      expectsByLabel.set(frame.label, queue);
    }
  }
  const idMap = new Map();
  for (const frame of inbound) {
    const wire = frame.frame;
    if (wire === undefined) continue;
    if (wire.id !== undefined && (wire.result !== undefined || wire.error !== undefined)) {
      const queue = expectsByLabel.get(frame.label);
      if (queue !== undefined && queue.length > 0) {
        const expect = queue.shift();
        for (;;) {
          const line = await nextLine();
          if (line === null) break;
          const obj = line.obj;
          if (obj !== null && obj.method === expect.method && obj.id !== undefined) {
            idMap.set(expect.id, obj.id);
            break;
          }
        }
      }
    }
    if (wire.id !== undefined && idMap.has(wire.id)) {
      send({ ...wire, id: idMap.get(wire.id) });
    } else {
      send(wire);
    }
  }
  for (;;) {
    const line = await nextLine();
    if (line === null) return;
  }
}

if (mode === "scripted") {
  await runScripted();
} else if (mode === "replay") {
  await runReplay();
} else {
  process.stderr.write(`unknown mode ${mode}\n`);
  process.exit(2);
}