#!/usr/bin/env node
// Reproduces `parity.surfaces[schemas].ported` in rust/status/progress.json.
// A schema counts when an everdoc schema entity matches a golden fixture entry by name and source
// file. A union counts only when every member is typed (contracts/orchestration_v2_full.json).
//
//   node rust/site/count-schemas.mjs [--snapshot <everdoc snapshot.json>]
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";

const GOLDEN = NodePath.resolve(
  NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)),
  "../golden",
);
const { values: args } = NodeUtil.parseArgs({
  options: {
    snapshot: { type: "string", default: "https://t3code.everdoc.dev/stable/snapshot.json" },
  },
});

const snapshot = /^https?:/.test(args.snapshot)
  ? await (await fetch(args.snapshot, { signal: AbortSignal.timeout(30_000) })).json()
  : JSON.parse(NodeFS.readFileSync(args.snapshot, "utf8"));
const read = (path) => JSON.parse(NodeFS.readFileSync(NodePath.join(GOLDEN, path), "utf8"));
const base = read("contracts/base_schemas.json");
const auth = read("contracts/auth_server.json");
const orch = read("contracts/orchestration_v2.json");
const orchFull = read("contracts/orchestration_v2_full.json");
const rpc = read("wire/rpc_v4.json");
const generatedPath = NodePath.join(GOLDEN, "contracts/generated_schemas.json");
const generated = NodeFS.existsSync(generatedPath)
  ? read("contracts/generated_schemas.json")
  : null;
const generatedTestPath = NodePath.resolve(
  GOLDEN,
  "../crates/t3-contracts-generated/tests/generated_schemas_golden.rs",
);
const generatedTest = NodeFS.existsSync(generatedTestPath)
  ? NodeFS.readFileSync(generatedTestPath, "utf8")
  : "";

const everdoc = new Map();
for (const e of snapshot.entities)
  if (e.kind === "schema") everdoc.set(e.name, [...(everdoc.get(e.name) ?? []), e.source.path]);

const entries = [];
const add = (fixture, group, kind) => {
  for (const [name, value] of Object.entries(group ?? {})) {
    const own = typeof value?.source === "string" ? [value.source.split(":")[0]] : null;
    entries.push({
      name: typeof value?.name === "string" ? value.name : name,
      value,
      kind,
      files: own ?? Object.keys(fixture.sources),
    });
  }
};
add(base, base.schemas, "schema");
add(base, base.literals, "literal");
add(auth, auth.schemas, "schema");
add(orch, orch.schemas, "schema");
add(orchFull, orchFull.unions, "union");
add(rpc, rpc.http.errors, "error");
add(rpc, rpc.http.literals, "literal");
add(rpc, rpc.http.queries, "query");
// Generated entries count only when the generated Rust test suite contains their exact key and
// the fixture carries at least one TypeScript-verified valid vector.
if (generated) {
  const tested = Object.fromEntries(
    Object.entries(generated.schemas ?? {})
      .filter(
        ([key, value]) => generatedTest.includes(`"${key}"`) && (value.valid?.length ?? 0) > 0,
      )
      .map(([, value]) => [`${value.source}#${value.name}`, value]),
  );
  add({ sources: generated.sources }, tested, "schema");
}

const matchedByEntity = new Map();
for (const entry of entries) {
  for (const sourcePath of everdoc.get(entry.name) ?? []) {
    if (!entry.files.includes(sourcePath)) continue;
    const key = `${entry.name}\0${sourcePath}`;
    if (matchedByEntity.has(key)) {
      continue;
    }
    matchedByEntity.set(key, { ...entry, entityKey: key, sourcePath });
  }
}
const matched = [...matchedByEntity.values()];
const fullyTyped = (e) => e.value.tags.every((tag) => e.value.typedTags.includes(tag));
const unions = matched.filter((e) => e.kind === "union" && !fullyTyped(e));
const counted = matched.filter((e) => e.kind !== "union" || fullyTyped(e));
const passthrough = (e) =>
  e.kind === "union"
    ? Object.values(e.value.passthroughByTag ?? {}).some((fields) => Object.keys(fields).length > 0)
    : Object.keys(e.value?.passthrough ?? {}).length > 0;
const partial = counted.filter(passthrough);

const duplicateCountedEntities = counted.length - new Set(counted.map((e) => e.entityKey)).size;
console.log(`matched by name + source file   ${matched.length}`);
console.log(`duplicate counted entities      ${duplicateCountedEntities}`);
console.log(
  `everdoc schema entities         ${snapshot.entities.filter((e) => e.kind === "schema").length}`,
);
console.log(
  `unions left out                 ${unions.length} (${unions.map((u) => `${u.name} ${u.value.typedTags.length}/${u.value.tags.length} typed`).join(", ")})`,
);
console.log(`ported schemas                  ${counted.length}`);
console.log(
  `  with opaque passthrough fields ${partial.length} (${partial.map((p) => p.name).join(", ")})`,
);
console.log(
  `everdoc ${snapshot.meta?.ref ?? "?"} ${String(snapshot.meta?.commit).slice(0, 10)} · contentHash ${snapshot.contentHash}`,
);
