// Wave 2A golden fixtures. Every expected output comes from running the repo's real TS modules:
// the contracts' Schema JSON codecs, the real OrchestratorV2 (through the repo's own
// ProviderReplayHarness test layer), the real EventSinkV2, ProjectionStoreV2 and ProjectStoreV2.
// Run from the repo root:
//   node rust/scripts/export-wave2a-goldens.ts [contracts|shell|reducer|sink]
// Output is byte-stable: the clock is a TestClock and every random id comes from a seeded Random.
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeSqlite from "node:sqlite";

import {
  GOLDEN,
  fromServer,
  repoModule,
  Effect,
  Layer,
  Schema,
  type Json,
  type JsonObject,
  makeHeader,
  wire,
  writeGolden,
  isObject,
  sampleSchema,
  roundTrip,
  wellFormed,
  Arbitrary,
  unionVectors,
  countCases,
} from "./golden-engine.ts";

const header = makeHeader("rust/scripts/export-wave2a-goldens.ts");
const only = process.argv[2];
const wants = (section: string) => only === undefined || only === section;

const V2_SOURCE = "packages/contracts/src/orchestrationV2.ts";
const PROJECT_SOURCE = "packages/contracts/src/orchestrationProject.ts";
const BASE_SOURCE = "packages/contracts/src/baseSchemas.ts";
const ORCHESTRATOR_SOURCE = "apps/server/src/orchestration-v2/Orchestrator.ts";
const EVENT_SINK_SOURCE = "apps/server/src/orchestration-v2/EventSink.ts";
const PROJECTION_STORE_SOURCE = "apps/server/src/orchestration-v2/ProjectionStore.ts";
const PROJECT_STORE_SOURCE = "apps/server/src/orchestration-v2/ProjectStore.ts";
const PROJECT_COMMANDS_SOURCE = "apps/server/src/orchestration-v2/ProjectCommands.ts";
const SHELL_STREAM_SOURCE = "apps/server/src/orchestration-v2/ShellStream.ts";
const WS_SOURCE = "apps/server/src/ws.ts";
const HARNESS_SOURCE = "apps/server/src/orchestration-v2/testkit/ProviderReplayHarness.ts";

const v2 = await repoModule(V2_SOURCE);

// contracts/orchestration_v2_full.json: every tag of the three unions, all typed.

if (wants("contracts")) {
  const project = await repoModule(PROJECT_SOURCE);
  const typed = new Set<unknown>([
    project.OrchestrationProjectShell,
    v2.OrchestrationV2AppThread,
    v2.OrchestrationV2Run,
    v2.OrchestrationV2ProviderTurn,
    v2.OrchestrationV2ConversationMessage,
    v2.OrchestrationV2Checkpoint,
    v2.OrchestrationV2CheckpointFileSummary,
    v2.OrchestrationV2CheckpointFileTotals,
    v2.OrchestrationV2TurnItem,
  ]);
  const allTags = (schema: any, key: string) =>
    (schema.members as any[]).flatMap((member) => {
      const field = member.fields[key];
      return (field.literals ?? [field.literal]) as string[];
    });
  const decodableSamples = (schema: any, seed: number, count: number): Json[] => {
    const codec = Schema.toCodecJson(schema);
    let values: unknown[];
    try {
      values = Effect.runSync(
        Arbitrary.sampleEffect(Arbitrary.schema(schema), { seed, count: count * 8, size: 2 }),
      ) as unknown[];
    } catch {
      return [];
    }
    const out: Json[] = [];
    for (const value of values) {
      try {
        const encoded = wire(Schema.encodeUnknownSync(codec)(value));
        if (!wellFormed(encoded) || !roundTrip(schema, encoded).ok) continue;
        out.push(encoded);
      } catch {
        continue;
      }
      if (out.length === count) break;
    }
    return out;
  };
  const memberTags = (member: any) => {
    const field = member.fields.type;
    return (field.literals ?? [field.literal]) as string[];
  };
  // A tag the seeded sampling missed (a multi-literal member samples random tags, deep optional
  // unions sample poorly) gets one authored sample: a valid member sample retagged, re-verified.
  const extraSamples = (schema: any, seed: number) => {
    const authored: Array<[string, Json]> = [];
    for (const [index, member] of (schema.members as any[]).entries()) {
      const tags = memberTags(member);
      const base = sampleSchema(member, seed + index, tags.length * 2, 3);
      const seen = new Set(base.map((sample) => (isObject(sample) ? sample.type : null)));
      const missing = tags.filter((tag) => !seen.has(tag));
      if (missing.length === 0) continue;
      let pool = base;
      for (let attempt = 1; pool.length === 0 && attempt <= 40; attempt++) {
        pool = sampleSchema(member, seed + 10_000 * attempt + index, 2, 2);
      }
      // Members whose decode adds defaults (OrchestrationV2ProviderThread fills pendingBackgroundTasks,
      // contextUsage, ...) never re-encode to their input; keep such a sample, TS output is the expectation.
      if (pool.length === 0) {
        for (let attempt = 0; pool.length === 0 && attempt < 40; attempt++) {
          pool = decodableSamples(member, seed + 20_000 + attempt * 7 + index, 1).map(
            (sample) => sample,
          );
        }
      }
      for (const tag of missing) {
        const retagged = pool
          .filter(isObject)
          .map((sample) => ({ ...sample, type: tag }))
          .find((candidate) => roundTrip(schema, candidate).ok);
        if (retagged !== undefined) authored.push([`${tag}#authored`, retagged]);
      }
    }
    return authored;
  };
  const build = (schema: any, seed: number) =>
    unionVectors({
      authored: extraSamples(schema, seed),
      source: V2_SOURCE,
      schema,
      tagKey: "type",
      typedTags: allTags(schema, "type"),
      seed,
      perVariant: 2,
      size: 3,
      typed,
    });
  const fixture = {
    ...header([V2_SOURCE, PROJECT_SOURCE, BASE_SOURCE]),
    notes: [
      "Same case format as contracts/orchestration_v2.json (samples compare byte-for-byte; mutations patch samples[base] and compare order-insensitively), but typedTags lists every tag: no known tag may fall back to an opaque object.",
      "passthroughByTag lists, per tag, nested fields whose schema is not ported yet and may stay opaque JSON (re-encoded byte-identically).",
      "samples hold 2 seeded samples per tag (fewer when Arbitrary only finds lone-surrogate strings), plus unknownTag/notAnObject/missingTag rejections.",
      "Regenerate with: node rust/scripts/export-wave2a-goldens.ts contracts",
    ],
    unions: {
      OrchestrationV2TurnItem: build(v2.OrchestrationV2TurnItem, 2200),
      OrchestrationV2Command: build(v2.OrchestrationV2Command, 2300),
      OrchestrationV2DomainEvent: build(v2.OrchestrationV2DomainEvent, 2400),
    },
  };
  for (const [name, union] of Object.entries(fixture.unions)) {
    const sampledTags = new Set(
      union.samples
        .filter((entry) => entry.ok && isObject(entry.input))
        .map((entry) => (entry.input as JsonObject).type),
    );
    const missing = union.tags.filter((tag) => !sampledTags.has(tag));
    if (missing.length > 0) throw new Error(`${name}: no valid sample for ${missing.join(", ")}`);
  }
  console.log(`orchestration_v2_full: ${countCases(fixture)} cases`);
  writeGolden("contracts/orchestration_v2_full.json", fixture);
}

// Shared runtime: the real OrchestratorV2 over an in-memory statev2 database, seeded clock/random.

