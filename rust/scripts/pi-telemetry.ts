// Summarizes `pi --mode json` worker logs: turns, Qwen4 tokens, tool calls, wall time.
// Usage: node rust/scripts/pi-telemetry.ts <log-dir>   (prints JSON keyed by ticket)
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

const dir = process.argv[2];
if (!dir) throw new Error("usage: pi-telemetry.ts <log-dir>");
const summary: Record<string, Record<string, number>> = {};
for (const file of NodeFS.readdirSync(dir)
  .filter((name) => name.endsWith(".jsonl"))
  .sort()) {
  const ticket = file.split(".")[0]!;
  const entry = (summary[ticket] ??= {
    attempts: 0,
    turns: 0,
    toolCalls: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    reasoningTokens: 0,
    wallSeconds: 0,
    modelMs: 0,
    lastExitCode: -1,
  });
  entry.attempts! += 1;
  for (const line of NodeFS.readFileSync(NodePath.join(dir, file), "utf8").split("\n")) {
    if (!line.startsWith("{")) continue;
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      continue;
    }
    if (event.type === "turn_end") entry.turns! += 1;
    if (event.type === "tool_execution_start") entry.toolCalls! += 1;
    if (event.type === "message_end" && event.message?.role === "assistant") {
      const usage = event.message.usage ?? {};
      entry.inputTokens! += usage.input ?? 0;
      entry.outputTokens! += usage.output ?? 0;
      entry.cacheReadTokens! += usage.cacheRead ?? 0;
      entry.reasoningTokens! += usage.reasoning ?? 0;
      entry.modelMs! += event.message.durationMs ?? 0;
    }
    if (event.type === "t3_worker_exit") {
      entry.wallSeconds! += event.wallSeconds;
      entry.lastExitCode = event.exitCode;
    }
  }
}
for (const entry of Object.values(summary)) {
  const prompt = entry.inputTokens! + entry.cacheReadTokens!;
  entry.cacheHitRatio =
    prompt === 0 ? 0 : Math.round((entry.cacheReadTokens! / prompt) * 1000) / 1000;
}
console.log(JSON.stringify(summary, null, 2));
