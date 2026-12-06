#!/usr/bin/env node
// Records the upstream TS surface the port is measured against, from everdoc's published snapshot.
// Writes rust/status/everdoc-baseline.json and the `upstreamBaseline` block of rust/status/progress.json.
// Offline or on a bad response it keeps the last baseline (marked stale) and exits 0.
//
//   node rust/scripts/sync-everdoc-counts.mjs [--url <snapshot.json>] [--file <local snapshot.json>]
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "..");
const BASELINE = NodePath.join(ROOT, "status/everdoc-baseline.json");
const PROGRESS = NodePath.join(ROOT, "status/progress.json");
const { values: args } = NodeUtil.parseArgs({
  options: {
    url: { type: "string", default: "https://t3code.everdoc.dev/stable/snapshot.json" },
    file: { type: "string" },
  },
});

// everdoc entity kinds behind each denominator the progress site reports.
const ENTITY_KINDS = {
  schemas: "schema",
  rpc: "rpc",
  http: "http-route",
  cli: "cli-command",
  mcp: "mcp-tool",
  processes: "external-process",
  env: "env-var",
};

const readJson = (path) => JSON.parse(NodeFS.readFileSync(path, "utf8"));
const writeJson = (path, value) =>
  NodeFS.writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);

async function loadSnapshot() {
  if (args.file) return readJson(args.file);
  const response = await fetch(args.url, { signal: AbortSignal.timeout(30_000) });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return response.json();
}

function summarize(snapshot) {
  if (!Array.isArray(snapshot?.entities) || typeof snapshot?.meta?.commit !== "string") {
    throw new Error("snapshot has no entities or meta.commit");
  }
  const byKind = new Map();
  for (const entity of snapshot.entities)
    byKind.set(entity.kind, (byKind.get(entity.kind) ?? 0) + 1);
  const counts = Object.fromEntries(
    Object.entries(ENTITY_KINDS).map(([key, kind]) => [key, byKind.get(kind) ?? 0]),
  );
  return {
    source: args.file ? `file:${NodePath.basename(args.file)}` : args.url,
    fetchedAt: new Date().toISOString(),
    stale: false,
    ...counts,
    flows: Array.isArray(snapshot.flows) ? snapshot.flows.length : 0,
    commit: snapshot.meta.commit,
    ref: snapshot.meta.ref ?? null,
    channel: snapshot.meta.channel ?? null,
    committedAt: snapshot.meta.committedAt ?? null,
    contentHash: snapshot.contentHash ?? null,
  };
}

let baseline;
try {
  baseline = summarize(await loadSnapshot());
} catch (error) {
  if (!NodeFS.existsSync(BASELINE)) {
    console.warn(
      `everdoc unavailable (${error.message}) and no previous baseline; nothing written`,
    );
    process.exit(0);
  }
  baseline = { ...readJson(BASELINE), stale: true, staleReason: String(error.message) };
  console.warn(
    `everdoc unavailable (${error.message}); keeping the baseline from ${baseline.fetchedAt}`,
  );
}

writeJson(BASELINE, baseline);
if (NodeFS.existsSync(PROGRESS)) {
  const progress = readJson(PROGRESS);
  progress.upstreamBaseline = baseline;
  writeJson(PROGRESS, progress);
}
console.log(
  `everdoc ${baseline.channel ?? "?"} ${String(baseline.commit).slice(0, 10)}: ` +
    Object.keys(ENTITY_KINDS)
      .map((key) => `${key}=${baseline[key]}`)
      .join(" ") +
    ` flows=${baseline.flows}${baseline.stale ? " (stale)" : ""}`,
);