const NodeCrypto = await fromServer("@effect/platform-node/NodeCrypto");
const SqlClient = await fromServer("effect/sql/SqlClient");
const DateTime = await fromServer("effect/DateTime");
const Random = await fromServer("effect/Random");
const Exit = await fromServer("effect/Exit");
const Option = await fromServer("effect/Option");
const Cause = await fromServer("effect/Cause");
const { TestClock } = await fromServer("effect/testing");

const BASE_MS = Date.UTC(2026, 0, 1, 0, 0, 0);
const iso = (seconds: number) => new Date(BASE_MS + seconds * 1000).toISOString();

const runtime = async () => {
  const SqlitePersistence = await repoModule("apps/server/src/persistence/Sqlite.ts");
  const Orchestrator = await repoModule(ORCHESTRATOR_SOURCE);
  const ProjectionStore = await repoModule(PROJECTION_STORE_SOURCE);
  const ProjectStore = await repoModule(PROJECT_STORE_SOURCE);
  const EventSink = await repoModule(EVENT_SINK_SOURCE);
  const Registry = await repoModule("apps/server/src/orchestration-v2/ProviderAdapterRegistry.ts");
  const Harness = await repoModule(HARNESS_SOURCE);
  const Codex = await repoModule("apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts");
  const instanceId = "codex";
  // Metadata commands never need a provider process; any session open is a fixture bug.
  const adapter = {
    instanceId,
    driver: "codex",
    getCapabilities: () => Effect.succeed(Codex.CodexProviderCapabilitiesV2),
    planSelectionTransition: () => Effect.succeed({ type: "apply_on_next_turn" }),
    openSession: () => Effect.die("fixture: no provider process"),
  };
  const layerFor = () => {
    const db = SqlitePersistence.layerMemory;
    return Layer.mergeAll(
      db,
      ProjectionStore.layer.pipe(Layer.provide(NodeCrypto.layerDigest), Layer.provide(db)),
      ProjectStore.layer.pipe(Layer.provide(db)),
      Harness.layerWithRegistry({ name: "wave2a" }, Registry.layerFromAdapters([adapter]), {
        databaseLayer: db,
        runEffectWorker: false,
      }),
    );
  };
  const run = <A>(body: (services: any) => any): Promise<A> =>
    Effect.runPromise(
      Effect.gen(function* () {
        yield* TestClock.setTime(BASE_MS);
        const services = {
          orchestrator: yield* Orchestrator.OrchestratorV2,
          sink: yield* EventSink.EventSinkV2,
          projections: yield* ProjectionStore.ProjectionStoreV2,
          projects: yield* ProjectStore.ProjectStoreV2,
          sql: yield* SqlClient.SqlClient,
        };
        return yield* body(services);
      }).pipe(
        Effect.provide(layerFor()),
        Effect.provide(TestClock.layer()),
        Random.withSeed(0x2a2a_2a2a),
        Effect.scoped,
      ),
    ) as Promise<A>;
  return { run, instanceId, ProjectionStore, Orchestrator };
};

const decodeCommand = Schema.decodeUnknownSync(v2.OrchestrationV2Command);
const encodeCommand = (command: unknown) =>
  wire(Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2Command))(command));
const decodeEvent = Schema.decodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2DomainEvent));
const encodeEvent = (event: unknown) =>
  wire(Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2DomainEvent))(event));
const encodeProjection = (projection: unknown) =>
  wire(
    Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ThreadProjection))(projection),
  );

const modelSelection = { instanceId: "codex", model: "gpt-5" };
const createThread = (threadId: string, projectId: string, extra: JsonObject = {}) => ({
  type: "thread.create",
  commandId: `cmd:create:${threadId}`,
  threadId,
  projectId,
  title: `Thread ${threadId}`,
  modelSelection,
  runtimeMode: "full-access",
  interactionMode: "default",
  branch: null,
  worktreePath: null,
  createdBy: "user",
  creationSource: "web",
  ...extra,
});
const dispatchMessage = (
  threadId: string,
  n: number,
  dispatchMode: JsonObject,
  extra: JsonObject = {},
) => ({
  type: "message.dispatch",
  commandId: `cmd:message:${threadId}:${n}`,
  threadId,
  messageId: `message:${threadId}:${n}`,
  text: `Message ${n} for ${threadId}`,
  attachments: [],
  createdBy: "user",
  creationSource: "web",
  dispatchMode,
  ...extra,
});

// Provider-side records the orchestrator never writes on its own: authored here, committed through
// the real EventSink, which projects them with the real ProjectionStore.
const providerRecords = (input: {
  threadId: string;
  runId: string;
  ordinal: number;
  at: string;
  runStatus: "running" | "completed" | "failed" | "waiting";
  providerThreadId: string;
  nodeId: string;
  attemptId: string;
}) => {
  const { threadId, runId, ordinal, at, runStatus, providerThreadId, nodeId, attemptId } = input;
  const turnId = `turn:${runId}`;
  const done = runStatus === "completed" || runStatus === "failed";
  const base = { threadId, occurredAt: at };
  const events: JsonObject[] = [
    {
      ...base,
      id: `event:${runId}:provider-thread`,
      type: "provider-thread.updated",
      providerInstanceId: "codex",
      payload: {
        id: providerThreadId,
        driver: "codex",
        providerInstanceId: "codex",
        providerSessionId: null,
        appThreadId: threadId,
        ownerNodeId: null,
        nativeThreadRef: null,
        nativeConversationHeadRef: null,
        status: done ? "idle" : "active",
        firstRunOrdinal: 1,
        lastRunOrdinal: ordinal,
        handoffIds: [],
        forkedFrom: null,
        createdAt: at,
        updatedAt: at,
      },
    },
    {
      ...base,
      id: `event:${runId}:attempt`,
      type: "run-attempt.updated",
      runId,
      payload: {
        id: attemptId,
        runId,
        attemptOrdinal: 1,
        rootNodeId: nodeId,
        providerInstanceId: "codex",
        providerThreadId,
        providerTurnId: turnId,
        reason: "initial",
        status: done ? (runStatus === "failed" ? "failed" : "completed") : "running",
        startedAt: at,
        completedAt: done ? at : null,
      },
    },
    {
      ...base,
      id: `event:${runId}:turn`,
      type: "provider-turn.updated",
      nodeId,
      payload: {
        id: turnId,
        providerThreadId,
        nodeId,
        runAttemptId: attemptId,
        nativeTurnRef: null,
        ordinal,
        status: done ? (runStatus === "failed" ? "failed" : "completed") : "running",
        startedAt: at,
        completedAt: done ? at : null,
        tokenUsage: { usedTokens: 1200 * ordinal, updatedAt: at },
      },
    },
  ];
  return { events, providerThreadId, nodeId, attemptId, turnId };
};

const turnItemBase = (input: {
  id: string;
  threadId: string;
  runId: string;
  nodeId: string;
  providerThreadId: string;
  turnId: string;
  ordinal: number;
  at: string;
  status: string;
}) => ({
  id: input.id,
  threadId: input.threadId,
  runId: input.runId,
  nodeId: input.nodeId,
  providerThreadId: input.providerThreadId,
  providerTurnId: input.turnId,
  nativeItemRef: null,
  parentItemId: null,
  ordinal: input.ordinal,
  status: input.status,
  title: null,
  startedAt: input.at,
  completedAt: input.status === "running" ? null : input.at,
  updatedAt: input.at,
});

