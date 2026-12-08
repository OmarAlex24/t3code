#!/usr/bin/env node
// Self-test for check-upstream-drift.mjs: diff math on synthetic snapshots, then the CLI end to
// end against an offline snapshot in a temp dir (index rebuild, zero drift, stale fallback).
//
//   node rust/scripts/test-upstream-drift.mjs
import * as NodeAssert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

import { channelReport, diffIndexes, fingerprint, indexSnapshot } from "./check-upstream-drift.mjs";

const SCRIPT = NodeURL.fileURLToPath(new URL("./check-upstream-drift.mjs", import.meta.url));
let passed = 0;
const test = (name, fn) => {
  fn();
  passed += 1;
  console.log(`ok   ${name}`);
};

const snapshot = (commit, entities, flows = [], extra = {}) => ({
  contentHash: `hash-${commit}`,
  meta: { commit, ref: `v-${commit}`, committedAt: "2026-12-01T00:00:00Z" },
  entities,
  flows,
  ...extra,
});
const rpc = (name, extra = {}) => ({ id: `rpc:${name}`, kind: "rpc", name, ...extra });
const schema = (name, shape) => ({ id: `schema:${name}`, kind: "schema", name, shape });

const base = snapshot(
  "aaa",
  [
    rpc("keep", { source: { line: 1 } }),
    rpc("edit", { transport: "ws" }),
    rpc("drop"),
    schema("Same", { kind: "primitive", name: "string" }),
    { id: "ipc-channel:desktop%3Aping", kind: "ipc-channel", name: "desktop:ping" },
    { id: "unknown-kind:x", kind: "unknown-kind" },
  ],
  [{ id: "flow:rpc%3Akeep", steps: [{ entity: "rpc:keep", source: { line: 3 } }] }],
  { docs: "apps/server/src/persistence/Migrations/001_Init.ts" },
);
const live = snapshot(
  "bbb",
  [
    rpc("keep", { source: { line: 99 }, attributes: { callers: 7 } }),
    rpc("edit", { transport: "http" }),
    rpc("new"),
    schema("Same", { kind: "primitive", name: "string" }),
    schema("Fresh", { kind: "primitive", name: "number" }),
    { id: "ipc-channel:desktop%3Aping", kind: "ipc-channel", name: "desktop:ping" },
  ],
  [
    { id: "flow:rpc%3Akeep", score: 40, steps: [{ entity: "rpc:keep", source: { line: 8 } }] },
    { id: "flow:rpc%3Anew", steps: [{ entity: "rpc:new" }] },
  ],
  {
    docs: "persistence/Migrations/001_Init.ts persistence/Migrations/002_Next.ts persistence/Migrations/002_Next.ts",
  },
);

test("fingerprint ignores source, usages, score and usage counters", () => {
  NodeAssert.equal(
    fingerprint(rpc("a", { source: { line: 1 }, attributes: { callers: 1, framework: "x" } })),
    fingerprint(rpc("a", { source: { line: 2 }, attributes: { callers: 9, framework: "x" } })),
  );
  NodeAssert.notEqual(
    fingerprint(rpc("a", { attributes: { framework: "x" } })),
    fingerprint(rpc("a", { attributes: { framework: "y" } })),
  );
});

test("indexSnapshot groups by kind, strips prefixes and finds migrations", () => {
  const index = indexSnapshot(base);
  NodeAssert.deepEqual(Object.keys(index.kinds.rpc), ["drop", "edit", "keep"]);
  NodeAssert.deepEqual(Object.keys(index.kinds.ipc), ["desktop%3Aping"]);
  NodeAssert.deepEqual(Object.keys(index.kinds.flows), ["rpc%3Akeep"]);
  NodeAssert.deepEqual(Object.keys(index.kinds.migrations), ["001_Init"]);
  NodeAssert.equal(index.version, "v-aaa");
  NodeAssert.throws(() => indexSnapshot({ entities: "x" }));
});

