#!/usr/bin/env node
// Diffs everdoc's stable and nightly snapshots against the baseline into status/upstream-drift.json.
// everdoc keeps no per-version snapshots, so status/everdoc-baseline-index.json holds the baseline's
// entities, rebuilt from any fetched snapshot whose contentHash matches. Offline keeps old results.
//   node rust/scripts/check-upstream-drift.mjs [--offline-snapshot <file>] [--baseline <file>] ...
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "..");
const CHANNELS = ["stable", "nightly"];
const SNAPSHOT_URL = (channel) => `https://t3code.everdoc.dev/${channel}/snapshot.json`;
const SAMPLE_LIMIT = 8;

// Output key → everdoc entity kind. `flows` and `migrations` are not entities (see indexSnapshot).
export const KINDS = {
  rpc: "rpc",
  http: "http-route",
  cli: "cli-command",
  mcp: "mcp-tool",
  ipc: "ipc-channel",
  routes: "route",
  processes: "external-process",
  env: "env-var",
  migrations: null,
  flows: null,
  schemas: "schema",
};

// Location and usage counters move on unrelated edits; they are not the entity's contract.
const VOLATILE_KEYS = new Set(["source", "usages", "score", "completeness"]);
const VOLATILE_ATTRIBUTES = new Set(["callers", "definitions", "handlers", "reads"]);
// everdoc has no migration entity; migration modules show up as source paths in the snapshot.
const MIGRATION_FILE = /persistence\/Migrations\/(\d{3}_[A-Za-z0-9_]+)\.ts/g;

function canonical(value, parentKey) {
  if (Array.isArray(value)) return value.map((item) => canonical(item));
  if (value === null || typeof value !== "object") return value;
  const out = {};
  for (const key of Object.keys(value).sort()) {
    if (VOLATILE_KEYS.has(key)) continue;
    if (parentKey === "attributes" && VOLATILE_ATTRIBUTES.has(key)) continue;
    const kept = canonical(value[key], key);
    if (key === "attributes" && kept && Object.keys(kept).length === 0) continue;
    out[key] = kept;
  }
  return out;
}

export function fingerprint(entity) {
  return NodeCrypto.createHash("sha1")
    .update(JSON.stringify(canonical(entity)))
    .digest("hex")
    .slice(0, 10);
}

/** `{ contentHash, commit, version, kinds: { [key]: { [name]: fingerprint } } }`. */
export function indexSnapshot(snapshot) {
  if (!Array.isArray(snapshot?.entities) || typeof snapshot?.meta?.commit !== "string") {
    throw new Error("snapshot has no entities or meta.commit");
  }
  const keyOf = new Map(Object.entries(KINDS).map(([key, kind]) => [kind, key]));
  const kinds = Object.fromEntries(
    Object.keys(KINDS).map((key) => [key, Object.create(null)]),
  );
  for (const entity of snapshot.entities) {
    const key = keyOf.get(entity?.kind);
    if (!key || typeof entity.id !== "string") continue;
    kinds[key][entity.id.slice(entity.kind.length + 1)] = fingerprint(entity);
  }
  for (const flow of Array.isArray(snapshot.flows) ? snapshot.flows : []) {
    if (typeof flow?.id === "string")
      kinds.flows[flow.id.replace(/^flow:/, "")] = fingerprint(flow);
  }
  for (const [, name] of JSON.stringify(snapshot).matchAll(MIGRATION_FILE))
    kinds.migrations[name] = "";
  for (const key of Object.keys(kinds)) kinds[key] = sortObject(kinds[key]);
  return {
    contentHash: snapshot.contentHash ?? null,
    commit: snapshot.meta.commit,
    version: snapshot.meta.ref ?? null,
    kinds,
  };
}

function sortObject(object) {
  const sorted = Object.create(null);
  for (const key of Object.keys(object).sort()) sorted[key] = object[key];
  return sorted;
}

const display = (name) => {
  try {
    return decodeURIComponent(name);
  } catch {
    return name;
  }
};