// A turn item the fixture authors; required fields it leaves out come from a seeded sample.
const turnItem = (
  type: string,
  seed: number,
  fields: JsonObject | ((sample: JsonObject) => JsonObject),
) => {
  const member = (v2.OrchestrationV2TurnItem.members as any[]).find((candidate) => {
    const field = candidate.fields.type;
    return (field.literals ?? [field.literal]).includes(type);
  });
  const codec = Schema.toCodecJson(v2.OrchestrationV2TurnItem);
  let lastError: unknown;
  for (const sample of sampleSchema(member, seed, 12, 2)) {
    if (!isObject(sample)) continue;
    const required = Object.fromEntries(
      Object.entries(member.fields as Record<string, any>)
        .filter(([key, field]) => !field.ast?.context?.isOptional && key in sample)
        .map(([key]) => [key, sample[key]]),
    );
    const own = typeof fields === "function" ? fields(sample) : fields;
    const candidate = { ...required, ...own, type } as JsonObject;
    try {
      return wire(
        Schema.encodeUnknownSync(codec)(Schema.decodeUnknownSync(codec)(candidate)),
      ) as JsonObject;
    } catch (error) {
      lastError = error;
    }
  }
  throw new Error(`no valid ${type} turn item for seed ${seed}: ${String(lastError)}`);
};

// sqlite tables an event batch writes, read back in primary-key order.
const V2_TABLES = [
  "orchestration_v2_events",
  "orchestration_v2_command_receipts",
  "orchestration_v2_effect_outbox",
  "orchestration_v2_projection_threads",
  "orchestration_v2_projection_runs",
  "orchestration_v2_projection_run_attempts",
  "orchestration_v2_projection_provider_threads",
  "orchestration_v2_projection_provider_turns",
  "orchestration_v2_projection_runtime_requests",
  "orchestration_v2_projection_messages",
  "orchestration_v2_projection_plans",
  "orchestration_v2_projection_turn_items",
  "orchestration_v2_projection_checkpoints",
  "orchestration_v2_turn_item_positions",
  "orchestration_v2_projection_turn_item_counts",
  "orchestration_v2_projection_thread_item_counts",
];

// shell: sqlite/shell_reference.sqlite + orchestration/shell_projection.json

