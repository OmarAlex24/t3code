// Wave 2B transcript goldens: every OrchestratorV2 scenario the repo's own replay testkit runs
// (the 161 recorded provider transcripts plus the ad hoc scenarios around them), captured as the
// stored DomainEvents the real TS orchestrator committed and the shell snapshot ProjectionStoreV2
// read back afterwards.
// Run from the repo root:
//   node rust/scripts/export-wave2b-transcripts.ts
// The script instruments testkit/OrchestratorScenario.ts for the duration of one vitest run and
// always restores it. Runs are deterministic (DeterministicRuntime: TestClock + seeded ids).
import * as NodeChild from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { GOLDEN, ROOT, makeHeader } from "./golden-engine.ts";

const header = makeHeader("rust/scripts/export-wave2b-transcripts.ts");
const TESTKIT = "apps/server/src/orchestration-v2/testkit";
const SCENARIO_SOURCE = `${TESTKIT}/OrchestratorScenario.ts`;
const FIXTURES = NodePath.join(ROOT, TESTKIT, "fixtures");
const scenarioPath = NodePath.join(ROOT, SCENARIO_SOURCE);
const original = NodeFS.readFileSync(scenarioPath, "utf8");
const dump = NodePath.join(NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-wave2b-")), "runs.ndjson");

const IMPORTS = `import * as __RustFS from "node:fs";
import {
  OrchestrationV2StoredEvent as __RustStored,
  OrchestrationV2ThreadShellSnapshot as __RustShell,
} from "@t3tools/contracts";
`;
const ANCHOR = "      return {\n        storedEvents,\n        domainEvents:";
const CAPTURE = `      if (process.env.T3_RUST_TRANSCRIPT_EXPORT) {
        const __enc = (schema: any, value: unknown) =>
          Schema.encodeUnknownSync(Schema.toCodecJson(schema))(value);
        __RustFS.appendFileSync(
          process.env.T3_RUST_TRANSCRIPT_EXPORT,
          JSON.stringify({
            name: scenario.name,
            events: storedEvents.map((stored) => __enc(__RustStored, stored)),
            shellSnapshot: __enc(__RustShell, shellSnapshot),
          }) + "\\n",
        );
      }
`;
if (!original.includes(ANCHOR)) throw new Error(`${SCENARIO_SOURCE} changed: capture anchor missing`);

const fromIndex = process.argv.indexOf("--from");
const existingDump = fromIndex === -1 ? undefined : process.argv[fromIndex + 1];
const restore = () => NodeFS.writeFileSync(scenarioPath, original);
let status: number | null = 0;
if (existingDump === undefined) {
  process.on("SIGINT", () => {
    restore();
    process.exit(130);
  });
  try {
    NodeFS.writeFileSync(scenarioPath, IMPORTS + original.replace(ANCHOR, CAPTURE + ANCHOR));
    const result = NodeChild.spawnSync(
      NodePath.join(ROOT, "node_modules/.bin/vp"),
      ["test", "run", "src/orchestration-v2/testkit"],
      {
        cwd: NodePath.join(ROOT, "apps/server"),
        env: { ...process.env, T3_RUST_TRANSCRIPT_EXPORT: dump },
        stdio: ["ignore", "inherit", "inherit"],
      },
    );
    status = result.status;
  } finally {
    restore();
  }
  if (status !== 0) console.warn(`vitest exited ${status}; keeping the runs it completed`);
}
const dumpFile = existingDump ?? dump;

const transcriptFiles: string[] = [];
const walk = (dir: string) => {
  for (const entry of NodeFS.readdirSync(dir, { withFileTypes: true })) {
    const full = NodePath.join(dir, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.name.endsWith(".ndjson")) transcriptFiles.push(NodePath.relative(ROOT, full));
  }
};
walk(FIXTURES);
transcriptFiles.sort();

type Run = { name: string; events: any[]; shellSnapshot: any };
const runs: Run[] = NodeFS.readFileSync(dumpFile, "utf8")
  .split("\n")
  .filter((line) => line.length > 0)
  .map((line) => JSON.parse(line));
// Retried or duplicated scenario names keep their first run; names stay unique keys.
const seen = new Map<string, number>();
const unique: Run[] = [];
for (const run of runs) {
  const count = seen.get(run.name) ?? 0;
  seen.set(run.name, count + 1);
  unique.push(count === 0 ? run : { ...run, name: `${run.name}#${count + 1}` });
}
unique.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

// The fixture directory and driver a provider replay scenario ran: "<fixture>/<driver>".
const DRIVER_FILE: Record<string, string> = {
  acpRegistry: "registry",
  claudeAgent: "claude",
  codex: "codex",
  cursor: "cursor",
  fx: "fx",
  kiro: "kiro",
  muse: "muse",
  opencode: "opencode",
  pi: "pi",
};
const transcriptFor = (name: string): string | null => {
  const [fixtureName, driverName] = name.split("#")[0]!.split("/");
  // "provider_thread_resume/codex:first-runtime" and "x:before-restart/..." name runtime phases.
  const fixture = fixtureName?.split(":")[0];
  const driver = driverName?.split(":")[0];
  if (fixture === undefined || driver === undefined) return null;
  const dir = NodePath.join(FIXTURES, fixture);
  if (!NodeFS.existsSync(dir)) return null;
  const prefix = DRIVER_FILE[driver] ?? driver;
  const match = NodeFS.readdirSync(dir).find(
    (file) => file.endsWith(".ndjson") && (file.startsWith(`${prefix}_`) || file.startsWith(`${driver}_`)),
  );
  return match === undefined ? null : NodePath.relative(ROOT, NodePath.join(dir, match));
};

const out = unique.map((run) => ({
  name: run.name,
  transcript: transcriptFor(run.name),
  events: run.events,
  shellSnapshot: run.shellSnapshot,
}));
const covered = new Set(out.map((run) => run.transcript).filter((file) => file !== null));
const eventTypes = (list: typeof out) => {
  const counts: Record<string, number> = {};
  for (const run of list) for (const stored of run.events) counts[stored.event.type] = (counts[stored.event.type] ?? 0) + 1;
  return Object.fromEntries(Object.entries(counts).sort(([a], [b]) => (a < b ? -1 : 1)));
};
// The committed subset: the smallest runs that together contain every event type, plus the
// smallest run of every provider driver, so each projection writer and adapter is exercised.
const bySize = [...out].sort((a, b) => a.events.length - b.events.length || (a.name < b.name ? -1 : 1));
const chosen = new Set<string>();
const need = new Set(Object.keys(eventTypes(out)));
for (const type of [...need]) {
  if (!need.has(type)) continue;
  const run = bySize.find((candidate) => candidate.events.some((stored: any) => stored.event.type === type));
  if (run === undefined) continue;
  chosen.add(run.name);
  for (const stored of run.events) need.delete(stored.event.type);
}
const driverOf = (name: string) => name.split("#")[0]!.split("/")[1];
for (const driver of new Set(out.map((run) => driverOf(run.name)).filter(Boolean))) {
  const run = bySize.find((candidate) => driverOf(candidate.name) === driver);
  if (run !== undefined) chosen.add(run.name);
}
const subset = out.filter((run) => chosen.has(run.name));
const document = (runsOut: typeof out, scope: string) => ({
  ...header([SCENARIO_SOURCE, `${TESTKIT}/ProviderReplayFixtures.ts`, `${TESTKIT}/ProviderReplayHarness.ts`]),
  notes: [
    "runs are OrchestratorV2 scenarios the TS replay testkit ran (vp test run src/orchestration-v2/testkit), captured at the end of runOrchestratorV2Scenario.",
    "events are OrchestrationV2StoredEvent JSON ({ sequence, commandId, event }) in sequence order, exactly as the real EventSinkV2 stored them; sequences are contiguous from 1 in every run.",
    "shellSnapshot is OrchestratorV2.getShellSnapshot() (ProjectionStoreV2) after the last step, encoded with OrchestrationV2ThreadShellSnapshot's JSON codec.",
    "transcript is the recorded provider transcript a fixture run replayed (null for scenarios that are not one fixture/driver pair). Raw provider frames become DomainEvents through the TS provider adapters (Phase 3); these goldens start at the events.",
    scope,
  ],
  totalRunsCaptured: out.length,
  transcriptFiles,
  transcriptFilesCovered: [...covered].sort(),
  eventTypes: eventTypes(runsOut),
  runs: runsOut,
});
const writeCompact = (relative: string, value: unknown) => {
  const target = NodePath.join(GOLDEN, relative);
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.writeFileSync(target, `${JSON.stringify(value)}\n`);
  return NodeFS.statSync(target).size;
};
const subsetBytes = writeCompact(
  "orchestration/transcript_replay.json",
  document(subset, `This committed file holds ${subset.length} of the ${out.length} captured runs: the smallest runs covering every event type, plus the smallest run of every driver. rust/golden/.generated/transcript_replay_full.json (not committed) holds all of them; regenerate it with node rust/scripts/export-wave2b-transcripts.ts.`),
);
const fullBytes = writeCompact(
  ".generated/transcript_replay_full.json",
  document(out, "Every captured run (local artifact, not committed)."),
);
console.log(
  JSON.stringify({
    vitestStatus: status,
    transcriptFiles: transcriptFiles.length,
    transcriptFilesCovered: covered.size,
    runs: out.length,
    events: out.reduce((sum, run) => sum + run.events.length, 0),
    subsetRuns: subset.length,
    subsetEvents: subset.reduce((sum, run) => sum + run.events.length, 0),
    subsetBytes,
    fullBytes,
  }),
);