/** Diffs two entity indexes; samples favour the contract kinds in KINDS order. */
export function diffIndexes(baseline, live, sampleLimit = SAMPLE_LIMIT) {
  const byKind = {};
  const added = [];
  const removed = [];
  let changed = 0;
  for (const key of Object.keys(KINDS)) {
    const before = baseline.kinds?.[key] ?? {};
    const after = live.kinds?.[key] ?? {};
    const row = {
      baseline: Object.keys(before).length,
      live: Object.keys(after).length,
      added: 0,
      removed: 0,
      changed: 0,
      unchanged: 0,
    };
    for (const name of Object.keys(after)) {
      if (!Object.hasOwn(before, name)) {
        row.added += 1;
        added.push(`${key}:${display(name)}`);
      } else if (before[name] !== after[name]) row.changed += 1;
      else row.unchanged += 1;
    }
    for (const name of Object.keys(before)) {
      if (!Object.hasOwn(after, name)) {
        row.removed += 1;
        removed.push(`${key}:${display(name)}`);
      }
    }
    changed += row.changed;
    byKind[key] = row;
  }
  return {
    added: added.length,
    removed: removed.length,
    changed,
    byKind,
    sample: { added: added.slice(0, sampleLimit), removed: removed.slice(0, sampleLimit) },
  };
}

export function channelReport(baselineIndex, snapshot) {
  const live = indexSnapshot(snapshot);
  return {
    version: live.version,
    commit: live.commit,
    committedAt: snapshot.meta.committedAt ?? null,
    contentHash: live.contentHash,
    ...diffIndexes(baselineIndex, live),
  };
}

const readJson = (path) => JSON.parse(NodeFS.readFileSync(path, "utf8"));
const writeJson = (path, value) =>
  NodeFS.writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);

async function loadSnapshot(channel, offlinePath) {
  if (offlinePath) return readJson(offlinePath);
  const response = await fetch(SNAPSHOT_URL(channel), { signal: AbortSignal.timeout(90_000) });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return response.json();
}

async function main() {
  const { values: args } = NodeUtil.parseArgs({
    options: {
      "offline-snapshot": { type: "string" },
      baseline: { type: "string", default: NodePath.join(ROOT, "status/everdoc-baseline.json") },
      "baseline-index": {
        type: "string",
        default: NodePath.join(ROOT, "status/everdoc-baseline-index.json"),
      },
      out: { type: "string", default: NodePath.join(ROOT, "status/upstream-drift.json") },
    },
  });
  const baseline = readJson(args.baseline);
  const previous = NodeFS.existsSync(args.out) ? readJson(args.out) : null;
  let baselineIndex = NodeFS.existsSync(args["baseline-index"])
    ? readJson(args["baseline-index"])
    : null;
  if (baselineIndex?.contentHash !== baseline.contentHash) baselineIndex = null;

  const snapshots = {};
  const errors = {};
  for (const channel of CHANNELS) {
    try {
      snapshots[channel] = await loadSnapshot(channel, args["offline-snapshot"]);
    } catch (error) {
      errors[channel] = String(error.message);
    }
  }

  if (!baselineIndex) {
    const match = CHANNELS.map((c) => snapshots[c]).find(
      (s) => s && s.contentHash === baseline.contentHash,
    );
    if (match) {
      baselineIndex = indexSnapshot(match);
      writeJson(args["baseline-index"], baselineIndex);
      console.log(`baseline index rebuilt from ${baselineIndex.version} (${baseline.contentHash})`);
    }
  }
  if (!baselineIndex) {
    console.warn(
      `no entity index for baseline ${baseline.contentHash} and no live snapshot matches it; ` +
        `keeping ${previous ? "the previous drift report" : "no drift report"}`,
    );
    process.exit(0);
  }

  const report = {
    checkedAt: new Date().toISOString(),
    baseline: {
      version: baseline.ref ?? null,
      commit: baseline.commit ?? null,
      contentHash: baseline.contentHash ?? null,
    },
  };
  for (const channel of CHANNELS) {
    if (!errors[channel]) {
      try {
        report[channel] = channelReport(baselineIndex, snapshots[channel]);
        continue;
      } catch (error) {
        errors[channel] = String(error.message);
      }
    }
    const kept = previous?.[channel] ?? null;
    report[channel] = kept && { ...kept, stale: true, staleReason: errors[channel] };
    console.warn(`everdoc ${channel} unavailable (${errors[channel]}); keeping the last result`);
  }

  writeJson(args.out, report);
  for (const channel of CHANNELS) {
    const r = report[channel];
    if (!r) continue;
    const kinds = Object.entries(r.byKind)
      .filter(([, row]) => row.added || row.removed)
      .map(([key, row]) => `${key} +${row.added}/-${row.removed}`)
      .join(" ");
    console.log(
      `${channel.padEnd(7)} ${r.version} ${String(r.commit).slice(0, 10)}: ` +
        `+${r.added} -${r.removed} ~${r.changed}${kinds ? ` (${kinds})` : ""}${r.stale ? " (stale)" : ""}`,
    );
  }
}

if (process.argv[1] && NodeURL.pathToFileURL(process.argv[1]).href === import.meta.url) {
  await main();
}