if (wants("shell")) {
  const { run } = await runtime();
  const ShellStream = await repoModule(SHELL_STREAM_SOURCE);
  const tempDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-golden-wave2a-"));
  const dbPath = NodePath.join(tempDir, "shell.sqlite");
  const result = await run<any>((s) =>
    Effect.gen(function* () {
      const step = (seconds: number) => TestClock.setTime(BASE_MS + seconds * 1000);
      const dispatch = (command: unknown) => s.orchestrator.dispatch(decodeCommand(command));
      const write = (events: JsonObject[]) =>
        s.sink.write({ events: events.map((event) => decodeEvent(event)) });
      const ProjectCommands = yield* Effect.promise(() => repoModule(PROJECT_COMMANDS_SOURCE));
      const Result = yield* Effect.promise(() => fromServer("effect/Result"));
      const projectCommand = (command: any) =>
        Effect.gen(function* () {
          const project = Option.getOrUndefined(yield* s.projects.get(command.projectId));
          const planned = ProjectCommands.planProjectCommand({
            command,
            state: { project, workspaceOwner: undefined },
            eventId: `event:project:${command.commandId}`,
            now: yield* DateTime.now,
          });
          if (!Result.isSuccess(planned)) return yield* Effect.die(planned.failure);
          return yield* s.sink.commitProjectCommand({
            commandId: command.commandId,
            projectId: command.projectId,
            commandType: command.type,
            acceptedAt: yield* DateTime.now,
            event: planned.success,
          });
        });
      const projects = [
        ["project-alpha", "Alpha", "/work/alpha"],
        ["project-beta", "Beta", "/work/beta"],
        ["project-gone", "Gone", "/work/gone"],
      ] as const;
      for (const [index, [projectId, title, workspaceRoot]] of projects.entries()) {
        yield* step(index);
        yield* projectCommand({
          type: "project.create",
          commandId: `cmd:project:${projectId}`,
          projectId,
          title,
          workspaceRoot,
          defaultModelSelection: modelSelection,
        });
      }
      yield* step(5);
      yield* projectCommand({
        type: "project.delete",
        commandId: "cmd:project:gone:delete",
        projectId: "project-gone",
      });

      const threads: Array<[string, string]> = [
        ["thread-idle", "project-alpha"],
        ["thread-queued", "project-alpha"],
        ["thread-running", "project-alpha"],
        ["thread-done", "project-beta"],
        ["thread-failed", "project-beta"],
        ["thread-archived", "project-alpha"],
        ["thread-settled", "project-beta"],
        ["thread-snoozed", "project-beta"],
        ["thread-deleted", "project-alpha"],
      ];
      let clock = 10;
      for (const [threadId, projectId] of threads) {
        yield* step((clock += 10));
        yield* dispatch(createThread(threadId, projectId));
      }
      // Every thread but the idle one gets a queued run through the real dispatch path.
      for (const [threadId] of threads.slice(1)) {
        yield* step((clock += 10));
        yield* dispatch(dispatchMessage(threadId, 1, { type: "queue_after_active" }));
      }
      const runOf = (threadId: string) =>
        Effect.map(s.projections.getThreadProjection(threadId), (projection: any) =>
          projection.runs.at(-1),
        );
      // Advance runs past queued with provider-side events.
      const advance = (threadId: string, status: "running" | "completed" | "failed" | "waiting") =>
        Effect.gen(function* () {
          yield* step((clock += 10));
          const runRecord = yield* runOf(threadId);
          const at = iso(clock);
          const records = providerRecords({
            threadId,
            runId: runRecord.id,
            ordinal: runRecord.ordinal,
            at,
            runStatus: status,
            providerThreadId: runRecord.providerThreadId,
            nodeId: runRecord.rootNodeId,
            attemptId: runRecord.activeAttemptId,
          });
          const done = status === "completed" || status === "failed";
          const runPayload = wire(
            Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2Run))(runRecord),
          ) as JsonObject;
          const items: JsonObject[] = [];
          const itemEvent = (item: JsonObject) => ({
            id: `event:${item.id}`,
            type: "turn-item.updated",
            threadId,
            runId: runRecord.id,
            nodeId: records.nodeId,
            occurredAt: at,
            payload: item,
          });
          let itemOrdinal = 0;
          const base = (id: string, itemStatus: string) =>
            turnItemBase({
              id,
              threadId,
              runId: runRecord.id,
              nodeId: records.nodeId,
              providerThreadId: records.providerThreadId,
              turnId: records.turnId,
              ordinal: (itemOrdinal += 1),
              at,
              status: itemStatus,
            });
          items.push(
            itemEvent(
              turnItem("reasoning", 610, {
                ...base(`item:${threadId}:reasoning`, done ? "completed" : "running"),
                text: `Thinking about ${threadId}`,
                streaming: !done,
              }),
            ),
            itemEvent(
              turnItem("assistant_message", 620, {
                ...base(`item:${threadId}:assistant`, done ? "completed" : "running"),
                messageId: `message:${threadId}:assistant`,
                text: `Answer for ${threadId}`,
                streaming: !done,
              }),
            ),
          );
          if (status === "failed") {
            items.push(
              itemEvent(
                turnItem("error", 630, (sample) => ({
                  ...base(`item:${threadId}:error`, "failed"),
                  failure: {
                    ...(sample.failure as JsonObject),
                    message: "The provider process exited",
                  },
                })),
              ),
            );
          }
          const runEvent = {
            id: `event:${runRecord.id}:${status}`,
            type: "run.updated",
            threadId,
            runId: runRecord.id,
            occurredAt: at,
            payload: {
              ...runPayload,
              status,
              providerThreadId: records.providerThreadId,
              rootNodeId: records.nodeId,
              activeAttemptId: records.attemptId,
              startedAt: at,
              completedAt: done ? at : null,
            },
          };
          yield* write([...records.events, runEvent, ...items]);
          return { runRecord, records, at };
        });
      yield* advance("thread-running", "waiting").pipe(
        Effect.flatMap(({ records, at }) =>
          write([
            {
              id: "event:thread-running:request",
              type: "runtime-request.updated",
              threadId: "thread-running",
              nodeId: records.nodeId,
              occurredAt: at,
              payload: {
                id: "request:thread-running:approval",
                nodeId: records.nodeId,
                providerTurnId: records.turnId,
                nativeRequestRef: null,
                kind: "command",
                status: "pending",
                responseCapability: { type: "live", providerSessionId: "session:thread-running" },
                createdAt: at,
                resolvedAt: null,
              },
            },
          ]),
        ),
      );
      const doneRun = yield* advance("thread-done", "completed");
      yield* write([
        {
          id: "event:thread-done:checkpoint",
          type: "checkpoint.captured",
          threadId: "thread-done",
          runId: doneRun.runRecord.id,
          occurredAt: doneRun.at,
          payload: {
            id: "checkpoint:thread-done:1",
            threadId: "thread-done",
            scopeId: "scope:thread-done",
            runId: doneRun.runRecord.id,
            nodeId: doneRun.records.nodeId,
            parentCheckpointId: null,
            ordinalWithinScope: 1,
            appRunOrdinal: doneRun.runRecord.ordinal,
            ref: "refs/t3/checkpoints/thread-done/1",
            status: "ready",
            files: [{ path: "src/index.ts", kind: "modified", additions: 3, deletions: 1 }],
            capturedAt: doneRun.at,
          },
        },
      ]);
      yield* write([
        {
          id: "event:thread-done:plan",
          type: "plan.updated",
          threadId: "thread-done",
          runId: doneRun.runRecord.id,
          occurredAt: doneRun.at,
          payload: {
            id: "plan:thread-done:1",
            threadId: "thread-done",
            runId: doneRun.runRecord.id,
            nodeId: doneRun.records.nodeId,
            status: "active",
            kind: "proposed_plan",
            markdown: "1. Port the shell\n2. Ship it",
          },
        },
      ]);
      yield* advance("thread-failed", "failed");
      for (const threadId of [
        "thread-archived",
        "thread-settled",
        "thread-snoozed",
        "thread-deleted",
      ]) {
        yield* advance(threadId, "completed");
      }
      yield* step((clock += 10));
      yield* dispatch({
        type: "thread.archive",
        commandId: "cmd:archive",
        threadId: "thread-archived",
      });
      yield* step((clock += 10));
      yield* dispatch({
        type: "thread.settle",
        commandId: "cmd:settle",
        threadId: "thread-settled",
      });
      yield* step((clock += 10));
      yield* dispatch({
        type: "thread.snooze",
        commandId: "cmd:snooze",
        threadId: "thread-snoozed",
        snoozedUntil: iso(clock + 86_400),
      });
      yield* step((clock += 10));
      yield* dispatch({
        type: "thread.delete",
        commandId: "cmd:delete",
        threadId: "thread-deleted",
      });

      const shellSnapshot = yield* s.projections.getShellSnapshot();
      const archivedThreads = yield* s.projections.getShellSnapshot({ location: "archive" });
      const listShells = yield* s.projects.listShells();
      // OrchestrationEventStore.latestApplicationSequence.
      const latestSequence = Effect.map(
        s.sql`SELECT MAX(sequence) AS sequence FROM orchestration_events WHERE aggregate_kind = 'project' OR (application_event_version = 2 AND aggregate_kind = 'thread')`,
        (rows: any[]) => rows[0]?.sequence ?? 0,
      );
      const latest = yield* latestSequence;
      const subscriber = yield* ShellStream.loadSubscriberShellSnapshot({
        sql: s.sql,
        listShellIndex: s.projections.listActiveShellIndex(),
        readThreads: (threadIds: any) =>
          s.projections.readShellSnapshot({
            location: "active",
            ...(threadIds === undefined ? {} : { threadIds }),
          }),
        listProjects: s.projects.listShells(),
        latestSequence,
        options: { omitIdleSubagents: false, omitOlderSettled: false },
      });
      const trimmed = yield* ShellStream.loadSubscriberShellSnapshot({
        sql: s.sql,
        listShellIndex: s.projections.listActiveShellIndex(),
        readThreads: (threadIds: any) =>
          s.projections.readShellSnapshot({
            location: "active",
            ...(threadIds === undefined ? {} : { threadIds }),
          }),
        listProjects: s.projects.listShells(),
        latestSequence,
        options: { omitIdleSubagents: true, omitOlderSettled: true },
      });
      yield* s.sql.unsafe(`VACUUM INTO '${dbPath.replaceAll("'", "''")}'`);
      return {
        shellSnapshot,
        archivedThreads,
        listShells,
        latest,
        subscriber: subscriber.snapshot,
        trimmed: trimmed.snapshot,
      };
    }),
  );
  const projectShells = (result.listShells as any[]).map((shell) => ({
    ...shell,
    repositoryIdentity: null,
  }));
  const encode = (schema: unknown, value: unknown) =>
    wire(Schema.encodeUnknownSync(Schema.toCodecJson(schema))(value));
  const activeSnapshot = { ...result.subscriber, projects: projectShells };
  const target = NodePath.join(GOLDEN, "orchestration/shell_reference.sqlite");
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.rmSync(target, { force: true });
  NodeFS.copyFileSync(dbPath, target);
  NodeFS.rmSync(tempDir, { recursive: true, force: true });
  console.log("wrote rust/golden/orchestration/shell_reference.sqlite");

  const db = new NodeSqlite.DatabaseSync(target, { readOnly: true });
  const counts = Object.fromEntries(
    V2_TABLES.map((table) => [
      table,
      (db.prepare(`SELECT COUNT(*) AS n FROM ${table}`).get() as any).n,
    ]),
  );
  db.close();
  writeGolden("orchestration/shell_projection.json", {
    ...header([
      PROJECTION_STORE_SOURCE,
      PROJECT_STORE_SOURCE,
      SHELL_STREAM_SOURCE,
      WS_SOURCE,
      V2_SOURCE,
      EVENT_SINK_SOURCE,
    ]),
    notes: [
      "database is a VACUUM INTO copy of an in-memory statev2 database that the real OrchestratorV2 (thread.create, message.dispatch, archive, settle, snooze, delete), EventSinkV2 (provider threads, run attempts, provider turns, turn items, runtime requests, checkpoints) and ProjectStoreV2 (3 projects, 1 deleted) wrote. Copy it before opening read-write.",
      "tableCounts are row counts per V2 table, a quick check that the seed reached every table the shell reads.",
      "getShellSnapshot is ProjectionStore.getShellSnapshot() (live and archived threads, encoded with OrchestrationV2ThreadShellSnapshot's JSON codec). getShellSnapshotArchive is getShellSnapshot({ location: 'archive' }).",
      "latestApplicationSequence is OrchestrationEventStore.latestApplicationSequence (MAX(sequence) over project events and V2 thread events), the snapshotSequence ws.ts reports.",
      "rpc.getArchivedShellSnapshot is the exact success value of ws.ts orchestration.getArchivedShellSnapshot for this database (OrchestrationV2ArchivedShellSnapshot JSON codec), with ProjectEnrichmentService cold: repositoryIdentity null for every project.",
      "rpc.subscribeShellFirst is the first item orchestration.subscribeShell({}) streams (OrchestrationV2ShellStreamItem JSON codec), built by the real ShellStream.loadSubscriberShellSnapshot (no trims); requestCompletionMarker: true adds { kind: 'synchronized' } right after it. ShellStream.shellStreamItemsFromInitialSnapshot omits resolvedRepositoryIdentityRoots when it is empty.",
      "rpc.subscribeShellTrimmedFirst is the same first item for subscribeShell({ omitIdleSubagents: true, omitOlderSettled: true }): idle subagent children dropped, settled threads older than the 25 newest counted per project in snapshot.olderSettled.",
      "Regenerate with: node rust/scripts/export-wave2a-goldens.ts shell",
    ],
    database: "orchestration/shell_reference.sqlite",
    tableCounts: counts,
    latestApplicationSequence: result.latest,
    getShellSnapshot: encode(v2.OrchestrationV2ThreadShellSnapshot, result.shellSnapshot),
    getShellSnapshotArchive: encode(v2.OrchestrationV2ThreadShellSnapshot, result.archivedThreads),
    rpc: {
      getArchivedShellSnapshot: encode(v2.OrchestrationV2ArchivedShellSnapshot, {
        schemaVersion: result.archivedThreads.schemaVersion,
        snapshotSequence: result.latest,
        projects: projectShells,
        threads: result.archivedThreads.archivedThreads,
      }),
      subscribeShellFirst: encode(
        v2.OrchestrationV2ShellStreamItem,
        ShellStream.shellStreamItemsFromInitialSnapshot({
          snapshot: activeSnapshot,
          resolvedRepositoryIdentityRoots: [],
        })[0],
      ),
      subscribeShellTrimmedFirst: encode(
        v2.OrchestrationV2ShellStreamItem,
        ShellStream.shellStreamItemsFromInitialSnapshot({
          snapshot: { ...result.trimmed, projects: projectShells },
          resolvedRepositoryIdentityRoots: [],
        })[0],
      ),
    },
  });
}