test("diff counts added, removed, changed and unchanged per kind", () => {
  const report = channelReport(indexSnapshot(base), live);
  NodeAssert.deepEqual(report.byKind.rpc, {
    baseline: 3,
    live: 3,
    added: 1,
    removed: 1,
    changed: 1,
    unchanged: 1,
  });
  NodeAssert.deepEqual(report.byKind.schemas, {
    baseline: 1,
    live: 2,
    added: 1,
    removed: 0,
    changed: 0,
    unchanged: 1,
  });
  NodeAssert.equal(report.byKind.flows.unchanged, 1, "a flow whose only change is location");
  NodeAssert.equal(report.byKind.flows.added, 1);
  NodeAssert.deepEqual(report.byKind.migrations, {
    baseline: 1,
    live: 2,
    added: 1,
    removed: 0,
    changed: 0,
    unchanged: 1,
  });
  NodeAssert.equal(report.byKind.ipc.unchanged, 1);
  NodeAssert.equal(report.added, 4);
  NodeAssert.equal(report.removed, 1);
  NodeAssert.equal(report.changed, 1);
  NodeAssert.deepEqual(report.sample.removed, ["rpc:drop"]);
  NodeAssert.deepEqual(report.sample.added, [
    "rpc:new",
    "migrations:002_Next",
    "flows:rpc:new",
    "schemas:Fresh",
  ]);
  for (const row of Object.values(report.byKind))
    NodeAssert.equal(row.baseline + row.added - row.removed, row.live, "rows balance");
});

test("prototype property names are entity names, never inherited members", () => {
  const before = indexSnapshot(snapshot("proto-a", [rpc("constructor"), rpc("toString")]));
  const afterChanged = indexSnapshot(
    snapshot("proto-b", [rpc("constructor", { transport: "http" }), rpc("toString")]),
  );
  const report = diffIndexes(before, afterChanged);
  NodeAssert.deepEqual(report.byKind.rpc, {
    baseline: 2,
    live: 2,
    added: 0,
    removed: 0,
    changed: 1,
    unchanged: 1,
  });
  const afterMissing = indexSnapshot(snapshot("proto-c", [rpc("constructor")]));
  const removed = diffIndexes(before, afterMissing);
  NodeAssert.equal(removed.byKind.rpc.removed, 1);
  NodeAssert.deepEqual(removed.sample.removed, ["rpc:toString"]);
});

test("identical snapshots have zero drift and samples cap cleanly", () => {
  const same = diffIndexes(indexSnapshot(base), indexSnapshot(base));
  NodeAssert.equal(same.added + same.removed + same.changed, 0);
  const many = snapshot(
    "ccc",
    Array.from({ length: 20 }, (_, i) => rpc(`n${String(i).padStart(2, "0")}`)),
  );
  const capped = diffIndexes(indexSnapshot(base), indexSnapshot(many), 3);
  NodeAssert.equal(capped.added, 20);
  NodeAssert.deepEqual(capped.sample.added, ["rpc:n00", "rpc:n01", "rpc:n02"]);
});

test("CLI: rebuilds the index offline, reports zero drift, keeps results when stale", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "upstream-drift-"));
  try {
    const paths = {
      snapshot: NodePath.join(dir, "snapshot.json"),
      baseline: NodePath.join(dir, "baseline.json"),
      index: NodePath.join(dir, "index.json"),
      out: NodePath.join(dir, "drift.json"),
    };
    NodeFS.writeFileSync(paths.snapshot, JSON.stringify(base));
    NodeFS.writeFileSync(
      paths.baseline,
      JSON.stringify({ ref: "v-aaa", commit: "aaa", contentHash: "hash-aaa" }),
    );
    const run = (snapshotPath) =>
      NodeChildProcess.spawnSync(
        process.execPath,
        [
          SCRIPT,
          "--offline-snapshot",
          snapshotPath,
          "--baseline",
          paths.baseline,
          "--baseline-index",
          paths.index,
          "--out",
          paths.out,
        ],
        { encoding: "utf8" },
      );
    const first = run(paths.snapshot);
    NodeAssert.equal(first.status, 0, first.stderr);
    NodeAssert.ok(NodeFS.existsSync(paths.index), "index written");
    const report = JSON.parse(NodeFS.readFileSync(paths.out, "utf8"));
    NodeAssert.deepEqual(report.baseline, {
      version: "v-aaa",
      commit: "aaa",
      contentHash: "hash-aaa",
    });
    for (const channel of ["stable", "nightly"]) {
      NodeAssert.equal(report[channel].added + report[channel].removed, 0, channel);
      NodeAssert.equal(report[channel].stale, undefined, channel);
    }
    const second = run(NodePath.join(dir, "missing.json"));
    NodeAssert.equal(second.status, 0, second.stderr);
    const stale = JSON.parse(NodeFS.readFileSync(paths.out, "utf8"));
    NodeAssert.equal(stale.stable.stale, true);
    NodeAssert.equal(stale.nightly.commit, "aaa", "previous result kept");
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

console.log(`\n${passed} passed`);