// Shared readers for the reducer and sink sections.

const errorView = (error: any): JsonObject => {
  const view: JsonObject = {
    tag: String(error?._tag ?? "Defect"),
    message: String(error?.message ?? error),
  };
  for (const key of ["commandId", "commandType", "threadId", "projectId", "detail"]) {
    if (typeof error?.[key] === "string") view[key] = error[key];
  }
  const cause = error?.cause;
  if (cause && typeof cause === "object" && typeof cause._tag === "string") {
    view.cause = { tag: cause._tag, message: String(cause.message ?? "") };
  }
  return view;
};

const outboxView = (row: any): JsonObject => ({
  id: row.effect_id,
  commandId: row.command_id,
  threadId: row.thread_id,
  type: row.effect_type,
  request: JSON.parse(row.payload_json),
  availableAt: row.available_at,
});

// reducer: orchestration/reducer_cases.json

if (wants("reducer")) {
  const { run } = await runtime();
  const ProjectCommands = await repoModule(PROJECT_COMMANDS_SOURCE);
  const Result = await fromServer("effect/Result");
  type Step = { name: string; at: number; command: JsonObject };
  const T = "thread-life";
  const W = "thread-work";
  const D = "thread-defer";
  const steps: Step[] = [
    { name: "thread.create", at: 10, command: createThread(T, "project-alpha") },
    {
      name: "thread.create duplicate",
      at: 11,
      command: { ...createThread(T, "project-alpha"), commandId: "cmd:create:again" },
    },
    {
      name: "thread.create with tool overrides",
      at: 12,
      command: createThread(W, "project-alpha", {
        title: "Work thread",
        branch: "feature/port",
        worktreePath: "/work/alpha/.t3/port",
      }),
    },
    {
      name: "thread.metadata.update title",
      at: 20,
      command: {
        type: "thread.metadata.update",
        commandId: "cmd:meta:title",
        threadId: T,
        title: "Renamed thread",
      },
    },
    {
      name: "thread.runtime-mode.set",
      at: 21,
      command: {
        type: "thread.runtime-mode.set",
        commandId: "cmd:runtime",
        threadId: T,
        runtimeMode: "approval-required",
      },
    },
    {
      name: "thread.interaction-mode.set",
      at: 22,
      command: {
        type: "thread.interaction-mode.set",
        commandId: "cmd:interaction",
        threadId: T,
        interactionMode: "plan",
      },
    },
    {
      name: "thread.pin",
      at: 23,
      command: { type: "thread.pin", commandId: "cmd:pin", threadId: T },
    },
    {
      name: "thread.unpin",
      at: 24,
      command: { type: "thread.unpin", commandId: "cmd:unpin", threadId: T },
    },
    {
      name: "thread.tag.set",
      at: 25,
      command: {
        type: "thread.tag.set",
        commandId: "cmd:tags",
        threadId: T,
        tag: "rust",
        tagged: true,
      },
    },
    {
      name: "thread.tag.set untag",
      at: 25.5,
      command: {
        type: "thread.tag.set",
        commandId: "cmd:untag",
        threadId: T,
        tag: "rust",
        tagged: false,
      },
    },
    {
      name: "thread.visit",
      at: 26,
      command: {
        type: "thread.visit",
        commandId: "cmd:visit",
        threadId: T,
        visitedAt: iso(26),
        opened: true,
      },
    },
    {
      name: "thread.mark-unread",
      at: 27,
      command: { type: "thread.mark-unread", commandId: "cmd:unread", threadId: T },
    },
    {
      name: "thread.settle",
      at: 30,
      command: { type: "thread.settle", commandId: "cmd:settle", threadId: T },
    },
    {
      name: "thread.settle again",
      at: 31,
      command: { type: "thread.settle", commandId: "cmd:settle:again", threadId: T },
    },
    {
      name: "thread.unsettle",
      at: 32,
      command: { type: "thread.unsettle", commandId: "cmd:unsettle", threadId: T, reason: "user" },
    },
    {
      name: "thread.snooze",
      at: 33,
      command: {
        type: "thread.snooze",
        commandId: "cmd:snooze",
        threadId: T,
        snoozedUntil: iso(86_400),
      },
    },
    {
      name: "thread.unsnooze",
      at: 34,
      command: { type: "thread.unsnooze", commandId: "cmd:unsnooze", threadId: T, reason: "user" },
    },
    {
      name: "thread.auto-settle.set off",
      at: 35,
      command: {
        type: "thread.auto-settle.set",
        commandId: "cmd:autosettle",
        threadId: T,
        enabled: false,
      },
    },
    {
      name: "message.dispatch queue on idle thread",
      at: 40,
      command: dispatchMessage(W, 1, { type: "queue_after_active" }),
    },
    {
      name: "message.dispatch queue behind active run",
      at: 41,
      command: dispatchMessage(W, 2, { type: "queue_after_active" }),
    },
    {
      name: "message.dispatch defer_start",
      at: 42,
      command: dispatchMessage(W, 3, { type: "defer_start" }),
    },
    {
      name: "queued-run.cancel",
      at: 43,
      command: {
        type: "queued-run.cancel",
        commandId: "cmd:queued-cancel",
        threadId: W,
        runId: `run:thread:${W}:ordinal:2`,
      },
    },
    {
      name: "run.interrupt starting run",
      at: 44,
      command: {
        type: "run.interrupt",
        commandId: "cmd:interrupt",
        threadId: W,
        runId: `run:thread:${W}:ordinal:1`,
      },
    },
    {
      name: "thread.archive",
      at: 50,
      command: { type: "thread.archive", commandId: "cmd:archive", threadId: T },
    },
    {
      name: "thread.archive again",
      at: 51,
      command: { type: "thread.archive", commandId: "cmd:archive:again", threadId: T },
    },
    {
      name: "thread.unarchive",
      at: 52,
      command: { type: "thread.unarchive", commandId: "cmd:unarchive", threadId: T },
    },
    {
      name: "thread.delete",
      at: 60,
      command: { type: "thread.delete", commandId: "cmd:delete", threadId: T },
    },
    {
      name: "thread.archive deleted thread",
      at: 61,
      command: { type: "thread.archive", commandId: "cmd:archive:deleted", threadId: T },
    },
    {
      name: "thread.settle missing thread",
      at: 62,
      command: {
        type: "thread.settle",
        commandId: "cmd:settle:missing",
        threadId: "thread-missing",
      },
    },
    {
      name: "thread.unarchive missing thread",
      at: 63,
      command: {
        type: "thread.unarchive",
        commandId: "cmd:unarchive:missing",
        threadId: "thread-missing",
      },
    },
    { name: "thread.create defer target", at: 64, command: createThread(D, "project-alpha") },
    {
      name: "message.dispatch defer_start on idle thread",
      at: 65,
      command: dispatchMessage(D, 1, { type: "defer_start" }),
    },
    {
      name: "thread.snooze wake time in the past",
      at: 66,
      command: {
        type: "thread.snooze",
        commandId: "cmd:snooze:past",
        threadId: D,
        snoozedUntil: iso(1),
      },
    },
  ];
  const recorded = await run<any[]>((s) =>
    Effect.gen(function* () {
      const cases: JsonObject[] = [];
      for (const step of steps) {
        yield* TestClock.setTime(BASE_MS + step.at * 1000);
        const threadId = step.command.threadId as string;
        const before = yield* Effect.exit(s.projections.getThreadProjection(threadId));
        const exit = yield* Effect.exit(s.orchestrator.dispatch(decodeCommand(step.command)));
        const commandId = step.command.commandId as string;
        const outbox =
          yield* s.sql`SELECT * FROM orchestration_v2_effect_outbox WHERE command_id = ${commandId} ORDER BY rowid`;
        const [receipt] =
          yield* s.sql`SELECT * FROM orchestration_command_receipts WHERE command_id = ${commandId}`;
        let expected: JsonObject;
        if (Exit.isSuccess(exit)) {
          const events = (exit.value.storedEvents as any[]).map((stored) =>
            encodeEvent(stored.event),
          );
          expected = {
            ok: {
              events,
              effects: outbox.map(outboxView),
              receiptStatus: receipt?.status ?? null,
            },
          };
        } else {
          const failure = Cause.findErrorOption(exit.cause);
          if (failure._tag !== "Some") {
            console.warn(
              `reducer: ${step.name} died: ${String(Cause.pretty(exit.cause)).slice(0, 300)}`,
            );
            continue;
          }
          expected = {
            error: {
              ...errorView(failure.value),
              receiptStatus: receipt?.status ?? null,
              receiptError: receipt?.error ?? null,
            },
          };
        }
        cases.push({
          name: step.name,
          state: {
            thread: Exit.isSuccess(before) ? encodeProjection(before.value) : null,
          },
          command: encodeCommand(decodeCommand(step.command)),
          context: {
            now: iso(step.at),
            eventIds: Exit.isSuccess(exit)
              ? (exit.value.storedEvents as any[]).map((stored) => stored.event.id)
              : [],
            effectIds: outbox.map((row: any) => row.effect_id),
          },
          expected,
        });
      }
      return cases;
    }),
  );

  // project.*: ProjectCommands.planProjectCommand is already a pure function of (command, state).
  const projectRow = (overrides: JsonObject = {}) => ({
    projectId: "project-alpha",
    title: "Alpha",
    workspaceRoot: "/work/alpha",
    defaultModelSelection: modelSelection,
    defaultThreadEnvMode: null,
    scripts: [],
    trackedFolders: [],
    autoPull: false,
    faviconPath: null,
    projectIcon: null,
    pinnedAt: null,
    archivedAt: null,
    createdAt: iso(0),
    updatedAt: iso(0),
    deletedAt: null,
    ...overrides,
  });
  const projectSteps: Array<[string, JsonObject, JsonObject]> = [
    [
      "project.create",
      {
        type: "project.create",
        commandId: "cmd:p:create",
        projectId: "project-alpha",
        title: "Alpha",
        workspaceRoot: "/work/alpha",
      },
      { project: null, workspaceOwner: null },
    ],
    [
      "project.create with model and scripts",
      {
        type: "project.create",
        commandId: "cmd:p:create2",
        projectId: "project-beta",
        title: "  Beta  ",
        workspaceRoot: "/work/beta",
        defaultModelSelection: modelSelection,
        scripts: [
          {
            id: "test",
            name: "Test",
            command: "vp test",
            icon: "test",
            runOnWorktreeCreate: false,
          },
        ],
      },
      { project: null, workspaceOwner: null },
    ],
    [
      "project.create existing",
      {
        type: "project.create",
        commandId: "cmd:p:dup",
        projectId: "project-alpha",
        title: "Alpha",
        workspaceRoot: "/work/alpha",
      },
      { project: projectRow(), workspaceOwner: projectRow() },
    ],
    [
      "project.create workspace conflict",
      {
        type: "project.create",
        commandId: "cmd:p:conflict",
        projectId: "project-gamma",
        title: "Gamma",
        workspaceRoot: "/work/alpha",
      },
      { project: null, workspaceOwner: projectRow() },
    ],
    [
      "project.create blank title",
      {
        type: "project.create",
        commandId: "cmd:p:blank",
        projectId: "project-gamma",
        title: "   ",
        workspaceRoot: "/work/gamma",
      },
      { project: null, workspaceOwner: null },
    ],
    [
      "project.meta.update title",
      {
        type: "project.meta.update",
        commandId: "cmd:p:meta",
        projectId: "project-alpha",
        title: "Alpha 2",
      },
      { project: projectRow(), workspaceOwner: null },
    ],
    [
      "project.meta.update pin and archive",
      {
        type: "project.meta.update",
        commandId: "cmd:p:pin",
        projectId: "project-alpha",
        pinned: true,
        archived: true,
      },
      { project: projectRow(), workspaceOwner: null },
    ],
    [
      "project.meta.update missing",
      {
        type: "project.meta.update",
        commandId: "cmd:p:missing",
        projectId: "project-none",
        title: "X",
      },
      { project: null, workspaceOwner: null },
    ],
    [
      "project.meta.update deleted",
      {
        type: "project.meta.update",
        commandId: "cmd:p:deleted",
        projectId: "project-alpha",
        title: "X",
      },
      { project: projectRow({ deletedAt: iso(5) }), workspaceOwner: null },
    ],
    [
      "project.delete",
      { type: "project.delete", commandId: "cmd:p:delete", projectId: "project-alpha" },
      { project: projectRow(), workspaceOwner: null },
    ],
    [
      "project.delete missing",
      { type: "project.delete", commandId: "cmd:p:delete-missing", projectId: "project-none" },
      { project: null, workspaceOwner: null },
    ],
  ];
  const projectCases = projectSteps.map(([name, command, state], index) => {
    const at = 100 + index;
    const planned = ProjectCommands.planProjectCommand({
      command,
      state: {
        project: state.project ?? undefined,
        workspaceOwner: state.workspaceOwner ?? undefined,
      },
      eventId: `event:project:${command.commandId}`,
      now: DateTime.makeUnsafe(iso(at)),
    });
    return {
      name,
      state,
      command,
      context: { now: iso(at), eventIds: [`event:project:${command.commandId}`], effectIds: [] },
      expected: Result.isSuccess(planned)
        ? { ok: { event: wire(planned.success) } }
        : { error: errorView(planned.failure) },
    };
  });
  writeGolden("orchestration/reducer_cases.json", {
    ...header([
      ORCHESTRATOR_SOURCE,
      PROJECT_COMMANDS_SOURCE,
      EVENT_SINK_SOURCE,
      PROJECTION_STORE_SOURCE,
      V2_SOURCE,
      HARNESS_SOURCE,
    ]),
    notes: [
      "TS has no standalone reducer: OrchestratorV2.dispatch reads the projection, plans events and effects, and commits them. threadCases ran that real dispatch (ProviderReplayHarness layer, in-memory statev2, TestClock, seeded Random, a Codex adapter that never opens a session, EffectWorker off) as one ordered lifecycle over two threads.",
      "Each thread case: state.thread is getThreadProjection(command.threadId) right before the command (OrchestrationV2ThreadProjection JSON codec), or null when the thread does not exist. expected.ok.events are the events the command committed (OrchestrationV2DomainEvent JSON codec, commit order); expected.ok.effects are the outbox rows it enqueued (request is the stored payload_json). expected.error is the typed failure (tag, message, and its cause's tag when it has one). receiptStatus / receiptError are the orchestration_command_receipts row's status and error after the command (null: no row).",
      "context.eventIds / context.effectIds are the ids TS allocated (seeded Random), in commit order. A port takes ids from its allocator, so tests feed these in rather than reproducing the PRNG.",
      "projectCases ran the real pure ProjectCommands.planProjectCommand. state.project / workspaceOwner are ProjectRow values (null: undefined). expected.ok.event is the planned UnsequencedProjectEvent.",
      "Regenerate with: node rust/scripts/export-wave2a-goldens.ts reducer",
    ],
    threadCases: recorded,
    projectCases,
  });
}

// sink: orchestration/event_sink_cases.json

if (wants("sink")) {
  const { run } = await runtime();
  // Tables a commit touches. FTS shadow tables follow from triggers, so they are left out.
  const SINK_TABLES: Array<[string, string]> = [
    ["orchestration_events", "sequence"],
    ["orchestration_command_receipts", "command_id"],
    ["orchestration_v2_effect_outbox", "effect_id"],
    ["orchestration_v2_projection_threads", "thread_id"],
    ["orchestration_v2_projection_runs", "run_id"],
    ["orchestration_v2_projection_messages", "message_id"],
    ["orchestration_v2_projection_turn_items", "turn_item_id"],
    ["orchestration_v2_turn_item_positions", "thread_id, turn_item_id"],
    ["orchestration_v2_projection_turn_item_counts", "thread_id, run_key"],
    ["orchestration_v2_projection_thread_item_counts", "thread_id"],
    ["orchestration_v2_projection_metadata", "projection_name"],
  ];
  const at = (seconds: number) => iso(1000 + seconds);
  const thread = (threadId: string, seconds: number, extra: JsonObject = {}) => ({
    createdBy: "user",
    creationSource: "web",
    id: threadId,
    projectId: "project-alpha",
    title: `Sink ${threadId}`,
    providerInstanceId: "codex",
    modelSelection,
    runtimeMode: "full-access",
    interactionMode: "default",
    branch: null,
    worktreePath: null,
    pullRequests: [],
    activeProviderThreadId: null,
    lineage: { parentThreadId: null, relationshipToParent: null, rootThreadId: threadId },
    forkedFrom: null,
    createdAt: at(seconds),
    updatedAt: at(seconds),
    archivedAt: null,
    settledOverride: null,
    settledAt: null,
    snoozedUntil: null,
    snoozedAt: null,
    lastVisitedAt: null,
    deletedAt: null,
    ...extra,
  });
  const created = (threadId: string, seconds: number) => ({
    id: `event:sink:${threadId}:created`,
    type: "thread.created",
    threadId,
    providerInstanceId: "codex",
    occurredAt: at(seconds),
    payload: thread(threadId, seconds),
  });
  const runFor = (threadId: string, seconds: number, status = "queued") => ({
    id: `run:${threadId}:1`,
    threadId,
    ordinal: 1,
    providerInstanceId: "codex",
    modelSelection,
    providerThreadId: null,
    userMessageId: `message:${threadId}:1`,
    rootNodeId: null,
    activeAttemptId: null,
    status,
    queuePosition: 1,
    requestedAt: at(seconds),
    startedAt: null,
    completedAt: null,
    checkpointId: null,
    contextHandoffId: null,
  });
  const runCreated = (threadId: string, seconds: number) => ({
    id: `event:sink:${threadId}:run`,
    type: "run.created",
    threadId,
    runId: `run:${threadId}:1`,
    providerInstanceId: "codex",
    occurredAt: at(seconds),
    payload: runFor(threadId, seconds),
  });
  const message = (threadId: string, seconds: number) => ({
    id: `event:sink:${threadId}:message`,
    type: "message.updated",
    threadId,
    runId: `run:${threadId}:1`,
    occurredAt: at(seconds),
    payload: {
      id: `message:${threadId}:1`,
      threadId,
      runId: `run:${threadId}:1`,
      nodeId: null,
      role: "user",
      text: `Hello from ${threadId}`,
      attachments: [],
      streaming: false,
      createdBy: "user",
      creationSource: "web",
      createdAt: at(seconds),
      updatedAt: at(seconds),
    },
  });
  const userItem = (threadId: string, seconds: number) => ({
    id: `event:sink:${threadId}:item`,
    type: "turn-item.updated",
    threadId,
    runId: `run:${threadId}:1`,
    occurredAt: at(seconds),
    payload: turnItem("user_message", 640, (sample) => ({
      id: `item:${threadId}:user`,
      threadId,
      runId: `run:${threadId}:1`,
      nodeId: null,
      providerThreadId: null,
      providerTurnId: null,
      nativeItemRef: null,
      parentItemId: null,
      ordinal: 1,
      status: "completed",
      title: null,
      startedAt: at(seconds),
      completedAt: at(seconds),
      updatedAt: at(seconds),
      createdBy: "user",
      creationSource: "web",
      messageId: `message:${threadId}:1`,
      inputIntent: sample.inputIntent,
      text: `Hello from ${threadId}`,
      attachments: [],
    })),
  });
  const archived = (threadId: string, seconds: number, createdAt: number) => ({
    id: `event:sink:${threadId}:archived:${seconds}`,
    type: "thread.archived",
    threadId,
    providerInstanceId: "codex",
    occurredAt: at(seconds),
    payload: thread(threadId, createdAt, { archivedAt: at(seconds), updatedAt: at(seconds) }),
  });
  const effect = (threadId: string, commandId: string, request: JsonObject, id: string) => ({
    id,
    commandId,
    threadId,
    request,
  });
  type Step =
    | { op: "commitCommand"; input: JsonObject }
    | { op: "commitRejectedCommand"; input: JsonObject }
    | { op: "write"; input: JsonObject };
  const commit = (
    commandId: string,
    threadId: string,
    commandType: string,
    seconds: number,
    events: JsonObject[],
    effects: JsonObject[] = [],
  ): Step => ({
    op: "commitCommand",
    input: { commandId, threadId, commandType, acceptedAt: at(seconds), events, effects },
  });
  const cases: Array<{ name: string; description: string; steps: Step[] }> = [
    {
      name: "commit thread.created",
      description:
        "One command, one event: the event row, an accepted receipt, the thread projection.",
      steps: [commit("cmd:sink:create", "sink-a", "thread.create", 1, [created("sink-a", 1)])],
    },
    {
      name: "commit run with message, item and effect",
      description:
        "A multi-event command commits events, run/message/turn-item projections and its outbox effect together.",
      steps: [
        commit("cmd:sink:create", "sink-b", "thread.create", 1, [created("sink-b", 1)]),
        commit(
          "cmd:sink:dispatch",
          "sink-b",
          "message.dispatch",
          2,
          [runCreated("sink-b", 2), message("sink-b", 2), userItem("sink-b", 2)],
          [
            effect(
              "sink-b",
              "cmd:sink:dispatch",
              { type: "provider-turn.start", runId: "run:sink-b:1" },
              "effect:sink-b:start",
            ),
          ],
        ),
      ],
    },
    {
      name: "duplicate command id replays the receipt",
      description:
        "Committing the same command id again returns the stored receipt with committed: false and writes nothing.",
      steps: [
        commit("cmd:sink:create", "sink-c", "thread.create", 1, [created("sink-c", 1)]),
        commit("cmd:sink:create", "sink-c", "thread.create", 3, [
          { ...created("sink-c", 3), id: "event:sink:sink-c:created:again" },
        ]),
      ],
    },
    {
      name: "command id reused for another thread",
      description: "A command id already accepted for one thread cannot commit for another.",
      steps: [
        commit("cmd:sink:shared", "sink-d", "thread.create", 1, [created("sink-d", 1)]),
        commit("cmd:sink:shared", "sink-e", "thread.create", 2, [created("sink-e", 2)]),
      ],
    },
    {
      name: "rejected command receipt and replay",
      description:
        "commitRejectedCommand stores a rejected receipt; a later commitCommand with that id replays the rejection.",
      steps: [
        {
          op: "commitRejectedCommand",
          input: {
            commandId: "cmd:sink:rejected",
            threadId: "sink-f",
            commandType: "thread.archive",
            rejectedAt: at(1),
            error: "Thread sink-f does not exist.",
          },
        },
        commit("cmd:sink:rejected", "sink-f", "thread.archive", 2, [created("sink-f", 2)]),
      ],
    },
    {
      name: "archive after create",
      description:
        "A second command on the same thread advances stream_version and rewrites the thread row.",
      steps: [
        commit("cmd:sink:create", "sink-g", "thread.create", 1, [created("sink-g", 1)]),
        commit(
          "cmd:sink:archive",
          "sink-g",
          "thread.archive",
          4,
          [archived("sink-g", 4, 1)],
          [
            effect(
              "sink-g",
              "cmd:sink:archive",
              { type: "terminal.cleanup" },
              "effect:sink-g:terminal",
            ),
          ],
        ),
      ],
    },
    {
      name: "rollback on duplicate event id",
      description:
        "The second event reuses the first event's id, so the insert fails mid-batch and nothing from the command persists: no event, receipt, projection row or outbox row.",
      steps: [
        commit("cmd:sink:create", "sink-h", "thread.create", 1, [created("sink-h", 1)]),
        commit(
          "cmd:sink:dispatch",
          "sink-h",
          "message.dispatch",
          2,
          [runCreated("sink-h", 2), { ...message("sink-h", 2), id: "event:sink:sink-h:run" }],
          [
            effect(
              "sink-h",
              "cmd:sink:dispatch",
              { type: "provider-turn.start", runId: "run:sink-h:1" },
              "effect:sink-h:start",
            ),
          ],
        ),
      ],
    },
    {
      name: "write without a command",
      description: "EventSink.write commits provider-side events with no receipt.",
      steps: [
        commit("cmd:sink:create", "sink-i", "thread.create", 1, [created("sink-i", 1)]),
        { op: "write", input: { events: [runCreated("sink-i", 2), message("sink-i", 2)] } },
      ],
    },
  ];
  const effectRequestCodec = Schema.toCodecJson(
    (await repoModule("apps/server/src/orchestration-v2/EffectOutbox.ts"))
      .OrchestrationEffectRequestV2,
  );
  const recorded: JsonObject[] = [];
  for (const sinkCase of cases) {
    const result = await run<JsonObject>((s) =>
      Effect.gen(function* () {
        const outcomes: JsonObject[] = [];
        for (const step of sinkCase.steps) {
          const input = step.input as any;
          let exit: any;
          if (step.op === "commitCommand") {
            exit = yield* Effect.exit(
              s.sink.commitCommand({
                commandId: input.commandId,
                threadId: input.threadId,
                commandType: input.commandType,
                acceptedAt: DateTime.makeUnsafe(input.acceptedAt),
                events: input.events.map((event: unknown) => decodeEvent(event)),
                effects: input.effects.map((entry: any) => ({
                  ...entry,
                  request: Schema.decodeUnknownSync(effectRequestCodec)(entry.request),
                })),
              }),
            );
          } else if (step.op === "commitRejectedCommand") {
            exit = yield* Effect.exit(
              s.sink.commitRejectedCommand({
                ...input,
                rejectedAt: DateTime.makeUnsafe(input.rejectedAt),
              }),
            );
          } else {
            exit = yield* Effect.exit(
              s.sink.write({ events: input.events.map((event: unknown) => decodeEvent(event)) }),
            );
          }
          if (Exit.isSuccess(exit)) {
            const value = exit.value as any;
            const stored = (Array.isArray(value) ? value : (value.storedEvents ?? [])) as any[];
            outcomes.push({
              ok: {
                ...(value.receipt === undefined && step.op === "commitRejectedCommand"
                  ? { receipt: wire(value) }
                  : {}),
                ...(value.receipt === undefined ? {} : { receipt: wire(value.receipt) }),
                ...(typeof value.committed === "boolean" ? { committed: value.committed } : {}),
                storedEvents: stored.map((entry) => ({
                  sequence: entry.sequence,
                  commandId: entry.commandId ?? null,
                  eventId: entry.event.id,
                })),
              },
            });
          } else {
            const failure = Cause.findErrorOption(exit.cause);
            outcomes.push({
              error:
                failure._tag === "Some"
                  ? errorView(failure.value)
                  : { tag: "Defect", message: String(Cause.pretty(exit.cause)).split("\n")[0] },
            });
          }
        }
        const tables: JsonObject = {};
        for (const [table, key] of SINK_TABLES) {
          const rows = wire(
            yield* s.sql.unsafe(`SELECT * FROM ${table} ORDER BY ${key}`),
          ) as JsonObject[];
          // The migration seeds this row with the wall clock; a row the sink wrote (schema 2)
          // carries the TestClock instant and stays exact.
          if (table === "orchestration_v2_projection_metadata")
            for (const row of rows)
              if (row.schema_version !== 2) row.updated_at = "<wall-clock>";
          tables[table] = rows;
        }
        return { outcomes, tables } as JsonObject;
      }),
    );
    recorded.push({
      name: sinkCase.name,
      description: sinkCase.description,
      steps: sinkCase.steps as unknown as Json,
      ...result,
    });
  }
  writeGolden("orchestration/event_sink_cases.json", {
    ...header([
      EVENT_SINK_SOURCE,
      PROJECTION_STORE_SOURCE,
      "apps/server/src/orchestration-v2/EventStore.ts",
      "apps/server/src/orchestration-v2/CommandReceiptStore.ts",
      "apps/server/src/orchestration-v2/EffectOutbox.ts",
      V2_SOURCE,
    ]),
    notes: [
      "Each case starts from a freshly migrated in-memory statev2 database (the schema of sqlite/reference_statev2.sqlite) and runs its steps through the real EventSinkV2 (TestClock at 2026-01-01T00:00:00Z, so created_at/updated_at columns the sink stamps read that instant).",
      "steps[].op is commitCommand, commitRejectedCommand or write; input uses wire JSON (events in the OrchestrationV2DomainEvent JSON codec, effect requests in OrchestrationEffectRequestV2's).",
      "outcomes[i] is step i's result: ok.receipt (CommandReceiptV2), ok.committed, ok.storedEvents (sequence, commandId, eventId), or error (tag, message).",
      'tables is SELECT * of each listed table after the last step, ordered by its key, as node:sqlite returns rows (INTEGER as number, TEXT as string, NULL as null). orchestration_v2_projection_metadata.updated_at is masked as "<wall-clock>" only on a row the sink did not write (schema_version 1: the migration stamps it with real time); a row the sink wrote carries the TestClock instant. The TS sink writes events to orchestration_events and receipts to orchestration_command_receipts; the orchestration_v2_events / orchestration_v2_command_receipts tables stay empty.',
      "Regenerate with: node rust/scripts/export-wave2a-goldens.ts sink",
    ],
    cases: recorded,
  });
}
