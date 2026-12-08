// F1-10 differential E2E: the real TypeScript RpcClient against the Rust t3-server, zero mocks.
// The database is seeded with the real TS migrator and stores, then every expected value is read
// back through the same TS services and encoded with the contracts' JSON codecs.
// Run from the repo root with Node 24 (type stripping, no build):
//   node rust/scripts/smoke-ts-client-vs-rust.ts            # full run
//   node rust/scripts/smoke-ts-client-vs-rust.ts --seed-only
// Exit 0 when every check passes, 1 otherwise.
import * as NodeChildProcess from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeHTTP from "node:http";
import * as NodeModule from "node:module";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeSQLite from "node:sqlite";
import * as NodeURL from "node:url";

process.env.TZ = "UTC";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const serverRequire = NodeModule.createRequire(NodePath.join(ROOT, "apps/server/package.json"));
const fromServer = (spec: string) =>
  import(NodeURL.pathToFileURL(serverRequire.resolve(spec)).href);
const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);

const args = process.argv.slice(2);
const seedOnly = args.includes("--seed-only");
const serverBinFlag = args.indexOf("--server-bin");
const serverBinArg = serverBinFlag >= 0 ? args[serverBinFlag + 1] : undefined;

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

const wire = (value: unknown): Json => JSON.parse(JSON.stringify(value)) as Json;
const eqJson = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

let failed = false;
const check = (name: string, detail = "") => {
  console.log(`ok ${name}${detail === "" ? "" : ` — ${detail}`}`);
};
const fail = (name: string, detail: string) => {
  console.log(`FAIL ${name} — ${detail}`);
  failed = true;
};
const attempt = async (name: string, detail: string, run: () => Promise<boolean>) => {
  try {
    if (await run()) check(name, detail);
    else fail(name, detail || "assertion failed");
  } catch (cause) {
    fail(name, cause instanceof Error ? cause.message : String(cause));
  }
};

const Effect = await fromServer("effect/Effect");
const Layer = await fromServer("effect/Layer");
const Schema = await fromServer("effect/Schema");
const Arbitrary = await fromServer("effect/Arbitrary");
const Deferred = await fromServer("effect/Deferred");
const Stream = await fromServer("effect/Stream");
const DateTime = await fromServer("effect/DateTime");
const { TestClock } = await fromServer("effect/testing");
const Fiber = await fromServer("effect/Fiber");
const Result = await fromServer("effect/Result");
const SqlClient = await fromServer("effect/sql/SqlClient");
const Digest = await fromServer("effect/crypto/Digest");
const Mac = await fromServer("effect/crypto/Mac");
const SecureRandom = await fromServer("effect/crypto/SecureRandom");
const RpcClient = await fromServer("effect/rpc/RpcClient");
const RpcSerialization = await fromServer("effect/rpc/RpcSerialization");
const Socket = await fromServer("effect/socket/Socket");
const Schedule = await fromServer("effect/Schedule");
const Redacted = await fromServer("effect/Redacted");

const NodeSqliteClient = await repoModule("packages/shared/src/nodeSqliteClient.ts");
const Migrations = await repoModule("apps/server/src/persistence/Migrations.ts");
const OrchestrationEventStoreModule = await repoModule(
  "apps/server/src/persistence/OrchestrationEventStore.ts",
);
const ProjectStore = await repoModule("apps/server/src/orchestration-v2/ProjectStore.ts");
const ProjectionStore = await repoModule("apps/server/src/orchestration-v2/ProjectionStore.ts");
const ShellStream = await repoModule("apps/server/src/orchestration-v2/ShellStream.ts");
const appEvents = await repoModule("packages/contracts/src/applicationEvent.ts");
const v2 = await repoModule("packages/contracts/src/orchestrationV2.ts");
const projectContracts = await repoModule("packages/contracts/src/orchestrationProject.ts");
const settingsContracts = await repoModule("packages/contracts/src/settings.ts");
const authContracts = await repoModule("packages/contracts/src/auth.ts");
const rpcContracts = await repoModule("packages/contracts/src/rpc.ts");
const bootstrapContracts = await repoModule("packages/contracts/src/desktopBootstrap.ts");
const serverContracts = await repoModule("packages/contracts/src/server.ts");
const Exit = await fromServer("effect/Exit");
const Cause = await fromServer("effect/Cause");
const readiness = await repoModule("packages/shared/src/desktopReadinessProof.ts");
const environmentHttp = await repoModule("packages/contracts/src/environmentHttp.ts");
const environmentContracts = await repoModule("packages/contracts/src/environment.ts");
const serverPackageVersion: string = JSON.parse(
  NodeFS.readFileSync(NodePath.join(ROOT, "apps/server/package.json"), "utf8"),
).version;

// serde_json rejects lone surrogates, and real payloads never carry them; keep samples well-formed.
const isObject = (value: unknown): value is { [key: string]: Json } =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const wellFormed = (value: unknown): boolean =>
  typeof value === "string"
    ? // eslint-disable-next-line no-control-regex
      !/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?:[^\uD800-\uDBFF]|^)[\uDC00-\uDFFF]/.test(value)
    : Array.isArray(value)
      ? value.every(wellFormed)
      : isObject(value)
        ? Object.values(value).every(wellFormed)
        : true;

const randomHex = (bytes: number) => NodeCrypto.randomBytes(bytes).toString("hex");
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const freePort = () =>
  new Promise<number>((resolve, reject) => {
    const server = NodeNet.createServer();
    server.unref();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address !== null ? address.port : 0;
      server.close(() => resolve(port));
    });
  });

const httpRequest = (
  method: string,
  url: string,
  options: { headers?: Record<string, string>; body?: string } = {},
): Promise<{ status: number; body: string; headers: NodeHTTP.IncomingHttpHeaders }> =>
  new Promise((resolve, reject) => {
    const target = new URL(url);
    const request = NodeHTTP.request(
      {
        method,
        hostname: target.hostname,
        port: target.port,
        path: `${target.pathname}${target.search}`,
        headers: options.headers ?? {},
      },
      (response) => {
        let body = "";
        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          body += chunk;
        });
        response.on("end", () =>
          resolve({ status: response.statusCode ?? 0, body, headers: response.headers }),
        );
      },
    );
    request.on("error", reject);
    if (options.body !== undefined) request.write(options.body);
    request.end();
  });

// A GET whose path is sent byte for byte: `new URL` would normalize `..` segments away.
const rawHttpStatus = (port: number, path: string): Promise<number> =>
  new Promise((resolve, reject) => {
    const request = NodeHTTP.request({ method: "GET", hostname: "127.0.0.1", port, path }, (response) => {
      response.resume();
      response.on("end", () => resolve(response.statusCode ?? 0));
    });
    request.on("error", reject);
    request.end();
  });

const rawWsStatus = (port: number, path: string, extraHeaders: Record<string, string> = {}): Promise<number> =>
  new Promise((resolve) => {
    const request = NodeHTTP.request({
      method: "GET",
      hostname: "127.0.0.1",
      port,
      path,
      headers: {
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Key": randomHex(16),
        "Sec-WebSocket-Version": "13",
        ...extraHeaders,
      },
    });
    request.once("upgrade", (_response, socket) => {
      socket.destroy();
      resolve(101);
    });
    request.once("response", (response) => {
      response.resume();
      resolve(response.statusCode ?? 0);
    });
    request.once("error", () => resolve(0));
    request.end();
  });

// ---------------------------------------------------------------------------
// Phase 1: seed statev2.sqlite through the real migrator and real stores.
// ---------------------------------------------------------------------------

const iso = (offset: number) => new Date(Date.UTC(2026, 0, 1, 0, 0, offset)).toISOString();

const sampleTypes = (schema: unknown, seed: number, count: number) => {
  const codec = Schema.toCodecJson(schema);
  const values = Effect.runSync(
    Arbitrary.sampleEffect(Arbitrary.schema(schema), { seed, count: count * 6, size: 3 }),
  ) as unknown[];
  return values
    .filter((value) => {
      try {
        return wellFormed(wire(Schema.encodeUnknownSync(codec)(value)));
      } catch {
        return false;
      }
    })
    .slice(0, count) as any[];
};

const PROJECT_IDS = ["project-alpha", "project-beta"];
const THREAD_IDS = ["thread-one", "thread-two", "thread-three"];
const SUBAGENT_THREAD_ID = "thread-subagent";
// The instant the TS reference trims at; olderSettled.before only reads it with no settled thread.
const TRIM_CLOCK_MS = Date.UTC(2026, 0, 1, 1, 0, 0);

// thread-one: a running run waiting on a command approval; thread-two: a completed run;
// thread-three (archived): a completed run.
const RUN_STATE: ReadonlyArray<[string, "waiting" | "completed", number]> = [
  ["thread-one", "waiting", 40],
  ["thread-two", "completed", 50],
  ["thread-three", "completed", 60],
];
const runStateEvents = () =>
  RUN_STATE.flatMap(([threadId, status, second]) => {
    const at = iso(second);
    const done = status === "completed";
    const runId = `run:${threadId}:1`;
    const nodeId = `node:${threadId}:1`;
    const attemptId = `attempt:${threadId}:1`;
    const providerThreadId = `provider-thread:${threadId}`;
    const turnId = `turn:${threadId}:1`;
    const base = { threadId, occurredAt: at };
    const item = (suffix: string, ordinal: number, fields: Record<string, Json>) => ({
      ...base,
      id: `event:${threadId}:item:${suffix}`,
      type: "turn-item.updated",
      runId,
      nodeId,
      payload: {
        id: `item:${threadId}:${suffix}`,
        threadId,
        runId,
        nodeId,
        providerThreadId,
        providerTurnId: turnId,
        nativeItemRef: null,
        parentItemId: null,
        ordinal: 1_000_000 + ordinal,
        status: done ? "completed" : "running",
        title: null,
        startedAt: at,
        completedAt: done ? at : null,
        updatedAt: at,
        ...fields,
      },
    });
    return [
      {
        ...base,
        id: `event:${threadId}:provider-thread`,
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
          lastRunOrdinal: 1,
          handoffIds: [],
          forkedFrom: null,
          createdAt: at,
          updatedAt: at,
        },
      },
      {
        ...base,
        id: `event:${threadId}:run`,
        type: "run.created",
        runId,
        providerInstanceId: "codex",
        payload: {
          id: runId,
          threadId,
          ordinal: 1,
          providerInstanceId: "codex",
          modelSelection: { instanceId: "codex", model: "gpt-5" },
          providerThreadId,
          userMessageId: `message:${threadId}:1`,
          rootNodeId: nodeId,
          activeAttemptId: attemptId,
          status,
          queuePosition: null,
          requestedAt: at,
          startedAt: at,
          completedAt: done ? at : null,
          checkpointId: null,
          contextHandoffId: null,
        },
      },
      {
        ...base,
        id: `event:${threadId}:attempt`,
        type: "run-attempt.created",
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
          status: done ? "completed" : "running",
          startedAt: at,
          completedAt: done ? at : null,
        },
      },
      {
        ...base,
        id: `event:${threadId}:turn`,
        type: "provider-turn.updated",
        nodeId,
        payload: {
          id: turnId,
          providerThreadId,
          nodeId,
          runAttemptId: attemptId,
          nativeTurnRef: null,
          ordinal: 1,
          status: done ? "completed" : "running",
          startedAt: at,
          completedAt: done ? at : null,
          tokenUsage: { usedTokens: 2048, updatedAt: at },
        },
      },
      item("user", 1, {
        createdBy: "user",
        creationSource: "web",
        type: "user_message",
        messageId: `message:${threadId}:1`,
        inputIntent: "turn_start",
        text: `Smoke request for ${threadId}`,
        attachments: [],
      }),
      item("assistant", 2, {
        type: "assistant_message",
        messageId: `message:${threadId}:answer`,
        text: `Smoke answer for ${threadId}`,
        streaming: !done,
      }),
      ...(done
        ? []
        : [
            {
              ...base,
              id: `event:${threadId}:request`,
              type: "runtime-request.updated",
              nodeId,
              payload: {
                id: `request:${threadId}:approval`,
                nodeId,
                providerTurnId: turnId,
                nativeRequestRef: null,
                kind: "command",
                status: "pending",
                responseCapability: { type: "live", providerSessionId: `session:${threadId}` },
                createdAt: at,
                resolvedAt: null,
              },
            },
          ]),
    ];
  });

const seedDatabase = async (dbPath: string) => {
  const storesLayer = Layer.mergeAll(
    ProjectStore.layer,
    ProjectionStore.layer,
    OrchestrationEventStoreModule.layer,
  ).pipe(
    Layer.provideMerge(NodeSqliteClient.layer({ filename: dbPath })),
    Layer.provide(Digest.layerWebCrypto),
  );

  const result = await Effect.runPromise(
    Effect.gen(function* () {
      yield* Migrations.runMigrations();
      const eventStore = yield* OrchestrationEventStoreModule.OrchestrationEventStore;
      const projects = yield* ProjectStore.ProjectStoreV2;
      const projections = yield* ProjectionStore.ProjectionStoreV2;
      const sql = yield* SqlClient.SqlClient;

      const sampledProjects = sampleTypes(appEvents.ApplicationProjectCreatedEvent, 700, 2);
      if (sampledProjects.length !== 2)
        throw new Error("expected 2 sampled project.created events");
      for (const [index, event] of sampledProjects.entries()) {
        const projectId = PROJECT_IDS[index];
        const unsequenced = {
          ...event,
          aggregateKind: "project",
          aggregateId: projectId,
          occurredAt: iso(index),
          commandId: null,
          causationEventId: null,
          correlationId: null,
          metadata: {},
          payload: {
            ...event.payload,
            projectId,
            workspaceRoot: `/work/${projectId}`,
            createdAt: iso(index),
            updatedAt: iso(index),
          },
        };
        const stored = yield* eventStore.appendProjectEvent(unsequenced);
        yield* sql.withTransaction(projects.apply(stored));
      }

      const threadMember = (v2.OrchestrationV2DomainEvent.members as any[]).find(
        (member) => member.fields.type.literal === "thread.created",
      );
      const sampledThreads = sampleTypes(threadMember, 710, 3);
      if (sampledThreads.length !== 3) throw new Error("expected 3 sampled thread.created events");
      for (const [index, event] of sampledThreads.entries()) {
        const threadId = THREAD_IDS[index];
        const threadEvent = {
          ...event,
          threadId,
          payload: {
            ...event.payload,
            id: threadId,
            projectId: PROJECT_IDS[index % 2],
            deletedAt: null,
            archivedAt: index === 2 ? event.payload.createdAt : null,
            lineage: { parentThreadId: null, relationshipToParent: null, rootThreadId: threadId },
            delegatedFrom: undefined,
            // thread-two is settled, so the older-settled trim has a deterministic cut.
            ...(index === 1
              ? { settledOverride: "settled", settledAt: DateTime.makeUnsafe(iso(55)) }
              : { settledOverride: null, settledAt: null }),
          },
        };
        yield* sql.withTransaction(projections.apply(threadEvent));
      }
      // An idle subagent child of thread-two: subscribeShell({ omitIdleSubagents }) leaves it out.
      const child = sampledThreads[1]!;
      yield* sql.withTransaction(
        projections.apply({
          ...child,
          threadId: SUBAGENT_THREAD_ID,
          payload: {
            ...child.payload,
            id: SUBAGENT_THREAD_ID,
            projectId: PROJECT_IDS[1],
            deletedAt: null,
            archivedAt: null,
            settledOverride: null,
            settledAt: null,
            delegatedFrom: undefined,
            lineage: {
              parentThreadId: "thread-two",
              relationshipToParent: "subagent",
              rootThreadId: "thread-two",
            },
          },
        }),
      );

      // Run state on top of the thread rows, so the shell RPCs carry runs, attempts, provider
      // threads and turns, items and a pending runtime request (the archived thread too).
      const decodeEvent = Schema.decodeUnknownSync(
        Schema.toCodecJson(v2.OrchestrationV2DomainEvent),
      );
      for (const event of runStateEvents()) {
        yield* sql.withTransaction(projections.apply(decodeEvent(event)));
      }

      const shells = yield* projects.listShells();
      const shellSnapshot = yield* projections.getShellSnapshot();
      const snapshotSequence = yield* eventStore.latestApplicationSequence;
      // ws.ts subscribeShell({ omitIdleSubagents: true, omitOlderSettled: true }), TS reference.
      const trimmed = yield* Effect.gen(function* () {
        yield* TestClock.setTime(TRIM_CLOCK_MS);
        return yield* ShellStream.loadSubscriberShellSnapshot({
          sql,
          listShellIndex: projections.listActiveShellIndex(),
          readThreads: (threadIds: any) =>
            projections.readShellSnapshot({
              location: "active",
              ...(threadIds === undefined ? {} : { threadIds }),
            }),
          listProjects: projects.listShells(),
          latestSequence: eventStore.latestApplicationSequence,
          options: { omitIdleSubagents: true, omitOlderSettled: true },
        });
      }).pipe(Effect.provide(TestClock.layer()));
      return { shells, shellSnapshot, snapshotSequence, trimmed: trimmed.snapshot };
    }).pipe(Effect.provide(storesLayer)),
  );

  // The layer scope closed the connection; checkpoint the WAL before the server opens the file.
  const db = new NodeSQLite.DatabaseSync(dbPath);
  db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
  db.close();
  return result;
};

const encodeShells = (shells: ReadonlyArray<any>) => {
  const codec = Schema.toCodecJson(projectContracts.OrchestrationProjectShell);
  return shells.map((shell) => wire(Schema.encodeUnknownSync(codec)(shell)));
};
const encodeThreads = (threads: ReadonlyArray<any>) => {
  const codec = Schema.toCodecJson(v2.OrchestrationV2ThreadShell);
  return threads.map((thread) => wire(Schema.encodeUnknownSync(codec)(thread)));
};

const t3Home = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-ts-client-"));
const userDataDir = NodePath.join(t3Home, "userdata");
NodeFS.mkdirSync(userDataDir, { recursive: true });
const dbPath = NodePath.join(userDataDir, "statev2.sqlite");

let seeded: {
  projects: Json[];
  threads: Json[];
  archivedThreads: Json[];
  snapshotSequence: number;
  // What ws.ts answers for this database (ProjectEnrichmentService cold: repositoryIdentity null).
  archivedShellSnapshot: Json;
  subscribeShellSnapshot: Json;
  subscribeShellTrimmedSnapshot: Json;
};

try {
  const result = await seedDatabase(dbPath);
  seeded = {
    projects: encodeShells(result.shells),
    threads: encodeThreads(result.shellSnapshot.threads),
    archivedThreads: encodeThreads(result.shellSnapshot.archivedThreads),
    snapshotSequence: result.snapshotSequence,
    archivedShellSnapshot: wire(
      Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ArchivedShellSnapshot))({
        schemaVersion: result.shellSnapshot.schemaVersion,
        snapshotSequence: result.snapshotSequence,
        projects: result.shells.map((shell: any) => ({ ...shell, repositoryIdentity: null })),
        threads: result.shellSnapshot.archivedThreads,
      }),
    ),
    subscribeShellSnapshot: wire(
      Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ShellSnapshot))({
        schemaVersion: result.shellSnapshot.schemaVersion,
        snapshotSequence: result.snapshotSequence,
        projects: result.shells.map((shell: any) => ({ ...shell, repositoryIdentity: null })),
        threads: result.shellSnapshot.threads,
        archivedThreads: [],
      }),
    ),
    subscribeShellTrimmedSnapshot: wire(
      Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ShellSnapshot))({
        ...result.trimmed,
        projects: result.shells.map((shell: any) => ({ ...shell, repositoryIdentity: null })),
      }),
    ),
  };
  console.log(
    JSON.stringify(
      {
        projects: seeded.projects.length,
        liveThreads: seeded.threads.length,
        archivedThreads: seeded.archivedThreads.length,
        snapshotSequence: seeded.snapshotSequence,
      },
      null,
      2,
    ),
  );
  await attempt(
    "seed-counts",
    "2 projects, 2 live threads + 1 idle subagent child, 1 archived thread, sequence > 0, runs on every top-level thread, 1 pending request",
    () =>
      Promise.resolve(
        seeded.projects.length === 2 &&
          seeded.threads.length === 3 &&
          seeded.archivedThreads.length === 1 &&
          seeded.snapshotSequence > 0 &&
          [...seeded.threads, ...seeded.archivedThreads]
            .filter((thread: any) => thread.id !== SUBAGENT_THREAD_ID)
            .every(
              (thread: any) => typeof thread.latestRunId === "string" && thread.itemCount === 2,
            ) &&
          seeded.threads.filter((thread: any) => thread.pendingRuntimeRequest !== null).length ===
            1,
      ),
  );
} catch (cause) {
  fail("seed", cause instanceof Error ? (cause.stack ?? cause.message) : String(cause));
}

if (seedOnly) {
  process.exit(failed ? 1 : 0);
}
if (failed) {
  process.exit(1);
}

// ---------------------------------------------------------------------------
// Phase 2: drive the Rust server with the real TS client.
// ---------------------------------------------------------------------------

const spawnedChildren: NodeChildProcess.ChildProcess[] = [];

const killChildren = () => {
  for (const child of spawnedChildren) {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGTERM");
  }
};

const waitExit = (child: NodeChildProcess.ChildProcess, timeoutMs: number) =>
  new Promise<number | null>((resolve) => {
    if (child.exitCode !== null || child.signalCode !== null) {
      resolve(child.exitCode);
      return;
    }
    const timer = setTimeout(() => {
      child.off("exit", onExit);
      resolve(null);
    }, timeoutMs);
    const onExit = (code: number | null) => {
      clearTimeout(timer);
      resolve(code);
    };
    child.once("exit", onExit);
  });

const serverBin =
  serverBinArg ??
  NodePath.join(
    process.env.CARGO_TARGET_DIR ?? NodePath.join(ROOT, "rust", "target"),
    "debug",
    "t3-server",
  );
if (!NodeFS.existsSync(serverBin)) {
  console.log(`server binary missing at ${serverBin}; running cargo build -p t3-server`);
  const build = NodeChildProcess.spawnSync("cargo", ["build", "-p", "t3-server"], {
    cwd: NodePath.join(ROOT, "rust"),
    stdio: "inherit",
  });
  if (build.status !== 0) {
    fail("cargo-build", `cargo build exited with ${build.status}`);
    killChildren();
    NodeFS.rmSync(t3Home, { recursive: true, force: true });
    process.exit(1);
  }
}

const desktopBootstrapToken = randomHex(32);
const desktopBootstrapSecret = randomHex(32);
const desktopReadinessSecret = randomHex(32);

// Spawned exactly like DesktopBackendManager: `--bootstrap-fd 3` and a Node "pipe" on fd 3,
// which is an AF_UNIX socketpair (the review-1C P0-2 case).
const spawnServer = async (port: number, options: { env?: NodeJS.ProcessEnv; cwd?: string } = {}) => {
  const child = NodeChildProcess.spawn(serverBin, ["--bootstrap-fd", "3"], {
    stdio: ["ignore", "pipe", "pipe", "pipe"],
    ...options,
  });
  spawnedChildren.push(child);
  child.stdout?.pipe(process.stdout);
  child.stderr?.pipe(process.stderr);
  const bootstrapStream = child.stdio[3] as NodeNet.Socket;
  const envelope = Schema.encodeSync(bootstrapContracts.DesktopBackendBootstrap)({
    mode: "desktop",
    noBrowser: true,
    port,
    host: "127.0.0.1",
    t3Home,
    desktopBootstrapToken,
    desktopBootstrapSecret,
    desktopReadinessSecret,
    tailscaleServeEnabled: false,
    tailscaleServePort: port,
  });
  bootstrapStream.on("error", () => {
    // The server may exit before draining fd 3; readiness polling reports it.
  });
  bootstrapStream.end(`${JSON.stringify(envelope)}\n`);
  return child;
};

const baseUrl = (port: number) => `http://127.0.0.1:${port}`;

const formPost = (port: number, path: string, fields: Record<string, string>) => {
  const form = new URLSearchParams(fields).toString();
  return httpRequest("POST", `${baseUrl(port)}${path}`, {
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      "content-length": String(Buffer.byteLength(form)),
    },
    body: form,
  });
};

const hasCredentialHeaders = (headers: NodeHTTP.IncomingHttpHeaders) =>
  headers["cache-control"] === "no-store" && headers["pragma"] === "no-cache";

let lastTokenHeaders: NodeHTTP.IncomingHttpHeaders = {};

const exchangeToken = async (port: number, scope?: string) => {
  const form = new URLSearchParams({
    grant_type: authContracts.AuthTokenExchangeGrantType,
    subject_token: desktopBootstrapToken,
    subject_token_type: authContracts.AuthEnvironmentBootstrapTokenType,
    requested_token_type: authContracts.AuthAccessTokenType,
    ...(scope === undefined ? {} : { scope }),
  });
  const response = await httpRequest("POST", `${baseUrl(port)}/oauth/token`, {
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      "content-length": String(Buffer.byteLength(form.toString())),
    },
    body: form.toString(),
  });
  if (response.status !== 200) {
    throw new Error(`token exchange returned ${response.status}: ${response.body}`);
  }
  lastTokenHeaders = response.headers;
  return Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthAccessTokenResult))(
    JSON.parse(response.body),
  );
};

const mintTicket = async (port: number, accessToken: string) => {
  const response = await httpRequest("POST", `${baseUrl(port)}/api/auth/websocket-ticket/rpc`, {
    headers: {
      authorization: `Bearer ${accessToken}`,
      "content-length": "0",
    },
  });
  if (response.status !== 200) {
    throw new Error(`ticket mint returned ${response.status}: ${response.body}`);
  }
  return Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthWebSocketTicketResult))(
    JSON.parse(response.body),
  );
};

const socketUrl = (port: number, ticket: string, encodeTicket = encodeURIComponent) =>
  `ws://127.0.0.1:${port}/ws?orchestrationProtocol=2&wsTicket=${encodeTicket(ticket)}`;

// Every character percent-encoded, so `.` travels as `%2E` (review-1C P1-5).
const encodeEveryByte = (value: string) =>
  [...Buffer.from(value, "utf8")]
    .map((byte) => `%${byte.toString(16).toUpperCase().padStart(2, "0")}`)
    .join("");

// Raw frames for payloads the typed TS client refuses to encode; resolves once `expected`
// Chunk/Exit messages arrived, the socket closed, or the timeout passed.
const rawRpc = (
  port: number,
  ticket: string,
  frames: Json[],
  expected: number,
  timeoutMs = 5_000,
) =>
  new Promise<any[]>((resolve) => {
    const ws = new WebSocket(socketUrl(port, ticket));
    const received: any[] = [];
    let settled = false;
    const done = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      try {
        ws.close();
      } catch {
        // Already closed.
      }
      resolve(received);
    };
    const timer = setTimeout(done, timeoutMs);
    ws.onopen = () => {
      for (const frame of frames) ws.send(JSON.stringify(frame));
    };
    ws.onmessage = (event) => {
      const parsed = JSON.parse(String(event.data));
      for (const message of Array.isArray(parsed) ? parsed : [parsed]) received.push(message);
      if (received.filter((m) => m._tag === "Exit" || m._tag === "Chunk").length >= expected)
        done();
    };
    ws.onerror = done;
    ws.onclose = done;
  });

const isDieExit = (message: any, requestId: string) =>
  message?._tag === "Exit" &&
  message.requestId === requestId &&
  message.exit?._tag === "Failure" &&
  message.exit.cause?.[0]?._tag === "Die";

const decodeWith = (schema: unknown, body: string) =>
  Schema.decodeUnknownSync(Schema.toCodecJson(schema))(JSON.parse(body));

const withClient = (
  port: number,
  ticket: string,
  run: (client: any) => any,
  encodeTicket = encodeURIComponent,
) => {
  // Same wiring as packages/client-runtime/src/rpc/session.ts: no silent reconnects, so a dropped
  // socket fails the check instead of hanging it.
  const clientLayer = Layer.effect(
    RpcClient.Protocol,
    RpcClient.makeProtocolSocket({ retryTransientErrors: false, retryPolicy: Schedule.recurs(0) }),
  ).pipe(
    Layer.provide(
      Layer.mergeAll(
        Socket.layerWebSocket(socketUrl(port, ticket, encodeTicket)).pipe(
          Layer.provide(
            Layer.succeed(
              Socket.WebSocketConstructor,
              (url: string, protocols?: string | string[]) => new WebSocket(url, protocols),
            ),
          ),
        ),
        RpcSerialization.layerJson,
      ),
    ),
  );
  return Effect.runPromise(
    Effect.gen(function* () {
      const client = yield* RpcClient.make(rpcContracts.WsRpcGroup, { disableTracing: true });
      yield* run(client);
    }).pipe(Effect.provide(clientLayer), Effect.scoped),
  );
};

const record = (name: string, detail: string, ok: boolean, why = "assertion failed") => {
  if (ok) check(name, detail);
  else fail(name, why);
};

const sessionStateCodec = Schema.toCodecJson(authContracts.AuthSessionState);
const sessionState = async (port: number, token?: string) => {
  const response = await httpRequest("GET", `${baseUrl(port)}/api/auth/session`, {
    headers: token === undefined ? {} : { authorization: `Bearer ${token}` },
  });
  return {
    status: response.status,
    headers: response.headers,
    state: Schema.decodeUnknownSync(sessionStateCodec)(JSON.parse(response.body)) as any,
  };
};
const postJson = (port: number, path: string, token: string, body: Json | undefined) => {
  const text = body === undefined ? "" : JSON.stringify(body);
  return httpRequest("POST", `${baseUrl(port)}${path}`, {
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(text)),
    },
    body: text,
  });
};
// Polls the environment descriptor until the server listens.
const waitListening = async (child: NodeChildProcess.ChildProcess, port: number) => {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`server exited before listening (code=${child.exitCode})`);
    }
    try {
      const response = await httpRequest("GET", `${baseUrl(port)}/.well-known/t3/environment`);
      if (response.status === 200) return;
    } catch {
      // Not listening yet.
    }
    await sleep(100);
  }
  throw new Error("server did not listen within 60s");
};
// A session minted by the TS server code itself: the real PayloadSigner over the signing key the
// Rust server persisted, and the real AuthSessionRepository writing the auth_sessions row.
// `options` mints the credentials Rust must refuse: DPoP-bound (`jkt`) and MCP-client sessions.
const mintTsSession = async (
  scopes: ReadonlyArray<string>,
  options: { subject?: string; method?: string; proofKeyThumbprint?: string } = {},
) => {
  const PayloadSigner = await repoModule("apps/server/src/auth/PayloadSigner.ts");
  const AuthSessions = await repoModule("apps/server/src/persistence/AuthSessions.ts");
  const key = NodeFS.readFileSync(NodePath.join(userDataDir, "secrets", "server-signing-key.bin"));
  const sessionId = NodeCrypto.randomUUID();
  const issuedAt = Date.now();
  const expiresAt = issuedAt + 60 * 60 * 1000;
  const claims = {
    v: 1,
    kind: "session",
    sid: sessionId,
    sub: options.subject ?? "smoke-ts-browser",
    scopes,
    method: options.method ?? "bearer-access-token",
    ...(options.proofKeyThumbprint === undefined ? {} : { jkt: options.proofKeyThumbprint }),
    iat: issuedAt,
    exp: expiresAt,
  };
  const token = await Effect.runPromise(
    Effect.gen(function* () {
      const signer = yield* PayloadSigner.fromSecret(new Uint8Array(key));
      const sessions = yield* AuthSessions.AuthSessionRepository;
      yield* sessions.create({
        sessionId,
        subject: claims.sub,
        scopes,
        method: claims.method,
        client: {
          label: "TS smoke client",
          ipAddress: null,
          userAgent: null,
          deviceType: "unknown",
          os: null,
          browser: null,
        },
        issuedAt: DateTime.makeUnsafe(issuedAt),
        expiresAt: DateTime.makeUnsafe(expiresAt),
        ...(options.proofKeyThumbprint === undefined
          ? {}
          : { proofKeyThumbprint: options.proofKeyThumbprint }),
      });
      const payload = Buffer.from(JSON.stringify(claims), "utf8").toString("base64url");
      return `${payload}.${yield* signer.sign(payload)}`;
    }).pipe(
      Effect.provide(
        Layer.mergeAll(
          AuthSessions.layer.pipe(Layer.provide(NodeSqliteClient.layer({ filename: dbPath }))),
          Mac.layerWebCrypto.pipe(Layer.provide(SecureRandom.layerWebCrypto)),
        ),
      ),
      Effect.scoped,
    ),
  );
  return { sessionId, token: token as string };
};

// A WebSocket ticket signed exactly like SessionStore.issueWebSocketToken (optional `jkt`).
const mintTsWsTicket = async (sessionId: string, proofKeyThumbprint?: string) => {
  const PayloadSigner = await repoModule("apps/server/src/auth/PayloadSigner.ts");
  const key = NodeFS.readFileSync(NodePath.join(userDataDir, "secrets", "server-signing-key.bin"));
  const issuedAt = Date.now();
  const claims = {
    v: 1,
    kind: "websocket",
    sid: sessionId,
    aud: "rpc",
    ...(proofKeyThumbprint === undefined ? {} : { jkt: proofKeyThumbprint }),
    iat: issuedAt,
    exp: issuedAt + 5 * 60 * 1000,
  };
  const payload = Buffer.from(JSON.stringify(claims), "utf8").toString("base64url");
  const signature: string = await Effect.runPromise(
    Effect.gen(function* () {
      const signer = yield* PayloadSigner.fromSecret(new Uint8Array(key));
      return yield* signer.sign(payload);
    }).pipe(Effect.provide(Mac.layerWebCrypto.pipe(Layer.provide(SecureRandom.layerWebCrypto)))),
  );
  return `${payload}.${signature}`;
};
// The 401 body's `reason`, or the status when the body is not an EnvironmentAuthInvalidError.
const authReason = (response: { status: number; body: string }) => {
  try {
    return `${response.status}:${JSON.parse(response.body).reason ?? "-"}`;
  } catch {
    return `${response.status}:-`;
  }
};
const wsUpgradeStatus = (port: number, path: string, headers: Record<string, string>) =>
  new Promise<number>((resolve) => {
    const request = NodeHTTP.request({
      method: "GET",
      hostname: "127.0.0.1",
      port,
      path,
      headers: {
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Key": NodeCrypto.randomBytes(16).toString("base64"),
        "Sec-WebSocket-Version": "13",
        ...headers,
      },
    });
    request.once("upgrade", (_response, socket) => {
      socket.destroy();
      resolve(101);
    });
    request.once("response", (response) => {
      response.resume();
      resolve(response.statusCode ?? 0);
    });
    request.once("error", () => resolve(0));
    request.end();
  });
const queryDb = (sql: string, ...params: Array<string | number | null>) => {
  const db = new NodeSQLite.DatabaseSync(dbPath);
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    return db.prepare(sql).all(...params) as Array<Record<string, any>>;
  } finally {
    db.close();
  }
};

const settingsCodec = Schema.toCodecJson(settingsContracts.ServerSettings);
const serverConfigCodec = Schema.toCodecJson(serverContracts.ServerConfig);
const expectedSettings = wire(
  Schema.encodeUnknownSync(settingsCodec)(Schema.decodeSync(settingsContracts.ServerSettings)({})),
);

try {
  const port = await freePort();
  const firstServer = await spawnServer(port);

  // Readiness poll with the real proof verifier.
  const challenge = randomHex(16);
  const deadline = Date.now() + 60_000;
  let proof = "";
  while (Date.now() < deadline) {
    if (firstServer.exitCode !== null || firstServer.signalCode !== null) {
      throw new Error(
        `server exited before readiness (code=${firstServer.exitCode} signal=${firstServer.signalCode})`,
      );
    }
    try {
      const response = await httpRequest(
        "GET",
        `${baseUrl(port)}/.well-known/t3/desktop-readiness?challenge=${challenge}`,
      );
      if (response.status === 200) {
        proof = response.body.trim();
        break;
      }
    } catch {
      // Not listening yet.
    }
    await sleep(250);
  }
  await attempt("readiness-proof", "proof verifies against desktopReadinessSecret", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const valid = yield* readiness.isValidDesktopReadinessProof(
          desktopReadinessSecret,
          challenge,
          proof,
        );
        if (!valid) throw new Error(`proof mismatch for ${challenge}`);
        return true;
      }).pipe(Effect.provide(Mac.layerWebCrypto.pipe(Layer.provide(SecureRandom.layerWebCrypto)))),
    ),
  );

  // Environment descriptor: decodes with the TS schema and reports the TS server version.
  await attempt(
    "GET /.well-known/t3/environment",
    `decodes as ExecutionEnvironmentDescriptor; serverVersion ${serverPackageVersion}; CORS *`,
    async () => {
      const response = await httpRequest("GET", `${baseUrl(port)}/.well-known/t3/environment`, {
        headers: { origin: "https://app.t3.codes" },
      });
      const descriptor = decodeWith(
        environmentContracts.ExecutionEnvironmentDescriptor,
        response.body,
      );
      return (
        response.status === 200 &&
        descriptor.serverVersion === serverPackageVersion &&
        response.headers["access-control-allow-origin"] === "*"
      );
    },
  );

  await attempt(
    "CORS preflight",
    "OPTIONS /oauth/token from app.t3.codes -> 204 with the TS wildcard policy",
    async () => {
      const response = await httpRequest("OPTIONS", `${baseUrl(port)}/oauth/token`, {
        headers: {
          origin: "https://app.t3.codes",
          "access-control-request-method": "POST",
          "access-control-request-headers": "content-type,dpop",
        },
      });
      return (
        response.status === 204 &&
        response.headers["access-control-allow-origin"] === "*" &&
        response.headers["access-control-allow-methods"] === "GET, POST, OPTIONS" &&
        String(response.headers["access-control-allow-headers"]).split(",").includes("dpop") &&
        response.headers["access-control-max-age"] === "600" &&
        response.headers["access-control-allow-credentials"] === undefined
      );
    },
  );

  const exchangeFields = (overrides: Record<string, string>) => ({
    grant_type: authContracts.AuthTokenExchangeGrantType,
    subject_token: desktopBootstrapToken,
    subject_token_type: authContracts.AuthEnvironmentBootstrapTokenType,
    requested_token_type: authContracts.AuthAccessTokenType,
    ...overrides,
  });
  await attempt(
    "POST /oauth/token bad credential",
    "401 EnvironmentAuthInvalidError(invalid_credential) + no-store/no-cache",
    async () => {
      const response = await formPost(
        port,
        "/oauth/token",
        exchangeFields({ subject_token: randomHex(32) }),
      );
      const error = decodeWith(environmentHttp.EnvironmentAuthInvalidError, response.body);
      return (
        response.status === 401 &&
        error.code === "auth_invalid" &&
        error.reason === "invalid_credential" &&
        hasCredentialHeaders(response.headers)
      );
    },
  );
  await attempt(
    "POST /oauth/token bad scope",
    "400 EnvironmentRequestInvalidError(invalid_scope) + no-store/no-cache",
    async () => {
      const response = await formPost(
        port,
        "/oauth/token",
        exchangeFields({ scope: "not:a-scope" }),
      );
      const error = decodeWith(environmentHttp.EnvironmentRequestInvalidError, response.body);
      return (
        response.status === 400 &&
        error.code === "invalid_request" &&
        error.reason === "invalid_scope" &&
        hasCredentialHeaders(response.headers)
      );
    },
  );
  await attempt(
    "POST /oauth/token bad body",
    "a payload AuthTokenExchangeRequest rejects -> 400 with an empty body, like Effect HttpApi",
    async () => {
      const response = await formPost(
        port,
        "/oauth/token",
        exchangeFields({ grant_type: "password" }),
      );
      return response.status === 400 && response.body === "";
    },
  );
  await attempt(
    "POST /api/auth/websocket-ticket without bearer",
    "401 EnvironmentAuthInvalidError(missing_credential)",
    async () => {
      const response = await httpRequest("POST", `${baseUrl(port)}/api/auth/websocket-ticket`, {
        headers: { "content-length": "0" },
      });
      const error = decodeWith(environmentHttp.EnvironmentAuthInvalidError, response.body);
      return response.status === 401 && error.reason === "missing_credential";
    },
  );

  // Credentials: one full token and one narrow token.
  const fullAccessToken = await exchangeToken(port);
  await attempt(
    "POST /oauth/token credential headers",
    "a successful exchange carries Cache-Control: no-store and Pragma: no-cache",
    () => Promise.resolve(hasCredentialHeaders(lastTokenHeaders)),
  );
  const fullTicket = await mintTicket(port, fullAccessToken.access_token);
  await attempt(
    "POST /api/auth/websocket-ticket",
    "bare path with the bearer -> AuthWebSocketTicketResult + no-store/no-cache",
    async () => {
      const response = await httpRequest("POST", `${baseUrl(port)}/api/auth/websocket-ticket`, {
        headers: { authorization: `Bearer ${fullAccessToken.access_token}`, "content-length": "0" },
      });
      const ticket = decodeWith(authContracts.AuthWebSocketTicketResult, response.body);
      return (
        response.status === 200 &&
        Redacted.value(ticket.ticket).length > 0 &&
        hasCredentialHeaders(response.headers)
      );
    },
  );
  await attempt(
    "POST /api/auth/websocket-ticket bad bearer",
    "401 EnvironmentAuthInvalidError(invalid_credential)",
    async () => {
      const response = await httpRequest("POST", `${baseUrl(port)}/api/auth/websocket-ticket/rpc`, {
        headers: { authorization: `Bearer ${randomHex(32)}`, "content-length": "0" },
      });
      const error = decodeWith(environmentHttp.EnvironmentAuthInvalidError, response.body);
      return response.status === 401 && error.reason === "invalid_credential";
    },
  );

  await attempt(
    "ws-upgrade-no-credentials",
    "GET /ws?orchestrationProtocol=2 without credentials -> 401",
    () => rawWsStatus(port, "/ws?orchestrationProtocol=2").then((status) => status === 401),
  );
  await attempt(
    "ws-upgrade-missing-protocol",
    "GET /ws with a valid ticket but no orchestrationProtocol -> 426",
    () =>
      rawWsStatus(
        port,
        `/ws?wsTicket=${encodeURIComponent(Redacted.value(fullTicket.ticket))}`,
      ).then((status) => status === 426),
  );

  // The real client against the real server.
  await withClient(port, Redacted.value(fullTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const config = yield* client["server.getConfig"]({});
      const latestMigration = Math.max(
        ...Migrations.migrationManifest.map(([id]: readonly [number, string]) => id),
      );
      const encodedSettings = wire(Schema.encodeUnknownSync(settingsCodec)(config.settings));
      record(
        "server.getConfig",
        "decodes as ServerConfig; protocol 2, TS default settings, latest TS migration, desktop-bootstrap, TS serverVersion",
        config.environment?.serverVersion === serverPackageVersion &&
          config.environment?.orchestrationProtocolVersion === 2 &&
          config.environment?.databaseMigration === latestMigration &&
          eqJson(encodedSettings, expectedSettings) &&
          Array.isArray(config.auth?.bootstrapMethods) &&
          config.auth.bootstrapMethods.includes("desktop-bootstrap"),
        `serverVersion=${config.environment?.serverVersion} protocol=${config.environment?.orchestrationProtocolVersion} databaseMigration=${config.environment?.databaseMigration} expected=${latestMigration}`,
      );
      const encodedConfig = wire(Schema.encodeUnknownSync(serverConfigCodec)(config));

      // Streaming: the first event is the snapshot, carrying the same config getConfig returns.
      const firstEvents = [
        ...(yield* Stream.runCollect(client["subscribeServerConfig"]({}).pipe(Stream.take(1)))),
      ];
      const snapshotEvent = firstEvents[0];
      record(
        "subscribeServerConfig snapshot",
        "first Chunk is {version: 1, type: snapshot} with the getConfig config",
        firstEvents.length === 1 &&
          snapshotEvent?.version === 1 &&
          snapshotEvent?.type === "snapshot" &&
          eqJson(
            wire(Schema.encodeUnknownSync(serverConfigCodec)(snapshotEvent.config)),
            encodedConfig,
          ),
        `events=${firstEvents.map((event: any) => event?.type).join(",")}`,
      );

      // Interrupt a forked, still-open subscribeServerConfig stream, then keep using the client.
      const firstItem = yield* Deferred.make();
      const streamFiber = yield* Effect.forkChild(
        client["subscribeServerConfig"]({}).pipe(
          Stream.runForEach(() => Deferred.succeed(firstItem, undefined).pipe(Effect.asVoid)),
        ),
      );
      yield* Deferred.await(firstItem);
      const interrupted = yield* Fiber.interrupt(streamFiber).pipe(
        Effect.as("interrupted"),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("timeout"))),
      );
      record(
        "subscribeServerConfig interrupt",
        "open stream interrupted within 5s (Interrupt sent to the server)",
        interrupted === "interrupted",
        `outcome=${String(interrupted)}`,
      );
      const probe = yield* client["server.probe"]({});
      record(
        "server.probe after interrupt",
        "same socket answers after the interrupt",
        typeof probe.serverTime === "string",
        `serverTime=${String(probe.serverTime)}`,
      );

      // The client decodes each answer with the real TS schema; re-encode it to compare JSON.
      const archived = yield* client["orchestration.getArchivedShellSnapshot"]({});
      const archivedJson = wire(
        Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ArchivedShellSnapshot))(
          archived,
        ),
      );
      record(
        "orchestration.getArchivedShellSnapshot",
        "decoded by OrchestrationV2ArchivedShellSnapshot and equal to the TS answer for the seeded database",
        eqJson(archivedJson, seeded.archivedShellSnapshot),
        `got ${JSON.stringify(archivedJson).slice(0, 400)}`,
      );
      const archivedThread: any = (archivedJson as any).threads?.[0];
      record(
        "getArchivedShellSnapshot run state",
        "the archived thread carries its completed run and items",
        archivedThread?.id === "thread-three" &&
          archivedThread?.latestRunId === "run:thread-three:1" &&
          archivedThread?.status === "completed" &&
          archivedThread?.itemCount === 2,
        `thread=${JSON.stringify(archivedThread)?.slice(0, 300)}`,
      );

      const shellItems = yield* Stream.runCollect(
        client["orchestration.subscribeShell"]({ requestCompletionMarker: true }).pipe(
          Stream.take(2),
        ),
      );
      const [first, second]: any[] = Array.from(shellItems);
      const snapshotJson =
        first?.kind === "snapshot"
          ? wire(
              Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ShellSnapshot))(
                first.snapshot,
              ),
            )
          : null;
      record(
        "orchestration.subscribeShell snapshot",
        "first item decodes as a snapshot equal to the TS answer (empty resolvedRepositoryIdentityRoots omitted), then { kind: synchronized }",
        snapshotJson !== null &&
          eqJson(snapshotJson, seeded.subscribeShellSnapshot) &&
          !("resolvedRepositoryIdentityRoots" in first) &&
          second?.kind === "synchronized",
        `first=${JSON.stringify(snapshotJson)?.slice(0, 300)} second=${JSON.stringify(second)}`,
      );
      const waiting: any = (snapshotJson as any)?.threads?.find(
        (thread: any) => thread.id === "thread-one",
      );
      record(
        "subscribeShell run state",
        "the waiting thread reports its run and pending command approval",
        waiting?.status === "waiting" &&
          waiting?.latestRunId === "run:thread-one:1" &&
          waiting?.activityRunStatus === "waiting" &&
          waiting?.pendingRuntimeRequest?.kind === "command",
        `thread=${JSON.stringify({ status: waiting?.status, activeRunId: waiting?.activeRunId, latestRunId: waiting?.latestRunId, request: waiting?.pendingRuntimeRequest, activity: waiting?.activityRunStatus })}`,
      );

      // A stale cursor with the HTTP fallback: only snapshot-required, then the stream ends.
      const head = seeded.snapshotSequence;
      const fallbackItems = yield* Stream.runCollect(
        client["orchestration.subscribeShell"]({
          afterSequence: head - 1,
          httpSnapshotFallback: true,
          requestCompletionMarker: true,
        }),
      ).pipe(
        Effect.map((items: any) => ({ ended: true, items: Array.from(items) as any[] })),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as({ ended: false, items: [] }))),
      );
      record(
        "subscribeShell snapshot-required ends",
        "afterSequence < head + httpSnapshotFallback: exactly [{ kind: snapshot-required }], then Exit (no synchronized, no hang)",
        fallbackItems.ended &&
          fallbackItems.items.length === 1 &&
          fallbackItems.items[0]?.kind === "snapshot-required",
        `ended=${fallbackItems.ended} items=${JSON.stringify(fallbackItems.items)}`,
      );

      // A cursor at the head missed nothing: synchronized, no snapshot, the stream stays open.
      const resumed: any[] = [];
      const resumeFiber = yield* Effect.forkChild(
        client["orchestration.subscribeShell"]({
          afterSequence: head,
          requestCompletionMarker: true,
        }).pipe(Stream.runForEach((item: any) => Effect.sync(() => resumed.push(item)))),
      );
      yield* Effect.sleep("1500 millis");
      const resumeStillOpen = resumeFiber.pollUnsafe?.() === undefined;
      yield* Fiber.interrupt(resumeFiber);
      record(
        "subscribeShell resume at head",
        "afterSequence === head: [{ kind: synchronized }] and no snapshot within 1.5s; stream stays open",
        resumed.length === 1 && resumed[0]?.kind === "synchronized" && resumeStillOpen,
        `items=${JSON.stringify(resumed).slice(0, 200)} open=${resumeStillOpen}`,
      );

      // Trims: the idle subagent child is left out and olderSettled describes the cut.
      const trimmedItems = yield* Stream.runCollect(
        client["orchestration.subscribeShell"]({
          omitIdleSubagents: true,
          omitOlderSettled: true,
        }).pipe(Stream.take(1)),
      );
      const trimmedFirst: any = Array.from(trimmedItems)[0];
      const trimmedJson =
        trimmedFirst?.kind === "snapshot"
          ? wire(
              Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ShellSnapshot))(
                trimmedFirst.snapshot,
              ),
            )
          : null;
      const trimmedIds = ((trimmedJson as any)?.threads ?? []).map((thread: any) => thread.id);
      record(
        "subscribeShell omitIdleSubagents + omitOlderSettled",
        "equal to the TS loadSubscriberShellSnapshot answer: idle subagent omitted, olderSettled set, empty roots omitted",
        trimmedJson !== null &&
          eqJson(trimmedJson, seeded.subscribeShellTrimmedSnapshot) &&
          !trimmedIds.includes(SUBAGENT_THREAD_ID) &&
          (trimmedJson as any).olderSettled?.before === iso(55) &&
          !("resolvedRepositoryIdentityRoots" in trimmedFirst),
        `threads=${trimmedIds.join(",")} olderSettled=${JSON.stringify((trimmedJson as any)?.olderSettled)} expected=${JSON.stringify((seeded.subscribeShellTrimmedSnapshot as any)?.olderSettled)}`,
      );

      // Interrupt the still-open shell stream after its snapshot, then keep using the socket.
      const shellFirst = yield* Deferred.make();
      const shellFiber = yield* Effect.forkChild(
        client["orchestration.subscribeShell"]({}).pipe(
          Stream.runForEach(() => Deferred.succeed(shellFirst, undefined).pipe(Effect.asVoid)),
        ),
      );
      yield* Deferred.await(shellFirst);
      const shellInterrupted = yield* Fiber.interrupt(shellFiber).pipe(
        Effect.as("interrupted"),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("timeout"))),
      );
      record(
        "subscribeShell interrupt",
        "open shell stream interrupted within 5s (Interrupt sent to the server)",
        shellInterrupted === "interrupted",
        `outcome=${String(shellInterrupted)}`,
      );

      // A method that is still unported must fail closed, not answer wrong data.
      const unserved = yield* Effect.exit(
        client["orchestration.getWorkflowScript"]({ threadId: "thread-one", scriptPath: "workflow.js" }),
      );
      const defect = Exit.isFailure(unserved) ? String(Cause.squash(unserved.cause)) : "";
      record(
        "orchestration.getWorkflowScript fails closed",
        "answered with a defect naming it unserved",
        Exit.isFailure(unserved) && defect.includes("not served by this server yet"),
        `exit=${Exit.isFailure(unserved) ? defect : "success"}`,
      );
      yield* client["server.getConfig"]({});
      check("server.getConfig after the shell streams", "same socket still answers");
    }),
  );

  // Payloads the TS schemas reject never reach a handler: Effect answers with a Die exit.
  const fullTicketText = Redacted.value(fullTicket.ticket);
  const request = (id: string, tag: string, payload: Json) => ({
    _tag: "Request",
    id,
    tag,
    payload,
    headers: [],
  });
  await attempt(
    "invalid payloads rejected",
    'server.getConfig(null) and subscribeServerConfig({omitKeybindings: "bad"}) -> Die; {omitKeybindings: null} streams',
    async () => {
      const messages = await rawRpc(
        port,
        fullTicketText,
        [
          request("1", "server.getConfig", null),
          request("2", "subscribeServerConfig", { omitKeybindings: "bad" }),
          request("3", "subscribeServerConfig", { omitKeybindings: null }),
        ],
        3,
      );
      const byId = (id: string) => messages.filter((message) => message.requestId === id);
      return (
        isDieExit(byId("1")[0], "1") &&
        isDieExit(byId("2")[0], "2") &&
        byId("3")[0]?._tag === "Chunk" &&
        byId("3")[0]?.values?.[0]?.type === "snapshot"
      );
    },
  );

  await attempt(
    "invalid subscribeShell payloads rejected",
    "afterSequence: -1, httpSnapshotFallback: false, afterSequence: null, omitIdleSubagents: null -> Die before the handler runs",
    async () => {
      const payloads: Json[] = [
        { afterSequence: -1 },
        { httpSnapshotFallback: false },
        { afterSequence: null },
        { omitIdleSubagents: null },
      ];
      const messages = await rawRpc(
        port,
        fullTicketText,
        payloads.map((payload, index) =>
          request(String(index + 1), "orchestration.subscribeShell", payload),
        ),
        payloads.length,
      );
      return payloads.every((_, index) =>
        isDieExit(
          messages.find((message) => message.requestId === String(index + 1)),
          String(index + 1),
        ),
      );
    },
  );

  await withClient(
    port,
    fullTicketText,
    (client: any) =>
      Effect.gen(function* () {
        const probe = yield* client["server.probe"]({});
        record(
          "wsTicket percent-encoded",
          "every ticket byte sent as %XX (`.` as %2E) still authenticates",
          typeof probe.serverTime === "string",
        );
      }),
    encodeEveryByte,
  );

  // Revoking the session cuts an already-open socket (TS ws.ts races awaitInvalidation). A new
  // desktop-bootstrap exchange replaces the earlier session (TS replaceActiveForSubjectAndMethod).
  let narrowAccessToken: any;
  await withClient(port, fullTicketText, (client: any) =>
    Effect.gen(function* () {
      const firstItem = yield* Deferred.make();
      const streamFiber = yield* Effect.forkChild(
        client["subscribeServerConfig"]({}).pipe(
          Stream.runForEach(() => Deferred.succeed(firstItem, undefined).pipe(Effect.asVoid)),
        ),
      );
      yield* Deferred.await(firstItem);
      narrowAccessToken = yield* Effect.promise(() =>
        exchangeToken(port, authContracts.AuthOrchestrationReadScope),
      );
      const streamOutcome = yield* Fiber.join(streamFiber).pipe(
        Effect.exit,
        Effect.map((exit: any) => (Exit.isFailure(exit) ? "failed" : "ended")),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("still-open"))),
      );
      record(
        "revocation closes an open WebSocket",
        "the open subscribeServerConfig stream fails within 5s of the session being replaced",
        streamOutcome === "failed",
        `outcome=${streamOutcome}`,
      );
      const afterRevocation = yield* client["server.probe"]({}).pipe(
        Effect.exit,
        Effect.map((exit: any) => (Exit.isFailure(exit) ? "failed" : "answered")),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("no-answer"))),
      );
      record(
        "revoked socket runs no RPC",
        "server.probe on the revoked socket does not answer",
        afterRevocation !== "answered",
        `outcome=${afterRevocation}`,
      );
    }),
  );
  const narrowTicket = await mintTicket(port, narrowAccessToken.access_token);
  await attempt(
    "desktop-bootstrap-session-replaced",
    "the first session's ticket -> 401 after a second desktop-bootstrap exchange",
    () =>
      rawWsStatus(
        port,
        `/ws?orchestrationProtocol=2&wsTicket=${encodeURIComponent(Redacted.value(fullTicket.ticket))}`,
      ).then((status) => status === 401),
  );

  // Narrow-scope client: runStorageCleanup must be refused, getConfig still allowed.
  await withClient(port, Redacted.value(narrowTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const denied = yield* Effect.result(client["server.runStorageCleanup"]({}));
      record(
        "narrow token runStorageCleanup refused",
        "EnvironmentAuthorizationError equal to TS rpcAuthorizationError(settings:write)",
        Result.isFailure(denied) &&
          eqJson(wire(denied.failure), {
            _tag: "EnvironmentAuthorizationError",
            message: "The authenticated token is missing required scope: settings:write.",
            ...authContracts.authScopeRequiredResponse(authContracts.AuthSettingsWriteScope),
          }),
        `error=${Result.isFailure(denied) ? JSON.stringify(denied.failure) : "succeeded"}`,
      );
      yield* client["server.getConfig"]({});
      check("narrow token getConfig", "orchestration:read token still reads config");
    }),
  );

  const narrowBefore = await sessionState(port, narrowAccessToken.access_token);

  // A second server on the same state directory must refuse with exit code 78.
  const secondPort = await freePort();
  const secondServer = await spawnServer(secondPort);
  const secondExit = await waitExit(secondServer, 15_000);
  await attempt("second server state-dir lock", "same t3Home exits 78 within 15s", () =>
    Promise.resolve(secondExit === bootstrapContracts.SERVER_EXIT_CODE_STATE_DIR_OWNED),
  );

  // SIGTERM the first server; it must exit cleanly.
  process.kill(firstServer.pid, "SIGTERM");
  const firstExit = await waitExit(firstServer, 15_000);
  await attempt("SIGTERM clean shutdown", "first server exits 0 within 15s", () =>
    Promise.resolve(firstExit === 0),
  );

  // ---------------------------------------------------------------------------
  // Wave 2B: auth sessions persist in statev2.sqlite and share the TS token format.
  // ---------------------------------------------------------------------------
  const tsSession = await mintTsSession([authContracts.AuthOrchestrationReadScope]);
  const restartPort = await freePort();
  const restartedServer = await spawnServer(restartPort);
  await waitListening(restartedServer, restartPort);

  const narrowAfter = await sessionState(restartPort, narrowAccessToken.access_token);
  record(
    "auth session survives a restart",
    "GET /api/auth/session with the pre-restart bearer: AuthSessionState, authenticated, same sessionId and scopes, no-store",
    narrowBefore.state.authenticated === true &&
      narrowAfter.status === 200 &&
      narrowAfter.state.authenticated === true &&
      narrowAfter.state.sessionId === narrowBefore.state.sessionId &&
      eqJson(narrowAfter.state.scopes, [authContracts.AuthOrchestrationReadScope]) &&
      narrowAfter.headers["cache-control"] === "no-store",
    `before=${JSON.stringify(narrowBefore.state)} after=${JSON.stringify(narrowAfter.state)}`,
  );
  const restoredTicket = await mintTicket(restartPort, narrowAccessToken.access_token);
  await withClient(restartPort, Redacted.value(restoredTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      yield* client["server.getConfig"]({});
      check("restored session opens a socket", "a ticket minted after the restart runs server.getConfig");
    }),
  );

  const anonymous = await sessionState(restartPort);
  record(
    "GET /api/auth/session anonymous",
    "no credential: AuthSessionState with authenticated false and no session fields",
    anonymous.status === 200 &&
      anonymous.state.authenticated === false &&
      !("sessionId" in anonymous.state),
    JSON.stringify(anonymous.state),
  );

  const tsState = await sessionState(restartPort, tsSession.token);
  record(
    "TS-minted session accepted",
    "a token the TS PayloadSigner signed for a row the TS AuthSessionRepository wrote authenticates on Rust",
    tsState.state.authenticated === true &&
      tsState.state.sessionId === tsSession.sessionId &&
      eqJson(tsState.state.scopes, [authContracts.AuthOrchestrationReadScope]),
    JSON.stringify(tsState.state),
  );

  // A full-scope exchange replaces the desktop-bootstrap session (not the TS browser session).
  const fullAfterRestart = await exchangeToken(restartPort);
  const replacedNarrow = await sessionState(restartPort, narrowAccessToken.access_token);
  record(
    "replaced session unauthenticated",
    "after a new desktop-bootstrap exchange the old bearer reads authenticated: false",
    replacedNarrow.state.authenticated === false,
    JSON.stringify(replacedNarrow.state),
  );

  const selfRevoke = await postJson(restartPort, "/api/auth/clients/revoke", fullAfterRestart.access_token, {
    sessionId: (await sessionState(restartPort, fullAfterRestart.access_token)).state.sessionId,
  });
  record(
    "revoking the own session is forbidden",
    "POST /api/auth/clients/revoke with the caller's session id -> 403",
    selfRevoke.status === 403,
    `status=${selfRevoke.status} body=${selfRevoke.body}`,
  );

  const tsTicket = await mintTicket(restartPort, tsSession.token);
  await withClient(restartPort, Redacted.value(tsTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const firstItem = yield* Deferred.make();
      const streamFiber = yield* Effect.forkChild(
        client["subscribeServerConfig"]({}).pipe(
          Stream.runForEach(() => Deferred.succeed(firstItem, undefined).pipe(Effect.asVoid)),
        ),
      );
      // A refused stream never yields; fail the check instead of waiting forever.
      yield* Deferred.await(firstItem).pipe(Effect.timeout("10 seconds"));
      const revoke = yield* Effect.promise(() =>
        postJson(restartPort, "/api/auth/clients/revoke", fullAfterRestart.access_token, {
          sessionId: tsSession.sessionId,
        }),
      );
      const result = decodeWith(environmentHttp.AuthClientSessionRevokeResult, revoke.body);
      record(
        "POST /api/auth/clients/revoke",
        "revokes another client's session: AuthClientSessionRevokeResult { revoked: true }, no-store",
        revoke.status === 200 && result.revoked === true && revoke.headers["cache-control"] === "no-store",
        `status=${revoke.status} body=${revoke.body}`,
      );
      const outcome = yield* Fiber.join(streamFiber).pipe(
        Effect.exit,
        Effect.map((exit: any) => (Exit.isFailure(exit) ? "failed" : "ended")),
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("still-open"))),
      );
      record(
        "revoke route closes the client's socket",
        "the revoked TS session's open subscribeServerConfig stream fails within 5s",
        outcome === "failed",
        `outcome=${outcome}`,
      );
    }),
  );
  const revokedTsState = await sessionState(restartPort, tsSession.token);
  const revokedTicket = await httpRequest("POST", `${baseUrl(restartPort)}/api/auth/websocket-ticket`, {
    headers: { authorization: `Bearer ${tsSession.token}`, "content-length": "0" },
  });
  record(
    "revoked session refused",
    "the revoked token reads authenticated: false and gets 401 at /api/auth/websocket-ticket",
    revokedTsState.state.authenticated === false && revokedTicket.status === 401,
    `state=${JSON.stringify(revokedTsState.state)} ticket=${revokedTicket.status}`,
  );
  // The reverse direction: the TS repository reads the row Rust wrote for the full session.
  const fullSessionId = (await sessionState(restartPort, fullAfterRestart.access_token)).state.sessionId;
  const tsReadOfRustRow: any = await Effect.runPromise(
    Effect.gen(function* () {
      const AuthSessions = yield* Effect.promise(() =>
        repoModule("apps/server/src/persistence/AuthSessions.ts"),
      );
      return yield* Effect.gen(function* () {
        const sessions = yield* AuthSessions.AuthSessionRepository;
        return yield* sessions.getById({ sessionId: fullSessionId });
      }).pipe(
        Effect.provide(
          AuthSessions.layer.pipe(Layer.provide(NodeSqliteClient.layer({ filename: dbPath }))),
        ),
      );
    }).pipe(Effect.scoped),
  );
  record(
    "TS reads the Rust session row",
    "AuthSessionRepository.getById decodes the auth_sessions row Rust wrote: same subject, method and scopes",
    tsReadOfRustRow?._tag === "Some" &&
      tsReadOfRustRow.value.subject === "desktop-bootstrap" &&
      tsReadOfRustRow.value.method === "bearer-access-token" &&
      tsReadOfRustRow.value.revokedAt === null &&
      tsReadOfRustRow.value.scopes.includes(authContracts.AuthAccessWriteScope),
    JSON.stringify(tsReadOfRustRow),
  );
  const revokeOthers = await postJson(
    restartPort,
    "/api/auth/clients/revoke-others",
    fullAfterRestart.access_token,
    undefined,
  );
  record(
    "POST /api/auth/clients/revoke-others",
    "AuthOtherClientSessionsRevokeResult; nothing else is active, so revokedCount 0",
    revokeOthers.status === 200 &&
      decodeWith(environmentHttp.AuthOtherClientSessionsRevokeResult, revokeOthers.body).revokedCount === 0,
    `status=${revokeOthers.status} body=${revokeOthers.body}`,
  );

  // ---------------------------------------------------------------------------
  // Review 2B: credentials this server cannot verify fail closed (P0-1, P0-2), and the HTTP auth
  // routes match TS on scheme case, error reasons, session method and payload decoding (P1-1).
  // ---------------------------------------------------------------------------
  const DPOP_JKT = "smoke-dpop-thumbprint";
  const dpopSession = await mintTsSession(
    [authContracts.AuthOrchestrationReadScope, authContracts.AuthAccessWriteScope],
    { method: "dpop-access-token", proofKeyThumbprint: DPOP_JKT },
  );
  const mcpSession = await mintTsSession([authContracts.AuthOrchestrationReadScope], {
    subject: "mcp-client",
  });
  const cookieSession = await mintTsSession([authContracts.AuthOrchestrationReadScope], {
    method: "browser-session-cookie",
  });
  queryDb(
    "INSERT INTO auth_connect_devices (proof_key_thumbprint, client_json, approved_at) VALUES (?, NULL, ?)",
    DPOP_JKT,
    new Date().toISOString(),
  );
  const ticketWith = (authorization: string) =>
    httpRequest("POST", `${baseUrl(restartPort)}/api/auth/websocket-ticket/rpc`, {
      headers: { authorization, "content-length": "0" },
    });
  const wsPath = (ticket?: string) =>
    `/ws?orchestrationProtocol=2${ticket === undefined ? "" : `&wsTicket=${encodeURIComponent(ticket)}`}`;
  for (const [label, session] of [
    ["DPoP-bound", dpopSession],
    ["mcp-client", mcpSession],
  ] as const) {
    const state = await sessionState(restartPort, session.token);
    const ticket = await ticketWith(`Bearer ${session.token}`);
    const wsBearer = await wsUpgradeStatus(restartPort, wsPath(), {
      authorization: `Bearer ${session.token}`,
    });
    const tsTicketStatus = await wsUpgradeStatus(
      restartPort,
      wsPath(await mintTsWsTicket(session.sessionId)),
      {},
    );
    const revoke = await postJson(
      restartPort,
      "/api/auth/clients/revoke",
      session.token,
      { sessionId: cookieSession.sessionId },
    );
    record(
      `${label} session refused outside its verifier`,
      "TS-persisted session: /api/auth/session unauthenticated, ticket mint 401 invalid_credential, /ws Bearer 401, a TS-signed rpc ticket for it 401, revoke 401 invalid_credential",
      state.state.authenticated === false &&
        authReason(ticket) === "401:invalid_credential" &&
        wsBearer === 401 &&
        tsTicketStatus === 401 &&
        authReason(revoke) === "401:invalid_credential",
      `state=${state.state.authenticated} ticket=${authReason(ticket)} wsBearer=${wsBearer} wsTicket=${tsTicketStatus} revoke=${authReason(revoke)}`,
    );
  }
  const dpopScheme = await ticketWith(`DPoP ${dpopSession.token}`);
  const jktTicket = await wsUpgradeStatus(
    restartPort,
    wsPath(await mintTsWsTicket(cookieSession.sessionId, DPOP_JKT)),
    {},
  );
  const plainTicket = await wsUpgradeStatus(
    restartPort,
    wsPath(await mintTsWsTicket(cookieSession.sessionId)),
    {},
  );
  record(
    "DPoP proofs are never assumed",
    "DPoP-scheme ticket mint 401 invalid_credential; a TS ticket carrying jkt is refused at /ws while the same session's plain ticket upgrades",
    authReason(dpopScheme) === "401:invalid_credential" && jktTicket === 401 && plainTicket === 101,
    `dpopScheme=${authReason(dpopScheme)} jktTicket=${jktTicket} plainTicket=${plainTicket}`,
  );

  const unknownRevoke = await postJson(restartPort, "/api/auth/clients/revoke", "not-a-session-token", {
    sessionId: cookieSession.sessionId,
  });
  const unknownRevokeOthers = await postJson(
    restartPort,
    "/api/auth/clients/revoke-others",
    "not-a-session-token",
    undefined,
  );
  const missingRevoke = await httpRequest("POST", `${baseUrl(restartPort)}/api/auth/clients/revoke`, {
    headers: { "content-type": "application/json", "content-length": "2" },
    body: "{}",
  });
  record(
    "revoke routes name an invalid credential",
    "an unknown Bearer answers 401 invalid_credential on revoke and revoke-others; no credential stays missing_credential",
    authReason(unknownRevoke) === "401:invalid_credential" &&
      authReason(unknownRevokeOthers) === "401:invalid_credential" &&
      authReason(missingRevoke) === "401:missing_credential",
    `revoke=${authReason(unknownRevoke)} others=${authReason(unknownRevokeOthers)} missing=${authReason(missingRevoke)}`,
  );
  const lowercase = await httpRequest("GET", `${baseUrl(restartPort)}/api/auth/session`, {
    headers: { authorization: `bearer ${fullAfterRestart.access_token}` },
  });
  const lowercaseState: any = decodeWith(authContracts.AuthSessionState, lowercase.body);
  const cookieState = await sessionState(restartPort, cookieSession.token);
  record(
    "Bearer scheme is case-insensitive and sessionMethod is stored",
    "`bearer <token>` authenticates like TS /^Bearer /i; a browser-session-cookie row reports sessionMethod browser-session-cookie",
    lowercaseState.authenticated === true &&
      lowercaseState.sessionMethod === "bearer-access-token" &&
      cookieState.state.authenticated === true &&
      cookieState.state.sessionMethod === "browser-session-cookie",
    `lowercase=${lowercase.body.slice(0, 120)} cookie=${JSON.stringify(cookieState.state).slice(0, 160)}`,
  );
  const blankRevoke = await postJson(restartPort, "/api/auth/clients/revoke", fullAfterRestart.access_token, {
    sessionId: "   ",
  });
  record(
    "revoke payload decodes AuthSessionId",
    'POST /api/auth/clients/revoke {"sessionId":"   "} -> 400, nothing revoked',
    blankRevoke.status === 400,
    `status=${blankRevoke.status} body=${blankRevoke.body}`,
  );
  const dpopRevoke = await postJson(restartPort, "/api/auth/clients/revoke", fullAfterRestart.access_token, {
    sessionId: dpopSession.sessionId,
  });
  const deviceRows = queryDb(
    "SELECT COUNT(*) AS n FROM auth_connect_devices WHERE proof_key_thumbprint = ?",
    DPOP_JKT,
  );
  const dpopRow = queryDb("SELECT revoked_at FROM auth_sessions WHERE session_id = ?", dpopSession.sessionId);
  record(
    "revoking a DPoP session revokes its device",
    "TS revokeClient: the trusted auth_connect_devices row for the key is removed and the session row revoked",
    dpopRevoke.status === 200 &&
      JSON.parse(dpopRevoke.body).revoked === true &&
      deviceRows[0]?.n === 0 &&
      typeof dpopRow[0]?.revoked_at === "string",
    `status=${dpopRevoke.status} body=${dpopRevoke.body} devices=${deviceRows[0]?.n} revokedAt=${dpopRow[0]?.revoked_at}`,
  );

  // ---------------------------------------------------------------------------
  // Wave 2B: live mutations. dispatchCommand commits through the Rust reducer and EventSink, and
  // a subscribeShell stream opened before the dispatch receives the delta.
  // ---------------------------------------------------------------------------
  const LIVE_THREAD = "thread-live-e2e";
  const LIVE_PROJECT = "project-live-e2e";
  const decodeCommand = Schema.decodeUnknownSync(v2.OrchestrationV2Command);
  const liveCommand = (fields: Record<string, Json>) => decodeCommand(fields);
  const renameCommand = liveCommand({
    type: "thread.metadata.update",
    commandId: "cmd:live:rename",
    threadId: LIVE_THREAD,
    title: "Live E2E renamed",
  });
  const liveTicket = await mintTicket(restartPort, fullAfterRestart.access_token);
  await withClient(restartPort, Redacted.value(liveTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const items: any[] = [];
      const synced = yield* Deferred.make();
      const shellFiber = yield* Effect.forkChild(
        client["orchestration.subscribeShell"]({ requestCompletionMarker: true }).pipe(
          Stream.runForEach((item: any) =>
            Effect.sync(() => items.push(item)).pipe(
              Effect.andThen(
                item.kind === "synchronized" ? Deferred.succeed(synced, undefined) : Effect.void,
              ),
            ),
          ),
        ),
      );
      yield* Deferred.await(synced).pipe(Effect.timeout("10 seconds"));
      const head: number = items.find((item) => item.kind === "snapshot")?.snapshot?.snapshotSequence ?? -1;
      const waitFor = (predicate: (item: any) => boolean) =>
        Effect.gen(function* () {
          for (let tries = 0; tries < 100; tries++) {
            const found = items.find(predicate);
            if (found !== undefined) return found;
            yield* Effect.sleep("50 millis");
          }
          return undefined;
        });

      const created = yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "thread.create",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:live:create",
          threadId: LIVE_THREAD,
          projectId: PROJECT_IDS[0],
          title: "Live E2E",
          modelSelection: { instanceId: "codex", model: "gpt-5" },
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: null,
        }),
      );
      record(
        "orchestration.dispatchCommand thread.create",
        "answers OrchestrationV2DispatchCommandResult { sequence } past the subscribed head",
        typeof created.sequence === "number" && created.sequence > head && head >= 0,
        `head=${head} result=${JSON.stringify(created)}`,
      );
      const createdDelta = yield* waitFor(
        (item) => item.kind === "thread.updated" && item.thread.id === LIVE_THREAD,
      );
      record(
        "live subscribeShell delta",
        "the stream opened before the dispatch receives thread.updated (decoded by OrchestrationV2ShellStreamItem) at the dispatch's sequence",
        createdDelta?.sequence === created.sequence &&
          createdDelta.thread.title === "Live E2E" &&
          createdDelta.thread.projectId === PROJECT_IDS[0],
        `delta=${JSON.stringify(createdDelta)?.slice(0, 300)}`,
      );

      const renamed = yield* client["orchestration.dispatchCommand"](renameCommand);
      const renameDelta = yield* waitFor(
        (item) =>
          item.kind === "thread.updated" &&
          item.thread.id === LIVE_THREAD &&
          item.thread.title === "Live E2E renamed",
      );
      record(
        "live delta for thread.metadata.update",
        "a rename streams thread.updated with the new title at the rename's sequence",
        renamed.sequence > created.sequence && renameDelta?.sequence === renamed.sequence,
        `renamed=${JSON.stringify(renamed)} delta=${JSON.stringify(renameDelta)?.slice(0, 200)}`,
      );

      const replayed = yield* client["orchestration.dispatchCommand"](renameCommand);
      record(
        "dispatchCommand replay is idempotent",
        "re-sending a committed commandId answers its stored sequence",
        replayed.sequence === renamed.sequence,
        `replayed=${JSON.stringify(replayed)} renamed=${JSON.stringify(renamed)}`,
      );

      const projection = yield* client["orchestration.getThreadProjection"]({ threadId: LIVE_THREAD });
      record(
        "orchestration.getThreadProjection",
        "decodes as OrchestrationV2ThreadProjection and reads the committed rename",
        projection.thread.id === LIVE_THREAD && projection.thread.title === "Live E2E renamed",
        `thread=${JSON.stringify(projection?.thread)?.slice(0, 200)}`,
      );
      const titles = yield* client["orchestration.getThreadTitles"]({
        threadIds: [LIVE_THREAD, THREAD_IDS[0], "thread-missing"],
      });
      record(
        "orchestration.getThreadTitles",
        "OrchestrationV2ThreadTitles: the live thread's new title, unknown ids absent",
        titles[LIVE_THREAD] === "Live E2E renamed" && !("thread-missing" in titles),
        JSON.stringify(titles),
      );

      const rejected = yield* Effect.exit(
        client["orchestration.dispatchCommand"](
          liveCommand({
            type: "thread.create",
            createdBy: "user",
            creationSource: "web",
            commandId: "cmd:live:create-again",
            threadId: LIVE_THREAD,
            projectId: PROJECT_IDS[0],
            title: "Duplicate",
            modelSelection: { instanceId: "codex", model: "gpt-5" },
            runtimeMode: "full-access",
            interactionMode: "default",
            branch: null,
            worktreePath: null,
          }),
        ),
      );
      const rejectedError: any = Exit.isFailure(rejected) ? Cause.squash(rejected.cause) : null;
      record(
        "rejected command is a typed error",
        "creating an existing thread fails with OrchestrationV2DispatchCommandError naming the command",
        rejectedError?._tag === "OrchestrationV2DispatchCommandError" &&
          rejectedError.commandId === "cmd:live:create-again" &&
          rejectedError.commandType === "thread.create",
        `exit=${Exit.isFailure(rejected) ? JSON.stringify(rejectedError) : "success"}`,
      );

      const archived = yield* client["orchestration.dispatchCommand"](
        liveCommand({ type: "thread.archive", commandId: "cmd:live:archive", threadId: LIVE_THREAD }),
      );
      const removedDelta = yield* waitFor(
        (item) => item.kind === "thread.removed" && item.threadId === LIVE_THREAD,
      );
      record(
        "live thread.removed on archive",
        "archiving streams thread.removed for the thread at the archive's sequence",
        removedDelta?.sequence === archived.sequence,
        `archived=${JSON.stringify(archived)} delta=${JSON.stringify(removedDelta)}`,
      );

      const project = yield* client["projects.mutate"]({
        type: "project.create",
        commandId: "cmd:live:project",
        projectId: LIVE_PROJECT,
        title: "Live project",
        workspaceRoot: "/tmp/t3-live-project",
      });
      record(
        "projects.mutate project.create",
        "answers the Project (decoded by the TS Project schema)",
        project.id === LIVE_PROJECT && project.title === "Live project",
        JSON.stringify(project).slice(0, 300),
      );
      const eventRow = (commandId: string) =>
        queryDb(
          "SELECT sequence, correlation_id, causation_event_id, typeof(causation_event_id) AS causation_type FROM orchestration_events WHERE command_id = ? ORDER BY sequence DESC LIMIT 1",
          commandId,
        )[0];
      const projectEvent = eventRow("cmd:live:project");
      const projectDelta = yield* waitFor(
        (item) => item.kind === "project.updated" && item.project.id === LIVE_PROJECT,
      );
      record(
        "live project.updated delta",
        "projects.mutate project.create streams project.updated (OrchestrationV2ShellStreamItem) at the committed sequence",
        projectDelta !== undefined && projectDelta.sequence === projectEvent?.sequence,
        `delta=${JSON.stringify(projectDelta)?.slice(0, 200)} event=${JSON.stringify(projectEvent)}`,
      );
      record(
        "project event ids are plain SQL text",
        "orchestration_events.correlation_id is unquoted text or NULL and causation_event_id is SQL NULL, never the JSON text \"null\"",
        projectEvent !== undefined &&
          projectEvent.causation_type === "null" &&
          (projectEvent.correlation_id === null ||
            (projectEvent.correlation_id !== "null" && !String(projectEvent.correlation_id).startsWith('"'))),
        JSON.stringify(projectEvent),
      );
      const cleared = yield* client["projects.mutate"]({
        type: "project.update",
        commandId: "cmd:live:project-favicon",
        projectId: LIVE_PROJECT,
        faviconPath: null,
      });
      const clearedEvent = eventRow("cmd:live:project-favicon");
      const clearedDelta = yield* waitFor(
        (item) => item.kind === "project.updated" && item.sequence === clearedEvent?.sequence,
      );
      record(
        "project.update faviconPath null",
        "an explicit faviconPath: null clears the favicon and streams project.updated",
        cleared.id === LIVE_PROJECT && cleared.faviconPath === null && clearedDelta !== undefined,
        `project=${JSON.stringify(cleared).slice(0, 200)} delta=${JSON.stringify(clearedDelta)?.slice(0, 120)}`,
      );
      yield* client["projects.mutate"]({
        type: "project.create",
        commandId: "cmd:live:project-2",
        projectId: `${LIVE_PROJECT}-2`,
        title: "Live project 2",
        workspaceRoot: "/tmp/t3-live-project-2",
      });
      const duplicate = yield* Effect.exit(
        client["projects.mutate"]({
          type: "project.update",
          commandId: "cmd:live:project-dup",
          projectId: `${LIVE_PROJECT}-2`,
          workspaceRoot: "/tmp/t3-live-project",
        }),
      );
      const duplicateError: any = Exit.isFailure(duplicate) ? Cause.squash(duplicate.cause) : null;
      record(
        "project.update rejects a duplicate workspaceRoot",
        "moving a project onto another active project's root fails with the TS conflict message",
        String(duplicateError?.message ?? "").includes(
          `Active project '${LIVE_PROJECT}' already exists for workspace root '/tmp/t3-live-project'.`,
        ),
        `exit=${Exit.isFailure(duplicate) ? JSON.stringify(duplicateError) : "success"}`,
      );
      const resumed: any[] = Array.from(
        yield* Stream.runCollect(
          client["orchestration.subscribeShell"]({
            afterSequence: head,
            requestCompletionMarker: true,
          }).pipe(Stream.takeUntil((item: any) => item.kind === "synchronized")),
        ),
      );
      record(
        "subscribeShell resume replays project deltas",
        "afterSequence at the pre-dispatch head replays the project.updated items in sequence order",
        resumed.some(
          (item) => item.kind === "project.updated" && item.sequence === projectEvent?.sequence,
        ) &&
          resumed
            .filter((item) => typeof item.sequence === "number")
            .every((item, index, all) => index === 0 || all[index - 1].sequence < item.sequence),
        `kinds=${resumed.map((item) => `${item.kind}@${item.sequence ?? "-"}`).join(",")}`,
      );

      yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "thread.create",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:live:create-doomed",
          threadId: `${LIVE_THREAD}-doomed`,
          projectId: PROJECT_IDS[0],
          title: "Doomed",
          modelSelection: { instanceId: "codex", model: "gpt-5" },
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: null,
        }),
      );
      const deleted = yield* client["orchestration.dispatchCommand"](
        liveCommand({ type: "thread.delete", commandId: "cmd:live:delete", threadId: `${LIVE_THREAD}-doomed` }),
      );
      const deleteEvents = queryDb(
        "SELECT COUNT(*) AS n FROM orchestration_events WHERE command_id = ?",
        "cmd:live:delete",
      )[0]?.n;
      const deleteEffects = queryDb(
        "SELECT COUNT(*) AS n FROM orchestration_v2_effect_outbox WHERE command_id = ?",
        "cmd:live:delete",
      )[0]?.n;
      record(
        "dispatchCommand thread.delete",
        "a command with fewer events than effects plans and commits (event and effect ids are allocated separately)",
        typeof deleted.sequence === "number" && deleteEvents >= 1 && deleteEffects > deleteEvents,
        `result=${JSON.stringify(deleted)} events=${deleteEvents} effects=${deleteEffects}`,
      );
      const fork = yield* Effect.exit(
        client["orchestration.dispatchCommand"](
          liveCommand({
            type: "thread.fork",
            createdBy: "user",
            creationSource: "web",
            commandId: "cmd:live:fork",
            sourceThreadId: THREAD_IDS[1],
            targetThreadId: `${LIVE_THREAD}-fork`,
            sourcePoint: { type: "latest_stable" },
          }),
        ),
      );
      const forkError: any = Exit.isFailure(fork) ? Cause.squash(fork.cause) : null;
      // Schema.Defect decodes the cause into a plain Error, so its tag is read off the wire.
      const forkWire = yield* Effect.promise(() =>
        rawRpc(
          restartPort,
          Redacted.value(liveTicket.ticket),
          [
            request("fork-raw", "orchestration.dispatchCommand", {
              type: "thread.fork",
              createdBy: "user",
              creationSource: "web",
              commandId: "cmd:live:fork-raw",
              sourceThreadId: THREAD_IDS[1],
              targetThreadId: `${LIVE_THREAD}-fork`,
              sourcePoint: { type: "latest_stable" },
            }),
          ],
          1,
        ),
      );
      const forkFailure = forkWire.find((message) => message.requestId === "fork-raw")?.exit
        ?.cause?.[0]?.error;
      const forkReceipts = queryDb(
        "SELECT COUNT(*) AS n FROM orchestration_command_receipts WHERE command_id IN (?, ?)",
        "cmd:live:fork",
        "cmd:live:fork-raw",
      )[0]?.n;
      record(
        "unsupported command commits nothing",
        "thread.fork answers OrchestrationV2DispatchCommandError caused by OrchestratorReducerUnsupportedError and stores no receipt",
        forkError?._tag === "OrchestrationV2DispatchCommandError" &&
          forkFailure?._tag === "OrchestrationV2DispatchCommandError" &&
          forkFailure?.cause?._tag === "OrchestratorReducerUnsupportedError" &&
          forkReceipts === 0,
        `typed=${forkError?._tag} wire=${JSON.stringify(forkFailure)?.slice(0, 240)} receipts=${forkReceipts}`,
      );
      yield* Fiber.interrupt(shellFiber);
    }),
  );
  const liveSessionId = (await sessionState(restartPort, fullAfterRestart.access_token)).state.sessionId;
  const connectedRow = queryDb(
    "SELECT last_connected_at FROM auth_sessions WHERE session_id = ?",
    liveSessionId,
  )[0];
  record(
    "WebSocket connect stamps last_connected_at",
    "after the live socket the session row carries a last_connected_at instant",
    typeof connectedRow?.last_connected_at === "string" &&
      !Number.isNaN(Date.parse(connectedRow.last_connected_at)),
    JSON.stringify(connectedRow),
  );

  // One more restart: the next server reads what the live dispatches committed.
  process.kill(restartedServer.pid, "SIGTERM");
  const restartedExit = await waitExit(restartedServer, 15_000);
  // Review 2B P1-3: while no server runs, the TS ProjectionStore forks thread-two at its run, then
  // answers getThreadProjection for the fork as the reference the Rust read must match.
  const FORK_THREAD = "thread-fork-e2e";
  let tsDanglingSourceFails = false;
  const projectionCodec = Schema.toCodecJson(v2.OrchestrationV2ThreadProjection);
  const tsForkReference: Json = await Effect.runPromise(
    Effect.gen(function* () {
      const projections = yield* ProjectionStore.ProjectionStoreV2;
      const sql = yield* SqlClient.SqlClient;
      // thread-three is archived and not itself forked; thread-two's sampled forkedFrom names a
      // thread that does not exist, which the dangling-source check below covers.
      const source = yield* projections.getThreadProjection(THREAD_IDS[2]);
      const createdAt = DateTime.makeUnsafe(iso(70));
      yield* sql.withTransaction(
        projections.apply({
          id: "event:fork-e2e:created",
          threadId: FORK_THREAD,
          occurredAt: createdAt,
          type: "thread.created",
          payload: {
            ...source.thread,
            id: FORK_THREAD,
            title: "Forked E2E",
            forkedFrom: { type: "run", threadId: THREAD_IDS[2], runId: `run:${THREAD_IDS[2]}:1` },
            lineage: { parentThreadId: null, relationshipToParent: null, rootThreadId: FORK_THREAD },
            archivedAt: null,
            deletedAt: null,
            settledOverride: null,
            settledAt: null,
            createdAt,
            updatedAt: createdAt,
          },
        }),
      );
      const forked = yield* projections.getThreadProjection(FORK_THREAD);
      const dangling = yield* Effect.exit(projections.getThreadProjection(THREAD_IDS[1]));
      tsDanglingSourceFails = Exit.isFailure(dangling);
      return wire(Schema.encodeUnknownSync(projectionCodec)(forked).visibleTurnItems);
    }).pipe(
      Effect.provide(
        Layer.mergeAll(ProjectStore.layer, ProjectionStore.layer, OrchestrationEventStoreModule.layer).pipe(
          Layer.provideMerge(NodeSqliteClient.layer({ filename: dbPath })),
          Layer.provide(Digest.layerWebCrypto),
        ),
      ),
      Effect.scoped,
    ),
  );
  {
    const db = new NodeSQLite.DatabaseSync(dbPath);
    db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    db.close();
  }
  const thirdPort = await freePort();
  const thirdServer = await spawnServer(thirdPort);
  await waitListening(thirdServer, thirdPort);
  const thirdTicket = await mintTicket(thirdPort, fullAfterRestart.access_token);
  await withClient(thirdPort, Redacted.value(thirdTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const archivedSnapshot = yield* client["orchestration.getArchivedShellSnapshot"]({});
      const first: any = Array.from(
        yield* Stream.runCollect(client["orchestration.subscribeShell"]({}).pipe(Stream.take(1))),
      )[0];
      const archivedLive = archivedSnapshot.threads.find((thread: any) => thread.id === LIVE_THREAD);
      const projectIds = (first?.snapshot?.projects ?? []).map((project: any) => project.id);
      record(
        "live writes survive a restart",
        "after SIGTERM and a new server: the archived live thread keeps its new title and the new project is in the shell snapshot",
        restartedExit === 0 &&
          archivedLive?.title === "Live E2E renamed" &&
          projectIds.includes(LIVE_PROJECT),
        `exit=${restartedExit} archived=${JSON.stringify(archivedLive)?.slice(0, 160)} projects=${projectIds.join(",")}`,
      );
      const dangling = yield* Effect.exit(
        client["orchestration.getThreadProjection"]({ threadId: THREAD_IDS[1] }),
      );
      const danglingError: any = Exit.isFailure(dangling) ? Cause.squash(dangling.cause) : null;
      record(
        "getThreadProjection with a missing fork source fails like TS",
        "thread-two's forkedFrom names a thread with no projection: TS ProjectionStore fails, Rust answers OrchestrationV2GetThreadProjectionError",
        tsDanglingSourceFails && danglingError?._tag === "OrchestrationV2GetThreadProjectionError",
        `ts=${tsDanglingSourceFails} rust=${JSON.stringify(danglingError)?.slice(0, 200)}`,
      );
      const forked = yield* client["orchestration.getThreadProjection"]({ threadId: FORK_THREAD });
      const rustVisible = wire(Schema.encodeUnknownSync(projectionCodec)(forked).visibleTurnItems);
      const kinds = (rustVisible as any[]).map((row) => `${row.visibility}:${row.item.type}`);
      record(
        "getThreadProjection of a forked thread",
        "visibleTurnItems equal the TS ProjectionStore answer: inherited parent items, then the synthetic turn-item:fork divider, then local items",
        eqJson(rustVisible, tsForkReference) &&
          kinds.some((kind) => kind.startsWith("inherited:")) &&
          (rustVisible as any[]).some(
            (row) =>
              row.visibility === "synthetic" &&
              row.item.id === `turn-item:fork:${FORK_THREAD}` &&
              row.item.source.threadId === THREAD_IDS[2],
          ),
        `rust=${kinds.join(",")} ts=${(tsForkReference as any[]).map((row) => `${row.visibility}:${row.item.type}`).join(",")}${
          eqJson(rustVisible, tsForkReference)
            ? ""
            : ` firstDiff=${JSON.stringify((rustVisible as any[]).find((row, index) => !eqJson(row, (tsForkReference as any[])[index])))?.slice(0, 300)} vs ${JSON.stringify((tsForkReference as any[]).find((row, index) => !eqJson(row, (rustVisible as any[])[index])))?.slice(0, 300)}`
        }`,
      );
    }),
  );
  // ---------------------------------------------------------------------------
  // Wave 3A: a live Replay (dev) turn through the EffectWorker, PTY terminals, VCS, and
  // workspace files, each answered by Rust and decoded by the real TS client.
  // ---------------------------------------------------------------------------
  const wave3aRoot = NodeFS.mkdtempSync(NodePath.join(t3Home, "wave3a-"));
  const narrow3a = await exchangeToken(thirdPort, authContracts.AuthOrchestrationReadScope);
  const narrow3aTicket = await mintTicket(thirdPort, narrow3a.access_token);
  await withClient(thirdPort, Redacted.value(narrow3aTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const denied = yield* Effect.result(
        client["terminal.open"]({ threadId: "t-narrow", terminalId: "term-1", cwd: wave3aRoot }),
      );
      record(
        "narrow token terminal.open refused",
        "EnvironmentAuthorizationError equal to TS rpcAuthorizationError(terminal:operate)",
        Result.isFailure(denied) &&
          eqJson(wire(denied.failure), {
            _tag: "EnvironmentAuthorizationError",
            message: "The authenticated token is missing required scope: terminal:operate.",
            ...authContracts.authScopeRequiredResponse(authContracts.AuthTerminalOperateScope),
          }),
        `error=${Result.isFailure(denied) ? JSON.stringify(denied.failure) : "succeeded"}`,
      );
      const writeDenied = yield* Effect.result(
        client["projects.writeFile"]({ cwd: wave3aRoot, relativePath: "x.txt", contents: "x" }),
      );
      record(
        "narrow token projects.writeFile refused",
        "EnvironmentAuthorizationError for filesystem:write",
        Result.isFailure(writeDenied) &&
          (writeDenied.failure as any)._tag === "EnvironmentAuthorizationError",
        `error=${Result.isFailure(writeDenied) ? JSON.stringify(writeDenied.failure) : "succeeded"}`,
      );
    }),
  );
  const full3a = await exchangeToken(thirdPort);
  const full3aTicket = await mintTicket(thirdPort, full3a.access_token);
  await withClient(thirdPort, Redacted.value(full3aTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      // --- Live turn: dispatch -> reducer -> EventSink -> EffectWorker -> t3-provider replay.
      const TURN_THREAD = "thread-replay-turn-e2e";
      const TURN_TEXT = "Hello from the TS client";
      const items: any[] = [];
      const synced = yield* Deferred.make();
      yield* Effect.forkChild(
        client["orchestration.subscribeShell"]({ requestCompletionMarker: true }).pipe(
          Stream.runForEach((item: any) =>
            Effect.sync(() => items.push(item)).pipe(
              Effect.andThen(
                item.kind === "synchronized" ? Deferred.succeed(synced, undefined) : Effect.void,
              ),
            ),
          ),
        ),
      );
      yield* Deferred.await(synced).pipe(Effect.timeout("10 seconds"));
      const waitFor = (predicate: (item: any) => boolean, tries = 200) =>
        Effect.gen(function* () {
          for (let attempt = 0; attempt < tries; attempt++) {
            const found = items.find(predicate);
            if (found !== undefined) return found;
            yield* Effect.sleep("50 millis");
          }
          return undefined;
        });
      yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "thread.create",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:replay:create",
          threadId: TURN_THREAD,
          projectId: PROJECT_IDS[0],
          title: "Replay turn E2E",
          modelSelection: { instanceId: "devReplay", model: "showcase" },
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: null,
        }),
      );
      const dispatched = yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "message.dispatch",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:replay:message",
          threadId: TURN_THREAD,
          messageId: "message-replay-e2e",
          text: TURN_TEXT,
          attachments: [],
          dispatchMode: { type: "start_immediately" },
        }),
      );
      const runningDelta = yield* waitFor(
        (item) =>
          item.kind === "thread.updated" &&
          item.thread.id === TURN_THREAD &&
          item.sequence > dispatched.sequence &&
          item.thread.activityRunStatus === "running",
      );
      const completedDelta = yield* waitFor(
        (item) =>
          item.kind === "thread.updated" &&
          item.thread.id === TURN_THREAD &&
          item.sequence > dispatched.sequence &&
          item.thread.activeRunId === null &&
          item.thread.latestRunCompletedAt !== null,
      );
      const providerDeltas = items.filter(
        (item) =>
          item.kind === "thread.updated" &&
          item.thread.id === TURN_THREAD &&
          item.sequence > dispatched.sequence,
      );
      record(
        "live turn: subscribeShell streams the provider run",
        "message.dispatch -> EffectWorker claims provider-turn.start -> t3-provider replay commits through the EventSink; the open stream receives running and settled thread.updated deltas past the dispatch sequence",
        runningDelta !== undefined && completedDelta !== undefined && providerDeltas.length >= 3,
        `dispatch=${dispatched.sequence} deltas=${providerDeltas.length} running=${runningDelta !== undefined} completed=${JSON.stringify(completedDelta?.thread ?? null)?.slice(0, 300)}`,
      );
      const turnProjection = yield* client["orchestration.getThreadProjection"]({
        threadId: TURN_THREAD,
      });
      const assistant = (turnProjection.turnItems ?? []).find(
        (item: any) => item.type === "assistant_message",
      );
      const run = (turnProjection.runs ?? [])[0];
      record(
        "live turn: getThreadProjection shows the completed assistant message",
        "the decoded OrchestrationV2ThreadProjection has the run completed and the replayed assistant reply",
        run?.status === "completed" &&
          assistant?.status === "completed" &&
          assistant?.text === `Replay (dev) received: ${TURN_TEXT}`,
        `run=${run?.status} assistant=${JSON.stringify(assistant)?.slice(0, 300)}`,
      );

      // --- Terminal PTY.
      const TERM = { threadId: "thread-pty-e2e", terminalId: "term-e2e" };
      const opened = yield* client["terminal.open"]({ ...TERM, cwd: wave3aRoot, cols: 100, rows: 30 });
      record(
        "terminal.open",
        "answers a TerminalSessionSnapshot: running, a pid, the requested grid",
        opened.status === "running" && typeof opened.pid === "number" && opened.cwd === wave3aRoot,
        JSON.stringify({ ...opened, history: undefined }),
      );
      const termEvents: any[] = [];
      const observeFiber = yield* Effect.forkChild(
        client["terminal.observe"](TERM).pipe(
          Stream.runForEach((event: any) => Effect.sync(() => termEvents.push(event))),
        ),
      );
      const waitTerm = (predicate: (event: any) => boolean) =>
        Effect.gen(function* () {
          for (let attempt = 0; attempt < 200; attempt++) {
            const found = termEvents.find(predicate);
            if (found !== undefined) return found;
            yield* Effect.sleep("50 millis");
          }
          return undefined;
        });
      const observedSnapshot = yield* waitTerm((event) => event.type === "snapshot");
      yield* client["terminal.write"]({ ...TERM, data: "echo T3_RUST_PTY_$((40+2))_OK\n" });
      const echoed = yield* waitTerm(
        (event) => event.type === "output" && String(event.data).includes("T3_RUST_PTY_42_OK"),
      );
      record(
        "terminal.observe + terminal.write",
        "observe opens with a snapshot, then the shell's evaluated echo arrives as an output event",
        observedSnapshot !== undefined && echoed !== undefined,
        `events=${termEvents.map((event) => event.type).join(",").slice(0, 200)}`,
      );
      yield* client["terminal.resize"]({ ...TERM, cols: 132, rows: 40 });
      const resized = yield* waitTerm((event) => event.type === "activity" && event.cols === 132);
      record(
        "terminal.resize",
        "the shared grid change arrives as an activity event with cols/rows",
        resized?.rows === 40,
        JSON.stringify(resized),
      );
      yield* client["terminal.clear"](TERM);
      const cleared = yield* waitTerm((event) => event.type === "cleared");
      const attached: any = Array.from(
        yield* Stream.runCollect(client["terminal.attach"]({ ...TERM }).pipe(Stream.take(1))),
      )[0];
      record(
        "terminal.clear + terminal.attach",
        "clear streams a cleared event; a new attach answers a snapshot whose history no longer holds the echo",
        cleared !== undefined &&
          attached?.type === "snapshot" &&
          !String(attached.snapshot.history).includes("T3_RUST_PTY_42_OK"),
        JSON.stringify({ cleared, attached: attached?.type, history: attached?.snapshot?.history?.slice(0, 80) }),
      );
      yield* client["terminal.close"]({ ...TERM });
      const closed = yield* waitTerm((event) => event.type === "closed" || event.type === "exited");
      let pidGone = false;
      for (let attempt = 0; attempt < 100 && !pidGone; attempt++) {
        try {
          process.kill(opened.pid, 0);
          yield* Effect.sleep("50 millis");
        } catch {
          pidGone = true;
        }
      }
      record(
        "terminal.close",
        "the stream ends the session and the shell's pid no longer exists (no orphan)",
        closed !== undefined && pidGone,
        `closed=${JSON.stringify(closed)} pidGone=${pidGone}`,
      );
      yield* Fiber.interrupt(observeFiber);
      const writeAfterClose = yield* Effect.result(client["terminal.write"]({ ...TERM, data: "x" }));
      record(
        "terminal.write after close fails typed",
        "a closed terminal answers a TerminalError, decoded by the TS client",
        Result.isFailure(writeAfterClose) &&
          String((writeAfterClose.failure as any)._tag).startsWith("Terminal"),
        Result.isFailure(writeAfterClose) ? JSON.stringify(writeAfterClose.failure) : "succeeded",
      );

      // --- VCS on a temp repository.
      const repo = NodePath.join(wave3aRoot, "repo");
      NodeFS.mkdirSync(repo);
      yield* client["vcs.init"]({ cwd: repo });
      const gitEnv = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" };
      const git = (...gitArgs: string[]) =>
        NodeChildProcess.execFileSync("git", ["-C", repo, ...gitArgs], { env: gitEnv }).toString();
      git("config", "user.email", "e2e@t3.invalid");
      git("config", "user.name", "T3 E2E");
      NodeFS.writeFileSync(NodePath.join(repo, "README.md"), "hello\n");
      git("add", "README.md");
      git("commit", "-m", "initial");
      NodeFS.writeFileSync(NodePath.join(repo, "dirty.txt"), "dirty\n");
      const status = yield* client["vcs.refreshStatus"]({ cwd: repo });
      record(
        "vcs.init + vcs.refreshStatus",
        "init makes a repository; refreshStatus decodes as VcsRefreshStatusResult and reports the untracked file",
        git("rev-parse", "--is-inside-work-tree").trim() === "true" &&
          JSON.stringify(status).includes("dirty.txt"),
        JSON.stringify(status).slice(0, 400),
      );
      const refreshedBranch = yield* Effect.exit(client["vcs.refreshBranch"]({ cwd: repo }));
      record(
        "vcs.refreshBranch",
        "answers void (Schema.Void) for a repository",
        Exit.isSuccess(refreshedBranch),
        JSON.stringify(refreshedBranch).slice(0, 200),
      );
      const createdRef = yield* client["vcs.createRef"]({ cwd: repo, refName: "feature/e2e" });
      const refs = yield* client["vcs.listRefs"]({ cwd: repo });
      const refNames = JSON.stringify(refs);
      record(
        "vcs.createRef + vcs.listRefs",
        "the new branch is created and listed",
        refNames.includes("feature/e2e") && createdRef !== undefined,
        `${JSON.stringify(createdRef)} ${refNames.slice(0, 300)}`,
      );
      yield* client["vcs.switchRef"]({ cwd: repo, refName: "feature/e2e" });
      record(
        "vcs.switchRef",
        "HEAD moves to the switched branch",
        git("rev-parse", "--abbrev-ref", "HEAD").trim() === "feature/e2e",
        git("rev-parse", "--abbrev-ref", "HEAD").trim(),
      );
      const worktree = yield* client["vcs.createWorktree"]({
        cwd: repo,
        refName: "feature/e2e",
        newRefName: "feature/e2e-wt",
        path: null,
      });
      const worktreePath: string = worktree?.worktree?.path ?? worktree?.path;
      const listedAfterAdd = git("worktree", "list", "--porcelain");
      yield* client["vcs.removeWorktree"]({ cwd: repo, path: worktreePath, force: true });
      const listedAfterRemove = git("worktree", "list", "--porcelain");
      record(
        "vcs.createWorktree + vcs.removeWorktree",
        "a managed worktree is added on the new branch, then removed",
        typeof worktreePath === "string" &&
          listedAfterAdd.includes(worktreePath) &&
          !listedAfterRemove.includes(worktreePath),
        `${JSON.stringify(worktree)?.slice(0, 300)}`,
      );
      // vcs.pull: a bare remote, a second clone pushes a commit, Rust fast-forwards the first.
      const bare = NodePath.join(wave3aRoot, "remote.git");
      NodeChildProcess.execFileSync("git", ["init", "--quiet", "--bare", bare], { env: gitEnv });
      git("remote", "add", "origin", bare);
      git("push", "--quiet", "-u", "origin", "feature/e2e");
      const clone = NodePath.join(wave3aRoot, "clone");
      NodeChildProcess.execFileSync("git", ["clone", "--quiet", "-b", "feature/e2e", bare, clone], { env: gitEnv });
      const inClone = (...gitArgs: string[]) =>
        NodeChildProcess.execFileSync("git", ["-C", clone, ...gitArgs], { env: gitEnv }).toString();
      inClone("config", "user.email", "e2e@t3.invalid");
      inClone("config", "user.name", "T3 E2E");
      NodeFS.writeFileSync(NodePath.join(clone, "upstream.txt"), "from the remote\n");
      inClone("add", "upstream.txt");
      inClone("commit", "--quiet", "-m", "upstream change");
      inClone("push", "--quiet", "origin", "feature/e2e");
      const pulled = yield* client["vcs.pull"]({ cwd: repo });
      const upToDate = yield* client["vcs.pull"]({ cwd: repo });
      record(
        "vcs.pull",
        "fast-forwards from the upstream (VcsPullResult pulled), then answers skipped_up_to_date",
        pulled.status === "pulled" &&
          pulled.refName === "feature/e2e" &&
          upToDate.status === "skipped_up_to_date" &&
          NodeFS.existsSync(NodePath.join(repo, "upstream.txt")),
        `${JSON.stringify(pulled)} ${JSON.stringify(upToDate)}`,
      );
      const injected = yield* Effect.result(
        client["vcs.createRef"]({ cwd: repo, refName: "--upload-pack=touch /tmp/pwned" }),
      );
      record(
        "vcs.createRef argument injection rejected",
        "a ref starting with `-` answers GitCommandError and creates nothing",
        Result.isFailure(injected) &&
          (injected.failure as any)._tag === "GitCommandError" &&
          !git("for-each-ref", "--format=%(refname)").includes("upload-pack"),
        Result.isFailure(injected) ? JSON.stringify(injected.failure).slice(0, 300) : "succeeded",
      );

      // --- Workspace files and filesystem.
      const workspace = NodePath.join(wave3aRoot, "workspace");
      NodeFS.mkdirSync(NodePath.join(workspace, "src"), { recursive: true });
      NodeFS.writeFileSync(NodePath.join(workspace, "src", "main.rs"), "fn main() { println!(\"needle\"); }\n");
      // projects.writeFile only writes inside a known workspace (TS KnownWorkspaces).
      yield* client["projects.mutate"]({
        type: "project.create",
        commandId: "cmd:wave3a:workspace",
        projectId: "project-wave3a-workspace",
        title: "Wave 3A workspace",
        workspaceRoot: workspace,
      });
      const written = yield* client["projects.writeFile"]({
        cwd: workspace,
        relativePath: "notes/hello.txt",
        contents: "hello needle\n",
      });
      const read = yield* client["projects.readFile"]({ cwd: workspace, relativePath: "notes/hello.txt" });
      record(
        "projects.writeFile + projects.readFile",
        "a file written through Rust reads back with the same contents",
        NodeFS.readFileSync(NodePath.join(workspace, "notes", "hello.txt"), "utf8") === "hello needle\n" &&
          JSON.stringify(read).includes("hello needle"),
        `${JSON.stringify(written)} ${JSON.stringify(read).slice(0, 200)}`,
      );
      const listed = yield* client["projects.listEntries"]({ cwd: workspace });
      const searched = yield* client["projects.searchEntries"]({ cwd: workspace, query: "main", limit: 10 });
      const contents = yield* client["projects.searchContents"]({
        cwd: workspace,
        query: "needle",
        limit: 10,
        caseSensitive: false,
        wholeWord: false,
        useRegex: false,
      });
      record(
        "projects.listEntries + searchEntries + searchContents",
        "entries list both files, the path search finds src/main.rs, content search finds both needles",
        listed.entries.some((entry: any) => entry.path === "src/main.rs") &&
          searched.entries.some((entry: any) => entry.path === "src/main.rs") &&
          contents.matches.length === 2,
        `${JSON.stringify(listed).slice(0, 200)} ${JSON.stringify(searched).slice(0, 120)} ${contents.matches.length}`,
      );
      NodeChildProcess.execFileSync("git", ["init", "--quiet", workspace], { env: gitEnv });
      NodeFS.writeFileSync(NodePath.join(workspace, ".gitignore"), ".env\nnode_modules/\n");
      NodeFS.writeFileSync(NodePath.join(workspace, ".env"), "SECRET=1\n");
      NodeFS.mkdirSync(NodePath.join(workspace, "node_modules", "pkg"), { recursive: true });
      NodeFS.writeFileSync(NodePath.join(workspace, "node_modules", "pkg", "index.js"), "x\n");
      const ignored = yield* client["projects.listIgnoredFiles"]({ cwd: workspace });
      const ignoredListing = yield* client["projects.listEntries"]({ cwd: workspace });
      record(
        "projects.listIgnoredFiles",
        "lists the ignored .env with its byteLength and leaves the wholly ignored node_modules out; listEntries hides it",
        ignored.files.some((file: any) => file.path === ".env" && file.byteLength === 9) &&
          !ignored.files.some((file: any) => String(file.path).startsWith("node_modules")) &&
          !ignoredListing.entries.some((entry: any) => entry.path === ".env"),
        `${JSON.stringify(ignored).slice(0, 200)}`,
      );
      const browsed = yield* client["filesystem.browse"]({ partialPath: `${workspace}/` });
      const metadata = yield* client["filesystem.getMetadata"]({
        paths: [NodePath.join(workspace, "notes", "hello.txt"), NodePath.join(workspace, "missing")],
      });
      record(
        "filesystem.browse + filesystem.getMetadata",
        "browse lists the workspace folders; metadata answers a file with its byteLength and null for a missing path",
        browsed.entries.some((entry: any) => entry.name === "src") &&
          metadata.entries[0]?.kind === "file" &&
          metadata.entries[0]?.byteLength === 13 &&
          metadata.entries[1] === null,
        `${JSON.stringify(browsed).slice(0, 200)} ${JSON.stringify(metadata)}`,
      );
      const traversalRead = yield* Effect.result(
        client["projects.readFile"]({ cwd: workspace, relativePath: "../../../../etc/passwd" }),
      );
      const traversalWrite = yield* Effect.result(
        client["projects.writeFile"]({ cwd: workspace, relativePath: "../escaped.txt", contents: "x" }),
      );
      NodeFS.symlinkSync("/etc", NodePath.join(workspace, "etc-link"));
      const symlinkRead = yield* Effect.result(
        client["projects.readFile"]({ cwd: workspace, relativePath: "etc-link/passwd" }),
      );
      record(
        "projects path traversal rejected",
        "`../../etc/passwd`, a `../` write and a symlink out of the workspace answer typed errors and touch nothing",
        Result.isFailure(traversalRead) &&
          (traversalRead.failure as any)._tag === "ProjectReadFileError" &&
          Result.isFailure(traversalWrite) &&
          (traversalWrite.failure as any)._tag === "ProjectWriteFileError" &&
          Result.isFailure(symlinkRead) &&
          !NodeFS.existsSync(NodePath.join(wave3aRoot, "escaped.txt")),
        `${Result.isFailure(traversalRead) ? JSON.stringify(traversalRead.failure).slice(0, 160) : "read succeeded"} | ${
          Result.isFailure(symlinkRead) ? "symlink rejected" : "symlink read succeeded"
        }`,
      );

      // --- Review 3A hardening: each check below failed against 3302f777e3.
      // P0-1 / P0-2: `.git` through a workspace-internal symlink, and an unregistered cwd.
      NodeFS.symlinkSync(".git", NodePath.join(workspace, "gitlink"));
      const gitConfigBefore = NodeFS.readFileSync(NodePath.join(workspace, ".git", "config"), "utf8");
      const gitlinkWrite = yield* Effect.result(
        client["projects.writeFile"]({ cwd: workspace, relativePath: "gitlink/config", contents: "pwned\n" }),
      );
      const unregistered = NodePath.join(wave3aRoot, "unregistered");
      NodeFS.mkdirSync(unregistered);
      const unregisteredWrite = yield* Effect.result(
        client["projects.writeFile"]({ cwd: unregistered, relativePath: "x.txt", contents: "x" }),
      );
      record(
        "projects.writeFile rejects gitlink -> .git and an unregistered cwd",
        "a write through a workspace symlink to .git answers ProjectWriteFileError and leaves .git/config untouched; a cwd outside every known workspace answers workspace_path_outside_root and creates nothing",
        Result.isFailure(gitlinkWrite) &&
          (gitlinkWrite.failure as any)._tag === "ProjectWriteFileError" &&
          NodeFS.readFileSync(NodePath.join(workspace, ".git", "config"), "utf8") === gitConfigBefore &&
          Result.isFailure(unregisteredWrite) &&
          (unregisteredWrite.failure as any)._tag === "ProjectWriteFileError" &&
          (unregisteredWrite.failure as any).failure === "workspace_path_outside_root" &&
          !NodeFS.existsSync(NodePath.join(unregistered, "x.txt")),
        `gitlink=${Result.isFailure(gitlinkWrite) ? JSON.stringify(gitlinkWrite.failure).slice(0, 160) : "succeeded"} unregistered=${
          Result.isFailure(unregisteredWrite) ? JSON.stringify(unregisteredWrite.failure).slice(0, 160) : "succeeded"
        }`,
      );
      // P0-3 / P0-4 / P2-1: symlink exfiltration, NUL binary files, wholeWord on multi-byte text.
      NodeFS.writeFileSync(NodePath.join(wave3aRoot, "outside-secret.txt"), "needle exfiltrated\n");
      NodeFS.symlinkSync(NodePath.join(wave3aRoot, "outside-secret.txt"), NodePath.join(workspace, "leak.txt"));
      NodeFS.writeFileSync(NodePath.join(workspace, "blob.bin"), "needle\0binary\n");
      NodeFS.writeFileSync(NodePath.join(workspace, "uni.txt"), "éé needle world\n");
      const wholeWord = yield* Effect.result(
        client["projects.searchContents"]({
          cwd: workspace,
          query: "needle",
          limit: 50,
          caseSensitive: false,
          wholeWord: true,
          useRegex: false,
        }),
      );
      const wordMatches: any[] = Result.isSuccess(wholeWord) ? wholeWord.success.matches : [];
      const uniMatch = wordMatches.find((match) => match.path === "uni.txt");
      record(
        "projects.searchContents: no symlink exfiltration, no binary, no wholeWord panic",
        "the external symlink and the NUL file are skipped, and wholeWord on \"éé needle world\" answers the UTF-16 range 3..9 instead of panicking the server",
        Result.isSuccess(wholeWord) &&
          !wordMatches.some((match) => match.path === "leak.txt" || match.path === "blob.bin") &&
          eqJson(uniMatch?.matchRanges, [{ start: 3, end: 9 }]),
        Result.isSuccess(wholeWord)
          ? JSON.stringify(wordMatches.map((match) => [match.path, match.matchRanges]))
          : JSON.stringify(wholeWord.failure).slice(0, 200),
      );
      // P0-3 / P1-8 / P1-9 / P1-10: listEntries, browse and getMetadata.
      const rootListing = yield* Effect.result(
        client["projects.listEntries"]({ cwd: workspace, directoryPath: "" }),
      );
      const gitListing = yield* Effect.result(
        client["projects.listEntries"]({ cwd: workspace, directoryPath: ".git" }),
      );
      const gitlinkListing = yield* Effect.result(
        client["projects.listEntries"]({ cwd: workspace, directoryPath: "gitlink" }),
      );
      const rootEntries: any[] = Result.isSuccess(rootListing) ? rootListing.success.entries : [];
      const srcEntry = rootEntries.find((entry) => entry.path === "src");
      record(
        "projects.listEntries: root via \"\", .git and gitlink refused, ignored omitted",
        "directoryPath \"\" lists the root's children, .git and a symlink to it fail, and a non-ignored entry carries no ignored key",
        Result.isSuccess(rootListing) &&
          srcEntry !== undefined &&
          !("ignored" in srcEntry) &&
          Result.isFailure(gitListing) &&
          Result.isFailure(gitlinkListing),
        `root=${JSON.stringify(rootEntries).slice(0, 200)} git=${Result.isFailure(gitListing)} gitlink=${Result.isFailure(gitlinkListing)}`,
      );
      NodeFS.symlinkSync(NodePath.join(workspace, "missing-target"), NodePath.join(workspace, "broken-link"));
      const browsedDirs = yield* client["filesystem.browse"]({ partialPath: `${workspace}/` });
      const browsedNames: string[] = browsedDirs.entries.map((entry: any) => entry.name);
      const internal = yield* client["filesystem.getMetadata"]({
        paths: [NodePath.join(t3Home, "userdata", "statev2.sqlite")],
      });
      record(
        "filesystem.browse lists directories only; getMetadata hides statev2.sqlite",
        "browse answers src/notes/etc-link but no regular file, file symlink or broken link; the server's own database reads as a missing path",
        browsedNames.includes("src") &&
          browsedNames.includes("etc-link") &&
          !browsedNames.some((name) =>
            ["uni.txt", "blob.bin", "leak.txt", ".gitignore", ".env", "broken-link"].includes(name),
          ) &&
          internal.entries[0] === null,
        `browse=${browsedNames.join(",")} metadata=${JSON.stringify(internal)}`,
      );

      // P1-3: observe ends after close, maxHistoryBytes, open reacting to cwd/cols/rows.
      const TERM2 = { threadId: "thread-pty-hardening-e2e", terminalId: "term-h" };
      const first = yield* client["terminal.open"]({ ...TERM2, cwd: wave3aRoot, cols: 80, rows: 24 });
      const otherCwd = NodePath.join(wave3aRoot, "other-cwd");
      NodeFS.mkdirSync(otherCwd);
      const moved = yield* client["terminal.open"]({ ...TERM2, cwd: otherCwd, cols: 80, rows: 24 });
      const regrid = yield* client["terminal.open"]({ ...TERM2, cwd: otherCwd, cols: 90, rows: 20 });
      record(
        "terminal.open restarts on a new cwd and resizes on a new grid",
        "a changed cwd restarts the shell (new pid, new cwd); changed cols/rows resize the same shell",
        moved.cwd === otherCwd &&
          moved.pid !== first.pid &&
          regrid.pid === moved.pid &&
          regrid.cols === 90 &&
          regrid.rows === 20,
        `first=${first.pid}@${first.cwd} moved=${moved.pid}@${moved.cwd} regrid=${regrid.pid} ${regrid.cols}x${regrid.rows}`,
      );
      yield* client["terminal.write"]({ ...TERM2, data: "echo HISTORY_$((1+1))_0123456789ABCDEF\n" });
      let bounded: any;
      for (let tries = 0; tries < 100; tries++) {
        const full: any = Array.from(
          yield* Stream.runCollect(client["terminal.attach"]({ ...TERM2 }).pipe(Stream.take(1))),
        )[0];
        if (String(full?.snapshot?.history).includes("HISTORY_2_0123456789ABCDEF")) {
          bounded = Array.from(
            yield* Stream.runCollect(
              client["terminal.attach"]({
                ...TERM2,
                maxHistoryBytes: 16,
                supportsSnapshotSequenceState: true,
              }).pipe(Stream.take(1)),
            ),
          )[0];
          break;
        }
        yield* Effect.sleep("50 millis");
      }
      record(
        "terminal.attach honors maxHistoryBytes",
        "an attach with maxHistoryBytes 16 answers a snapshot whose history is at most 16 bytes",
        bounded?.type === "snapshot" && Buffer.byteLength(String(bounded.snapshot.history)) <= 16,
        JSON.stringify(bounded?.snapshot?.history ?? null),
      );
      const observed2 = yield* Effect.forkChild(
        Stream.runCollect(client["terminal.observe"](TERM2)),
      );
      yield* Effect.sleep("300 millis");
      yield* client["terminal.close"]({ ...TERM2 });
      const observedEnd = yield* Fiber.join(observed2).pipe(Effect.timeout("5 seconds"), Effect.result);
      const observedEvents: any[] = Result.isSuccess(observedEnd) ? Array.from(observedEnd.success) : [];
      record(
        "terminal.observe ends right after terminal.close",
        "the observe stream delivers the closed event and then completes (Exit), so no stream keeps the session alive",
        Result.isSuccess(observedEnd) && observedEvents.at(-1)?.type === "closed",
        Result.isSuccess(observedEnd)
          ? observedEvents.map((event) => event.type).join(",")
          : "the stream did not end within 5s",
      );

      // P1-5 / P1-6 / P1-7 / P2-3: VCS parity.
      const longLines = Array.from({ length: 10 }, (_, index) => `line ${index}\n`).join("");
      NodeFS.writeFileSync(NodePath.join(repo, "orig_long.txt"), longLines);
      git("add", "orig_long.txt");
      git("commit", "--quiet", "-m", "orig");
      git("mv", "orig_long.txt", "renamed.txt");
      NodeFS.appendFileSync(NodePath.join(repo, "renamed.txt"), "added 1\nadded 2\n");
      git("add", "renamed.txt");
      const renamedStatus = yield* client["vcs.refreshStatus"]({ cwd: repo });
      const statusFiles: any[] = renamedStatus?.local?.workingTree?.files ?? renamedStatus?.workingTree?.files ?? [];
      const renamedFile = statusFiles.find((file) => file.path === "renamed.txt");
      record(
        "vcs.refreshStatus keeps rename paths and numstat, no status key",
        "the renamed file keeps its +2, the original path is listed, and files[] carry only path/insertions/deletions",
        renamedFile?.insertions === 2 &&
          statusFiles.some((file) => file.path === "orig_long.txt") &&
          statusFiles.every((file) => eqJson(Object.keys(file), ["path", "insertions", "deletions"])),
        JSON.stringify(statusFiles).slice(0, 400),
      );
      const notRepo = NodePath.join(wave3aRoot, "not-a-repo");
      NodeFS.mkdirSync(notRepo);
      const branchOnNonRepo = yield* Effect.exit(client["vcs.refreshBranch"]({ cwd: notRepo }));
      const withRemotes = yield* client["vcs.listRefs"]({ cwd: repo, includeMatchingRemoteRefs: true });
      const deduped = yield* client["vcs.listRefs"]({ cwd: repo });
      const remoteE2e = (result: any): any[] =>
        (result?.refs ?? []).filter((ref: any) => ref.isRemote && String(ref.name).endsWith("feature/e2e"));
      record(
        "vcs.refreshBranch on a non-repo + listRefs includeMatchingRemoteRefs",
        "refreshBranch succeeds outside a repository; includeMatchingRemoteRefs keeps origin/feature/e2e next to its local branch, the default dedupes it",
        Exit.isSuccess(branchOnNonRepo) &&
          remoteE2e(withRemotes).length === 1 &&
          remoteE2e(deduped).length === 0,
        `branch=${JSON.stringify(branchOnNonRepo).slice(0, 160)} with=${JSON.stringify(remoteE2e(withRemotes))} deduped=${JSON.stringify(remoteE2e(deduped))}`,
      );
      const leakedWorktree = yield* Effect.result(
        client["vcs.createWorktree"]({
          cwd: repo,
          refName: "does-not-exist",
          newRefName: "leak/branch",
          path: null,
        }),
      );
      const forceRemove = yield* Effect.result(
        client["vcs.removeWorktree"]({ cwd: repo, path: "--force", force: false }),
      );
      record(
        "vcs.createWorktree leaks no branch; removeWorktree(\"--force\") fails",
        "a createWorktree on a missing base fails without leaving leak/branch behind; removing the path \"--force\" is an error, not a silent success",
        Result.isFailure(leakedWorktree) &&
          git("branch", "--list", "leak/branch").trim() === "" &&
          Result.isFailure(forceRemove),
        `create=${Result.isFailure(leakedWorktree) ? JSON.stringify(leakedWorktree.failure).slice(0, 160) : "succeeded"} remove=${
          Result.isFailure(forceRemove) ? "failed" : "succeeded"
        }`,
      );

      // P1-1: a queue_after_active run starts after the active run settles.
      const QUEUE_THREAD = "thread-replay-queue-e2e";
      yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "thread.create",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:queue:create",
          threadId: QUEUE_THREAD,
          projectId: PROJECT_IDS[0],
          title: "Queue E2E",
          modelSelection: { instanceId: "devReplay", model: "showcase" },
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: null,
        }),
      );
      for (const [index, mode] of [
        [1, "start_immediately"],
        [2, "queue_after_active"],
      ] as const) {
        yield* client["orchestration.dispatchCommand"](
          liveCommand({
            type: "message.dispatch",
            createdBy: "user",
            creationSource: "web",
            commandId: `cmd:queue:message-${index}`,
            threadId: QUEUE_THREAD,
            messageId: `message-queue-${index}`,
            text: `queued ${index}`,
            attachments: [],
            dispatchMode: { type: mode },
          }),
        );
      }
      const queuedCreated = queryDb(
        "SELECT payload_json FROM orchestration_events WHERE command_id = ? AND event_type = 'run.created'",
        "cmd:queue:message-2",
      ).map((row) => JSON.parse(row.payload_json).status);
      let queueProjection: any;
      for (let tries = 0; tries < 400; tries++) {
        queueProjection = yield* client["orchestration.getThreadProjection"]({ threadId: QUEUE_THREAD });
        const runs: any[] = queueProjection.runs ?? [];
        if (runs.length === 2 && runs.every((run) => run.status === "completed")) break;
        yield* Effect.sleep("50 millis");
      }
      const queueReplies = (queueProjection?.turnItems ?? [])
        .filter((item: any) => item.type === "assistant_message")
        .map((item: any) => item.text);
      record(
        "queue_after_active run 2 starts after run 1",
        "message 2 is created queued, then promoted and replayed once run 1 completes; both runs end completed",
        queuedCreated[0] === "queued" &&
          (queueProjection?.runs ?? []).length === 2 &&
          (queueProjection?.runs ?? []).every((run: any) => run.status === "completed") &&
          queueReplies.includes("Replay (dev) received: queued 2"),
        `created=${JSON.stringify(queuedCreated)} runs=${JSON.stringify((queueProjection?.runs ?? []).map((run: any) => run.status))} replies=${JSON.stringify(queueReplies)}`,
      );

      // P1-2: thread.delete runs terminal.cleanup, closing the thread's shell, and settles its effects.
      const DELETE_THREAD = "thread-delete-pty-e2e";
      yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "thread.create",
          createdBy: "user",
          creationSource: "web",
          commandId: "cmd:delete:create",
          threadId: DELETE_THREAD,
          projectId: PROJECT_IDS[0],
          title: "Delete E2E",
          modelSelection: { instanceId: "devReplay", model: "showcase" },
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: null,
        }),
      );
      const doomed = yield* client["terminal.open"]({
        threadId: DELETE_THREAD,
        terminalId: "term-doomed",
        cwd: wave3aRoot,
      });
      yield* client["orchestration.dispatchCommand"](
        liveCommand({ type: "thread.delete", commandId: "cmd:delete:delete", threadId: DELETE_THREAD }),
      );
      let shellGone = false;
      let effectRows: Array<Record<string, any>> = [];
      for (let tries = 0; tries < 200; tries++) {
        try {
          process.kill(doomed.pid, 0);
        } catch {
          shellGone = true;
        }
        effectRows = queryDb(
          "SELECT effect_type, status FROM orchestration_v2_effect_outbox WHERE command_id = ?",
          "cmd:delete:delete",
        );
        if (shellGone && effectRows.length === 4 && effectRows.every((row) => row.status === "succeeded")) break;
        yield* Effect.sleep("50 millis");
      }
      record(
        "thread.delete closes the thread's PTY and settles its effects",
        "terminal.cleanup kills the thread's shell; scheduled-tasks/preview/thread-content cleanups settle succeeded instead of burning retries",
        shellGone && effectRows.length === 4 && effectRows.every((row) => row.status === "succeeded"),
        `shellGone=${shellGone} effects=${JSON.stringify(effectRows)}`,
      );
    }),
  );
  const tsAfterRestart = await sessionState(thirdPort, tsSession.token);
  record(
    "revocation survives a restart",
    "the revoked TS session is still unauthenticated on the next server",
    tsAfterRestart.state.authenticated === false,
    JSON.stringify(tsAfterRestart.state),
  );
  process.kill(thirdServer.pid, "SIGTERM");
  await waitExit(thirdServer, 15_000);

  // ---------------------------------------------------------------------------
  // Wave 3B: devReplay over the Rust ACP driver (the real TS dev-replay agent), live run.interrupt,
  // settings/provider RPCs, /mcp, and t3-cli pairing + cookie auth + static web serving.
  // ---------------------------------------------------------------------------
  {
  const cliBin = NodePath.join(NodePath.dirname(serverBin), "t3-cli");
  const devReplayAgent = NodePath.join(ROOT, "apps/server/scripts/dev-replay-agent.ts");
  const settingsPath = NodePath.join(userDataDir, "settings.json");
  NodeFS.writeFileSync(
    settingsPath,
    `${JSON.stringify({
      providerInstances: {
        devReplay: {
          displayName: "Replay (dev)",
          driver: "acpRegistry",
          config: { source: "local", commandPath: process.execPath, commandArgs: [devReplayAgent] },
        },
      },
    })}\n`,
  );
  const fourthPort = await freePort();
  const fourthServer = await spawnServer(fourthPort);
  await waitListening(fourthServer, fourthPort);
  const full3b = await exchangeToken(fourthPort);
  const full3bTicket = await mintTicket(fourthPort, full3b.access_token);
  await withClient(fourthPort, Redacted.value(full3bTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      // The agent runs in the thread's project folder, so it must exist on disk.
      const ACP_PROJECT = "project-acp-e2e";
      const acpWorkspace = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-acp-"));
      yield* client["projects.mutate"]({
        type: "project.create",
        commandId: "cmd:acp:project",
        projectId: ACP_PROJECT,
        title: "ACP project",
        workspaceRoot: acpWorkspace,
      });
      const createThread = (threadId: string, commandId: string) =>
        client["orchestration.dispatchCommand"](
          liveCommand({
            type: "thread.create",
            createdBy: "user",
            creationSource: "web",
            commandId,
            threadId,
            projectId: ACP_PROJECT,
            title: threadId,
            modelSelection: { instanceId: "devReplay", model: "showcase" },
            runtimeMode: "full-access",
            interactionMode: "default",
            branch: null,
            worktreePath: null,
          }),
        );
      const dispatchMessage = (threadId: string, commandId: string, text: string) =>
        client["orchestration.dispatchCommand"](
          liveCommand({
            type: "message.dispatch",
            createdBy: "user",
            creationSource: "web",
            commandId,
            threadId,
            messageId: `${commandId}:message`,
            text,
            attachments: [],
            dispatchMode: { type: "start_immediately" },
          }),
        );
      const pollRun = (threadId: string, done: (run: any, projection: any) => boolean, tries = 400) =>
        Effect.gen(function* () {
          let projection: any;
          for (let attempt = 0; attempt < tries; attempt++) {
            projection = yield* client["orchestration.getThreadProjection"]({ threadId });
            const run = (projection.runs ?? [])[0];
            if (run !== undefined && done(run, projection)) return { run, projection };
            yield* Effect.sleep("50 millis");
          }
          return { run: (projection?.runs ?? [])[0], projection };
        });

      // --- devReplay over ACP: the TS dev-replay agent streams a recorded turn to completion.
      const ACP_THREAD = "thread-acp-replay-e2e";
      yield* createThread(ACP_THREAD, "cmd:acp:create");
      yield* dispatchMessage(ACP_THREAD, "cmd:acp:message", "Show me what you can do");
      const acp = yield* pollRun(ACP_THREAD, (run) => run.status !== "running" && run.status !== "starting" && run.status !== "preparing");
      const acpAssistant = (acp.projection?.turnItems ?? []).filter((item: any) => item.type === "assistant_message");
      record(
        "devReplay over ACP: a live turn completes",
        "settings.json points devReplay at the TS dev-replay ACP agent; the Rust AcpDriver runs initialize -> session/new -> session/prompt, streams session/update chunks, and the run settles completed with assistant text",
        acp.run?.status === "completed" &&
          acpAssistant.length > 0 &&
          acpAssistant.every((item: any) => typeof item.text === "string" && item.text.length > 0),
        `run=${acp.run?.status} assistantItems=${acpAssistant.length} first=${JSON.stringify(acpAssistant[0]?.text ?? null)?.slice(0, 120)} items=${JSON.stringify((acp.projection?.turnItems ?? []).map((item: any) => [item.type, item.status, item.title, item.text ?? item.output ?? item.message]).slice(-4)).slice(0, 600)}`,
      );

      // --- Live run.interrupt mid-turn.
      const STOP_THREAD = "thread-acp-interrupt-e2e";
      yield* createThread(STOP_THREAD, "cmd:stop:create");
      yield* dispatchMessage(STOP_THREAD, "cmd:stop:message", "Show me what you can do");
      const running = yield* pollRun(
        STOP_THREAD,
        (run, projection) =>
          run.status === "running" &&
          (projection.providerTurns ?? []).some((turn: any) => turn.status === "running"),
      );
      // The agent is mid-stream (its recorded turn takes seconds); stop it partway through.
      yield* Effect.sleep("400 millis");
      const interruptSequence = yield* client["orchestration.dispatchCommand"](
        liveCommand({
          type: "run.interrupt",
          commandId: "cmd:stop:interrupt",
          threadId: STOP_THREAD,
          runId: running.run.id,
        }),
      );
      const stopped = yield* pollRun(STOP_THREAD, (run) => run.status === "interrupted", 200);
      const interruptEffects = queryDb(
        "SELECT effect_id, effect_type, status, payload_json FROM orchestration_v2_effect_outbox WHERE command_id = ?",
        "cmd:stop:interrupt",
      );
      const interruptRequest = interruptEffects[0] === undefined ? undefined : JSON.parse(interruptEffects[0].payload_json);
      record(
        "live run.interrupt stops a running ACP turn",
        "orchestration.dispatchCommand(run.interrupt) on a running run enqueues provider-turn.interrupt {providerSessionId, providerThreadId, providerTurnId}; the EffectWorker flips the driver, which sends session/cancel; the run settles interrupted",
        running.run?.status === "running" &&
          interruptEffects.length === 1 &&
          interruptEffects[0].effect_type === "provider-turn.interrupt" &&
          interruptEffects[0].status === "succeeded" &&
          typeof interruptRequest?.providerSessionId === "string" &&
          typeof interruptRequest?.providerThreadId === "string" &&
          typeof interruptRequest?.providerTurnId === "string" &&
          stopped.run?.status === "interrupted",
        `before=${running.run?.status} dispatch=${interruptSequence.sequence} effects=${JSON.stringify(interruptEffects)} after=${stopped.run?.status}`,
      );

      // --- Wave 3C: approvals answered through runtime-request.respond, and multi-turn resume.
      const createScenarioThread = (
        threadId: string,
        commandId: string,
        model: string,
        runtimeMode = "full-access",
      ) =>
        client["orchestration.dispatchCommand"](
          liveCommand({
            type: "thread.create",
            createdBy: "user",
            creationSource: "web",
            commandId,
            threadId,
            projectId: ACP_PROJECT,
            title: threadId,
            modelSelection: { instanceId: "devReplay", model },
            runtimeMode,
            interactionMode: "default",
            branch: null,
            worktreePath: null,
          }),
        );
      const pollProjection = (threadId: string, done: (projection: any) => boolean, tries = 400) =>
        Effect.gen(function* () {
          let projection: any;
          for (let attempt = 0; attempt < tries; attempt++) {
            projection = yield* client["orchestration.getThreadProjection"]({ threadId });
            if (done(projection)) return projection;
            yield* Effect.sleep("50 millis");
          }
          return projection;
        });
      const settled = (run: any) => run !== undefined && !["preparing", "starting", "running", "waiting"].includes(run.status);

      const APPROVAL_THREAD = "thread-acp-approval-e2e";
      // Full access auto-approves, so this thread asks the user.
      yield* createScenarioThread(APPROVAL_THREAD, "cmd:approval:create", "approval", "approval-required");
      yield* dispatchMessage(APPROVAL_THREAD, "cmd:approval:message", "Write the probe file");
      const asking = yield* pollProjection(APPROVAL_THREAD, (projection) =>
        (projection.runtimeRequests ?? []).some((request: any) => request.status === "pending"),
      );
      const pending = (asking.runtimeRequests ?? []).find((request: any) => request.status === "pending");
      const card = (asking.turnItems ?? []).find((item: any) => item.type === "approval_request");
      const respondSequence = pending === undefined
        ? undefined
        : yield* client["orchestration.dispatchCommand"](
            liveCommand({
              type: "runtime-request.respond",
              commandId: "cmd:approval:respond",
              threadId: APPROVAL_THREAD,
              requestId: pending.id,
              decision: "accept",
            }),
          );
      const answered = yield* pollProjection(APPROVAL_THREAD, (projection) => settled((projection.runs ?? [])[0]));
      const resolved = (answered.runtimeRequests ?? []).find((request: any) => request.id === pending?.id);
      const resolvedCard = (answered.turnItems ?? []).find((item: any) => item.type === "approval_request");
      const respondEffects = queryDb(
        "SELECT effect_type, status FROM orchestration_v2_effect_outbox WHERE command_id = ?",
        "cmd:approval:respond",
      );
      record(
        "runtime-request.respond answers a live ACP permission request",
        "the devReplay approval scenario's session/request_permission projects a pending runtime-request.updated (live capability) and an approval_request card; the TS client's runtime-request.respond(accept) resolves both, its runtime-request.respond effect reaches the ApprovalBroker, the agent continues and the run completes",
        pending?.responseCapability?.type === "live" &&
          card?.requestId === pending?.id &&
          typeof respondSequence?.sequence === "number" &&
          resolved?.status === "resolved" &&
          resolved?.decision === "accept" &&
          resolvedCard?.status === "completed" &&
          respondEffects.length === 1 &&
          respondEffects[0].effect_type === "runtime-request.respond" &&
          respondEffects[0].status === "succeeded" &&
          (answered.runs ?? [])[0]?.status === "completed",
        `pending=${JSON.stringify(pending)?.slice(0, 200)} card=${card?.requestKind} respond=${respondSequence?.sequence} resolved=${resolved?.status}/${resolved?.decision} effects=${JSON.stringify(respondEffects)} run=${(answered.runs ?? [])[0]?.status}`,
      );

      const RESUME_THREAD = "thread-acp-multi-turn-e2e";
      yield* createScenarioThread(RESUME_THREAD, "cmd:resume:create", "multi-turn");
      yield* dispatchMessage(RESUME_THREAD, "cmd:resume:message:1", "First turn");
      const firstTurn = yield* pollProjection(RESUME_THREAD, (projection) => settled((projection.runs ?? [])[0]));
      const firstNative = (firstTurn.providerThreads ?? [])[0]?.nativeThreadRef?.nativeId;
      yield* dispatchMessage(RESUME_THREAD, "cmd:resume:message:2", "Second turn");
      const secondTurn = yield* pollProjection(
        RESUME_THREAD,
        (projection) => (projection.runs ?? []).length === 2 && (projection.runs ?? []).every(settled),
      );
      const secondNative = (secondTurn.providerThreads ?? [])[0]?.nativeThreadRef?.nativeId;
      const resumeAssistant = (secondTurn.turnItems ?? []).filter((item: any) => item.type === "assistant_message");
      record(
        "multi-turn: the second turn resumes the provider session",
        "two turns on one thread both complete, and the second keeps the provider-native session id of the first (the bridge passes it as ProviderTurnRequest.resume, so the ACP driver session/loads it instead of session/new)",
        (secondTurn.runs ?? []).length === 2 &&
          (secondTurn.runs ?? []).every((run: any) => run.status === "completed") &&
          typeof firstNative === "string" &&
          firstNative === secondNative &&
          resumeAssistant.length >= 2,
        `runs=${JSON.stringify((secondTurn.runs ?? []).map((run: any) => run.status))} native=${firstNative} -> ${secondNative} assistant=${resumeAssistant.length}`,
      );

      // --- Settings and provider RPCs, decoded by the real TS client schemas.
      const settings = yield* client["server.getSettings"]({});
      const updated = yield* client["server.updateSettings"]({ patch: { keepAwakeWhileAgentsWork: false } });
      const reread = yield* client["server.getSettings"]({});
      const onDisk = JSON.parse(NodeFS.readFileSync(settingsPath, "utf8"));
      record(
        "server.getSettings / server.updateSettings",
        "ServerSettings decodes; the patch applies, a re-read sees it, and settings.json is rewritten keeping providerInstances",
        settings.keepAwakeWhileAgentsWork === true &&
          updated.keepAwakeWhileAgentsWork === false &&
          reread.keepAwakeWhileAgentsWork === false &&
          onDisk.keepAwakeWhileAgentsWork === false &&
          onDisk.providerInstances?.devReplay?.driver === "acpRegistry",
        `before=${settings.keepAwakeWhileAgentsWork} updated=${updated.keepAwakeWhileAgentsWork} reread=${reread.keepAwakeWhileAgentsWork} disk=${JSON.stringify(onDisk).slice(0, 200)}`,
      );
      const providers = yield* client["server.refreshProviders"]({});
      const config = yield* client["server.getConfig"]({});
      const providerIds = (value: any) =>
        (Array.isArray(value) ? value : (value?.providers ?? [])).map((provider: any) => provider.instanceId);
      record(
        "server.refreshProviders and server.getConfig advertise devReplay",
        "both decode with the TS schemas and list the devReplay instance",
        providerIds(providers).includes("devReplay") && providerIds(config.providers).includes("devReplay"),
        `refresh=${JSON.stringify(providerIds(providers))} config=${JSON.stringify(providerIds(config.providers))}`,
      );
      const resources = yield* client["server.getHostResources"]({});
      record(
        "server.getHostResources",
        "the HostResourcesSnapshot (from /proc and the OS) decodes with the TS schema",
        resources !== undefined && resources !== null && typeof resources === "object",
        `resources=${JSON.stringify(resources).slice(0, 200)}`,
      );
      // --- Wave 3C: a real `pi` CLI turn through the server (opt in: T3_REAL_PI_CLI=1 and `pi` on PATH).
      const realPi =
        process.env.T3_REAL_PI_CLI === "1" &&
        NodeChildProcess.spawnSync("pi", ["--version"], { timeout: 5000 }).status === 0;
      if (realPi) {
        const refreshed = yield* client["server.refreshProviders"]({});
        const piSnapshot = (refreshed.providers ?? []).find((provider: any) => provider.instanceId === "pi");
        const PI_THREAD = "thread-real-pi-e2e";
        yield* client["orchestration.dispatchCommand"](
          liveCommand({
            type: "thread.create",
            createdBy: "user",
            creationSource: "web",
            commandId: "cmd:pi:create",
            threadId: PI_THREAD,
            projectId: ACP_PROJECT,
            title: "Real pi",
            modelSelection: { instanceId: "pi", model: "default" },
            runtimeMode: "full-access",
            interactionMode: "default",
            branch: null,
            worktreePath: null,
          }),
        );
        yield* dispatchMessage(PI_THREAD, "cmd:pi:message", "Reply with exactly: RUST_PI_LIVE_OK");
        const piDone = yield* pollProjection(PI_THREAD, (projection) => settled((projection.runs ?? [])[0]), 2400);
        const piText = (piDone.turnItems ?? [])
          .filter((item: any) => item.type === "assistant_message")
          .map((item: any) => item.text)
          .join("");
        const piReasoning = (piDone.turnItems ?? []).filter((item: any) => item.type === "reasoning" && item.text);
        const piUsage = (piDone.providerTurns ?? [])[0]?.tokenUsage;
        record(
          "a real pi CLI turn runs through PiDriver and the EventSink",
          "server.refreshProviders lists the installed pi; a thread on the pi instance runs the real `pi --mode rpc` against its configured model, and the run completes with the requested text, its reasoning item and the provider turn's tokenUsage in the projection",
          piSnapshot?.installed === true &&
            (piDone.runs ?? [])[0]?.status === "completed" &&
            piText.includes("RUST_PI_LIVE_OK") &&
            typeof piUsage?.usedTokens === "number",
          `pi=${piSnapshot?.version} run=${(piDone.runs ?? [])[0]?.status} text=${JSON.stringify(piText)} reasoning=${piReasoning.length} usage=${JSON.stringify(piUsage)}`,
        );
      } else {
        console.log("skip a real pi CLI turn (set T3_REAL_PI_CLI=1 with pi on PATH)");
      }

      // --- Wave 3C: keybindings, provider updates and text-generator models, decoded by the TS client.
      const keybindingsPath = NodePath.join(userDataDir, "keybindings.json");
      const rule = { key: "mod+shift+y", command: "terminal.toggle" };
      const isRule = (binding: any) =>
        binding.command === "terminal.toggle" &&
        binding.shortcut?.key === "y" &&
        binding.shortcut?.shiftKey === true &&
        binding.shortcut?.modKey === true;
      const upserted = yield* client["server.upsertKeybinding"](rule);
      const upsertedFile = JSON.parse(NodeFS.readFileSync(keybindingsPath, "utf8"));
      const configAfterUpsert = yield* client["server.getConfig"]({});
      const removed = yield* client["server.removeKeybinding"](rule);
      const removedFile = JSON.parse(NodeFS.readFileSync(keybindingsPath, "utf8"));
      record(
        "server.upsertKeybinding / server.removeKeybinding persist keybindings.json",
        "upsert answers {keybindings, issues} (ResolvedKeybindingsConfig: the defaults merged with the user rule, which overrides terminal.toggle), writes the raw rule to <stateDir>/keybindings.json and server.getConfig serves it; remove drops it from the file and the result",
        upserted.keybindings.some(isRule) &&
          upserted.keybindings.length > 50 &&
          upsertedFile.some((entry: any) => entry.key === rule.key && entry.command === rule.command) &&
          configAfterUpsert.keybindings.some(isRule) &&
          !removed.keybindings.some(isRule) &&
          !removedFile.some((entry: any) => entry.key === rule.key),
        `upserted=${upserted.keybindings.length} file=${JSON.stringify(upsertedFile)} config=${configAfterUpsert.keybindings.some(isRule)} removed=${removed.keybindings.some(isRule)} fileAfter=${JSON.stringify(removedFile)}`,
      );
      const badKey = yield* Effect.result(client["server.upsertKeybinding"]({ key: "mod+", command: "terminal.toggle" }));
      record(
        "server.upsertKeybinding refuses an unparseable shortcut",
        "KeybindingsConfigParseError, as the TS keybindings service",
        Result.isFailure(badKey) && (badKey.failure as any)._tag === "KeybindingsConfigParseError",
        Result.isFailure(badKey) ? JSON.stringify(badKey.failure).slice(0, 200) : "succeeded",
      );
      const update = yield* Effect.result(client["server.updateProvider"]({ provider: "codex" }));
      record(
        "server.updateProvider answers the TS no-one-click-update error",
        "ServerProviderUpdateError {provider, reason: \"This provider does not support one-click updates.\"}: this port ships no provider maintenance capabilities",
        Result.isFailure(update) &&
          (update.failure as any)._tag === "ServerProviderUpdateError" &&
          (update.failure as any).reason === "This provider does not support one-click updates.",
        Result.isFailure(update) ? JSON.stringify(update.failure).slice(0, 200) : "succeeded",
      );
      // A local OpenAI-compatible /models endpoint stands in for a text generator.
      const modelsServer = NodeHTTP.createServer((request, response) => {
        const authorized = request.headers.authorization === "Bearer sk-smoke";
        response.writeHead(authorized && request.url === "/v1/models" ? 200 : 401, { "content-type": "application/json" });
        response.end(JSON.stringify({ data: [{ id: "gen-small" }, { id: "gen-large" }] }));
      });
      yield* Effect.promise(() => new Promise<void>((resolve) => modelsServer.listen(0, "127.0.0.1", () => resolve())));
      const modelsPort = (modelsServer.address() as NodeNet.AddressInfo).port;
      const listed = yield* Effect.result(
        client["server.listTextGeneratorModels"]({
          id: "smoke-generator",
          config: { kind: "openaiCompatible", baseUrl: `http://127.0.0.1:${modelsPort}/v1`, apiKey: "sk-smoke", enabled: true },
        }),
      );
      const missing = yield* Effect.result(client["server.listTextGeneratorModels"]({ id: "no-such-generator" }));
      modelsServer.close();
      const listedIds = Result.isSuccess(listed) ? listed.success.models.map((model: any) => model.id) : [];
      record(
        "server.listTextGeneratorModels lists an OpenAI-compatible endpoint's models",
        "an unsaved config reaches GET <baseUrl>/models with its bearer key and answers {models}; a generator that does not exist is a TextGeneratorError",
        listedIds.includes("gen-small") &&
          listedIds.includes("gen-large") &&
          Result.isFailure(missing) &&
          (missing.failure as any)._tag === "TextGeneratorError",
        `listed=${JSON.stringify(listedIds)} missing=${Result.isFailure(missing) ? JSON.stringify(missing.failure).slice(0, 160) : "succeeded"}`,
      );
    }),
  );
  const narrow3b = await exchangeToken(fourthPort, authContracts.AuthOrchestrationReadScope);
  const narrow3bTicket = await mintTicket(fourthPort, narrow3b.access_token);
  await withClient(fourthPort, Redacted.value(narrow3bTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const denied = yield* Effect.result(client["server.updateSettings"]({ patch: { keepAwakeWhileAgentsWork: true } }));
      record(
        "narrow token server.updateSettings refused",
        "EnvironmentAuthorizationError for the settings write scope",
        Result.isFailure(denied) && (denied.failure as any)._tag === "EnvironmentAuthorizationError",
        `error=${Result.isFailure(denied) ? JSON.stringify(denied.failure) : "succeeded"}`,
      );
    }),
  );

  // Each bootstrap exchange replaces the previous desktop session, so mint a live one for /mcp.
  const liveUser = await exchangeToken(fourthPort);
  const liveUserState = await sessionState(fourthPort, liveUser.access_token);
  // --- /mcp: only mcp-client sessions (minted by `t3-cli auth session issue --subject mcp-client`).
  const mcpToken = NodeChildProcess.execFileSync(
    cliBin,
    ["auth", "session", "issue", "--t3-home", t3Home, "--subject", "mcp-client", "--token-only"],
    { encoding: "utf8" },
  ).trim();
  const mcpPost = (token: string | undefined, body: Json, extra: Record<string, string> = {}) => {
    const text = JSON.stringify(body);
    return httpRequest("POST", `${baseUrl(fourthPort)}/mcp`, {
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        "content-length": String(Buffer.byteLength(text)),
        ...(token === undefined ? {} : { authorization: `Bearer ${token}` }),
        ...extra,
      },
      body: text,
    });
  };
  const initialize = { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "smoke", version: "1" } } };
  const userBearer = await mcpPost(liveUser.access_token, initialize);
  const noBearer = await mcpPost(undefined, initialize);
  const withOrigin = await mcpPost(mcpToken, initialize, { origin: "http://evil.example" });
  record(
    "/mcp refuses non-MCP credentials",
    "a live ordinary user Bearer (authenticated at /api/auth/session) and a missing token get 401 invalid_mcp_credential with no-store; a browser Origin gets 403",
    liveUserState.state.authenticated === true &&
      userBearer.status === 401 &&
      userBearer.headers["cache-control"] === "no-store" &&
      JSON.parse(userBearer.body).error === "invalid_mcp_credential" &&
      noBearer.status === 401 &&
      withOrigin.status === 403,
    `user=${userBearer.status} ${userBearer.body.slice(0, 120)} none=${noBearer.status} origin=${withOrigin.status}`,
  );
  const mcpInit = await mcpPost(mcpToken, initialize);
  const mcpSession = mcpInit.headers["mcp-session-id"] as string | undefined;
  const sessionHeaders = mcpSession === undefined ? {} : { "mcp-session-id": mcpSession };
  const initialized = await mcpPost(mcpToken, { jsonrpc: "2.0", method: "notifications/initialized" }, sessionHeaders);
  const toolsList = await mcpPost(mcpToken, { jsonrpc: "2.0", id: 2, method: "tools/list" }, sessionHeaders);
  const toolNames = toolsList.status === 200 ? (JSON.parse(toolsList.body).result?.tools ?? []).map((tool: any) => tool.name) : [];
  const threadList = await mcpPost(
    mcpToken,
    { jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "t3_thread_list", arguments: { allProjects: true } } },
    sessionHeaders,
  );
  const threadListResult = threadList.status === 200 ? JSON.parse(threadList.body).result : undefined;
  const scopedOut = await mcpPost(
    mcpToken,
    { jsonrpc: "2.0", id: 5, method: "tools/call", params: { name: "t3_thread_list", arguments: {} } },
    sessionHeaders,
  );
  const scopedOutResult = scopedOut.status === 200 ? JSON.parse(scopedOut.body).result : undefined;
  record(
    "/mcp initialize -> tools/list -> tools/call t3_thread_list",
    "an mcp-client token initializes (Mcp-Session-Id), lists the read-only tools, t3_thread_list(allProjects) returns the live threads, and without a project it answers the TS tool failure",
    mcpInit.status === 200 &&
      typeof mcpSession === "string" &&
      initialized.status === 202 &&
      ["t3_thread_list", "t3_thread_read", "t3_project_list", "orchestrator_capabilities"].every((name) => toolNames.includes(name)) &&
      threadListResult?.isError !== true &&
      JSON.stringify(threadListResult ?? {}).includes("thread-acp-replay-e2e") &&
      scopedOutResult?.isError === true,
    `init=${mcpInit.status} session=${mcpSession} initialized=${initialized.status} tools=${JSON.stringify(toolNames)} call=${threadList.status} ${threadList.body.slice(0, 200)}`,
  );
  const callTool = async (id: number, name: string, args: Json) => {
    const response = await mcpPost(
      mcpToken,
      { jsonrpc: "2.0", id, method: "tools/call", params: { name, arguments: args } },
      sessionHeaders,
    );
    return response.status === 200 ? JSON.parse(response.body).result : { status: response.status, body: response.body };
  };
  const projectList = await callTool(6, "t3_project_list", {});
  const threadRead = await callTool(7, "t3_thread_read", { threadId: "thread-acp-replay-e2e" });
  const missingThread = await callTool(8, "t3_thread_read", { threadId: "thread-does-not-exist" });
  const capabilities = await callTool(9, "orchestrator_capabilities", {});
  record(
    "/mcp tools/call t3_project_list, t3_thread_read, orchestrator_capabilities",
    "the remaining read-only tools answer from the live state database: the ACP project, the ACP thread (an unknown thread is a tool failure), and capabilities naming devReplay",
    projectList?.isError !== true &&
      JSON.stringify(projectList).includes("project-acp-e2e") &&
      threadRead?.isError !== true &&
      JSON.stringify(threadRead).includes("thread-acp-replay-e2e") &&
      missingThread?.isError === true &&
      capabilities?.isError !== true &&
      JSON.stringify(capabilities).includes("devReplay"),
    `projects=${JSON.stringify(projectList).slice(0, 160)} read=${JSON.stringify(threadRead).slice(0, 160)} missing=${JSON.stringify(missingThread).slice(0, 120)} caps=${JSON.stringify(capabilities).slice(0, 160)}`,
  );
  const mcpDelete = await httpRequest("DELETE", `${baseUrl(fourthPort)}/mcp`, {
    headers: { authorization: `Bearer ${mcpToken}`, ...sessionHeaders },
  });
  const afterDelete = await mcpPost(mcpToken, { jsonrpc: "2.0", id: 4, method: "tools/list" }, sessionHeaders);
  record(
    "/mcp DELETE ends the session",
    "DELETE /mcp with the session id succeeds; the id is unknown afterwards (404)",
    mcpDelete.status >= 200 && mcpDelete.status < 300 && afterDelete.status === 404,
    `delete=${mcpDelete.status} after=${afterDelete.status}`,
  );
  const pairingTokenBody = JSON.stringify({ label: "smoke pairing" });
  const pairingToken = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/pairing-token`, {
    headers: {
      authorization: `Bearer ${liveUser.access_token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(pairingTokenBody)),
    },
    body: pairingTokenBody,
  });
  const issuedPairing = pairingToken.status === 200
    ? Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthPairingCredentialResult))(JSON.parse(pairingToken.body))
    : undefined;
  const revokeBody = JSON.stringify({ id: issuedPairing?.id ?? "missing" });
  const revokePairing = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/pairing-links/revoke`, {
    headers: {
      authorization: `Bearer ${liveUser.access_token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(revokeBody)),
    },
    body: revokeBody,
  });
  const revokedExchangeBody = JSON.stringify({ credential: issuedPairing?.credential ?? "missing" });
  const revokedExchange = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/browser-session`, {
    headers: { "content-type": "application/json", "content-length": String(Buffer.byteLength(revokedExchangeBody)) },
    body: revokedExchangeBody,
  });
  const unauthenticatedPairing = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/pairing-token`, {
    headers: { "content-type": "application/json", "content-length": "2" },
    body: "{}",
  });
  record(
    "POST /api/auth/pairing-token and POST /api/auth/pairing-links/revoke",
    "an admin bearer mints an AuthPairingCredentialResult (no-store); revoking the link makes its credential fail at /api/auth/browser-session; no credential is 401",
    issuedPairing?.label === "smoke pairing" &&
      pairingToken.headers["cache-control"] === "no-store" &&
      revokePairing.status === 200 &&
      JSON.parse(revokePairing.body).revoked === true &&
      revokedExchange.status === 401 &&
      unauthenticatedPairing.status === 401,
    `token=${pairingToken.status} ${pairingToken.body.replace(/"credential":"[^"]+"/, '"credential":"<redacted>"').slice(0, 160)} revoke=${revokePairing.status} ${revokePairing.body} exchange=${revokedExchange.status} anon=${unauthenticatedPairing.status}`,
  );

  // --- Review 3B hardening (fourth server): settings deep-merge and validation, /mcp session
  // ownership, scopes and paging, read-only pairing scopes, /oauth/token pairing redemption.
  const hardenTicket = Redacted.value((await mintTicket(fourthPort, liveUser.access_token)).ticket);
  const settingsCall = async (id: string, method: string, payload: Json) =>
    (await rawRpc(fourthPort, hardenTicket, [request(id, method, payload)], 1)).find(
      (message) => message.requestId === id,
    );
  const succeeded = (message: any) => message?._tag === "Exit" && message.exit?._tag === "Success";
  const failedExit = (message: any) => message?._tag === "Exit" && message.exit?._tag === "Failure";
  const readDisk = () => JSON.parse(NodeFS.readFileSync(settingsPath, "utf8"));
  NodeFS.writeFileSync(
    settingsPath,
    `${JSON.stringify({
      ...readDisk(),
      providers: {
        codex: { enabled: true, binaryPath: "/opt/smoke/codex" },
        claudeAgent: { enabled: true, binaryPath: "/opt/smoke/claude" },
      },
      storageCleanup: { worktreeAfterDays: 9, logsAfterDays: 11 },
    })}\n`,
  );
  const codexPatch = await settingsCall("h1", "server.updateSettings", { patch: { providers: { codex: { enabled: false } } } });
  const cleanupPatch = await settingsCall("h2", "server.updateSettings", { patch: { storageCleanup: { logsAfterDays: 14 } } });
  const mergedDisk = readDisk();
  record(
    "P0-4 server.updateSettings deep-merges nested patches",
    "providers.codex.enabled=false keeps codex.binaryPath and claudeAgent; storageCleanup.logsAfterDays keeps worktreeAfterDays; providerInstances survive",
    succeeded(codexPatch) &&
      succeeded(cleanupPatch) &&
      mergedDisk.providers?.codex?.enabled === false &&
      mergedDisk.providers?.codex?.binaryPath === "/opt/smoke/codex" &&
      mergedDisk.providers?.claudeAgent?.binaryPath === "/opt/smoke/claude" &&
      mergedDisk.storageCleanup?.worktreeAfterDays === 9 &&
      mergedDisk.storageCleanup?.logsAfterDays === 14 &&
      mergedDisk.providerInstances?.devReplay?.driver === "acpRegistry",
    `codex=${JSON.stringify(codexPatch?.exit).slice(0, 160)} cleanup=${JSON.stringify(cleanupPatch?.exit).slice(0, 160)} disk=${JSON.stringify(mergedDisk).slice(0, 300)}`,
  );
  const diskBeforeInvalid = NodeFS.readFileSync(settingsPath, "utf8");
  const badProviders = await settingsCall("h3", "server.updateSettings", { patch: { providers: "not-an-object" } });
  const badBoolean = await settingsCall("h4", "server.updateSettings", { patch: { keepAwakeWhileAgentsWork: "yes" } });
  const nullMutation = await settingsCall("h5", "server.updateSettings", { patch: {}, providerInstanceMutation: null });
  record(
    "P0-4/P1-9 server.updateSettings rejects malformed patches before writing",
    "{providers:\"not-an-object\"}, {keepAwakeWhileAgentsWork:\"yes\"} and providerInstanceMutation:null all fail and settings.json is byte-identical",
    failedExit(badProviders) &&
      failedExit(badBoolean) &&
      failedExit(nullMutation) &&
      NodeFS.readFileSync(settingsPath, "utf8") === diskBeforeInvalid,
    `providers=${JSON.stringify(badProviders?.exit).slice(0, 140)} boolean=${JSON.stringify(badBoolean?.exit).slice(0, 140)} null=${JSON.stringify(nullMutation?.exit).slice(0, 140)}`,
  );
  // --- Review 3C P0-1: a client never reads a saved secret, and echoing the redaction keeps it.
  const REDACTED = "\u2022".repeat(6);
  NodeFS.writeFileSync(
    settingsPath,
    `${JSON.stringify({
      ...readDisk(),
      textGenerators: {
        smoke: { kind: "openaiCompatible", baseUrl: "http://127.0.0.1:9/v1", apiKey: "sk-smoke-secret", enabled: true },
      },
      mcpServers: {
        smoke: { transport: { type: "stdio", command: "true", env: [{ name: "TOKEN", value: "mcp-smoke-secret", sensitive: true }] } },
      },
    })}\n`,
  );
  const redactedSettings = (await settingsCall("r1", "server.getSettings", {}))?.exit?.value;
  const redactedConfig = (await settingsCall("r2", "server.getConfig", {}))?.exit?.value?.settings;
  const echoed = await settingsCall("r3", "server.updateSettings", {
    patch: { textGenerators: redactedSettings?.textGenerators ?? {} },
  });
  const echoDisk = readDisk();
  const leaks = JSON.stringify([redactedSettings, redactedConfig, echoed?.exit?.value]).match(/sk-smoke-secret|mcp-smoke-secret/g);
  record(
    "R3C P0-1 settings secrets are redacted for clients and an echoed redaction keeps them",
    "getSettings, getConfig.settings and the updateSettings answer show the apiKey as \u2022x6 and the sensitive MCP env as {value:\"\",valueRedacted:true}; echoing the redacted textGenerators leaves the real key in settings.json",
    leaks === null &&
      redactedSettings?.textGenerators?.smoke?.apiKey === REDACTED &&
      redactedConfig?.textGenerators?.smoke?.apiKey === REDACTED &&
      redactedSettings?.mcpServers?.smoke?.transport?.env?.[0]?.valueRedacted === true &&
      redactedSettings?.mcpServers?.smoke?.transport?.env?.[0]?.value === "" &&
      succeeded(echoed) &&
      echoDisk.textGenerators?.smoke?.apiKey === "sk-smoke-secret" &&
      echoDisk.mcpServers?.smoke?.transport?.env?.[0]?.value === "mcp-smoke-secret",
    `leaks=${JSON.stringify(leaks)} apiKey=${JSON.stringify(redactedSettings?.textGenerators?.smoke?.apiKey)} config=${JSON.stringify(redactedConfig?.textGenerators?.smoke?.apiKey)} mcp=${JSON.stringify(redactedSettings?.mcpServers?.smoke?.transport?.env)} disk=${echoDisk.textGenerators?.smoke?.apiKey === "sk-smoke-secret"}`,
  );
  const concurrentKeys = [
    "fastWorktreeCheckout",
    "enableProviderUpdateChecks",
    "continueThreadsAfterServerUpdate",
    "ghqCloneLayout",
    "removeAgentCreditsOnMerge",
    "promptSuggestionsEnabled",
    "githubStarPromptDismissed",
    "hideTaggedThreads",
  ];
  const currentSettings = (await settingsCall("h6", "server.getSettings", {}))?.exit?.value ?? {};
  const flipped = Object.fromEntries(concurrentKeys.map((key) => [key, currentSettings[key] !== true]));
  const concurrent = await Promise.all(
    concurrentKeys.map((key, index) =>
      settingsCall(`c${index}`, "server.updateSettings", { patch: { [key]: flipped[key]! } }),
    ),
  );
  const concurrentDisk = readDisk();
  record(
    "P0-4 concurrent server.updateSettings never loses a key",
    "eight sockets each flip a different boolean at once; settings.json ends with all eight flips and the nested providers intact",
    concurrent.every(succeeded) &&
      concurrentKeys.every((key) => concurrentDisk[key] === flipped[key]) &&
      concurrentDisk.providers?.codex?.binaryPath === "/opt/smoke/codex",
    `exits=${concurrent.map((message) => message?.exit?._tag).join(",")} disk=${JSON.stringify(Object.fromEntries(concurrentKeys.map((key) => [key, concurrentDisk[key]])))} want=${JSON.stringify(flipped)}`,
  );

  const issueMcpToken = (...extra: string[]) =>
    NodeChildProcess.execFileSync(
      cliBin,
      ["auth", "session", "issue", "--t3-home", t3Home, "--subject", "mcp-client", ...extra, "--token-only"],
      { encoding: "utf8" },
    ).trim();
  const tokenA = issueMcpToken();
  const tokenB = issueMcpToken();
  const fsOnlyToken = issueMcpToken("--scope", "filesystem:read");
  const openMcp = async (token: string) => {
    const init = await mcpPost(token, initialize);
    const id = init.headers["mcp-session-id"] as string | undefined;
    const headers: Record<string, string> = id === undefined ? {} : { "mcp-session-id": id };
    if (init.status === 200) await mcpPost(token, { jsonrpc: "2.0", method: "notifications/initialized" }, headers);
    return { status: init.status, headers };
  };
  const sessionA = await openMcp(tokenA);
  const hijackPost = await mcpPost(tokenB, { jsonrpc: "2.0", id: 30, method: "tools/list" }, sessionA.headers);
  const hijackDelete = await httpRequest("DELETE", `${baseUrl(fourthPort)}/mcp`, {
    headers: { authorization: `Bearer ${tokenB}`, ...sessionA.headers },
  });
  const ownerAfter = await mcpPost(tokenA, { jsonrpc: "2.0", id: 31, method: "tools/list" }, sessionA.headers);
  const putMcp = await httpRequest("PUT", `${baseUrl(fourthPort)}/mcp`, {
    headers: { authorization: `Bearer ${tokenA}`, "content-type": "application/json", "content-length": "2", ...sessionA.headers },
    body: "{}",
  });
  record(
    "P1-1 /mcp sessions are bound to the principal that opened them",
    "token B cannot use or DELETE token A's Mcp-Session-Id (404/403), token A still can, and PUT /mcp is 405 with Allow: POST, DELETE",
    sessionA.status === 200 &&
      [403, 404].includes(hijackPost.status) &&
      [403, 404].includes(hijackDelete.status) &&
      ownerAfter.status === 200 &&
      putMcp.status === 405 &&
      String(putMcp.headers.allow ?? "").includes("POST"),
    `open=${sessionA.status} hijack=${hijackPost.status} hijackDelete=${hijackDelete.status} owner=${ownerAfter.status} put=${putMcp.status} allow=${putMcp.headers.allow}`,
  );
  const fsSession = await openMcp(fsOnlyToken);
  const fsList =
    fsSession.status === 200
      ? await mcpPost(
          fsOnlyToken,
          { jsonrpc: "2.0", id: 32, method: "tools/call", params: { name: "t3_thread_list", arguments: { allProjects: true } } },
          fsSession.headers,
        )
      : undefined;
  const fsBody = fsList === undefined ? undefined : JSON.parse(fsList.body);
  record(
    "P1-1 /mcp enforces orchestration:read on the thread tools",
    "an mcp-client token holding only filesystem:read gets no thread data from t3_thread_list (refused at initialize or as a tool/JSON-RPC error)",
    (fsSession.status !== 200 || fsBody?.error !== undefined || fsBody?.result?.isError === true) &&
      !JSON.stringify(fsBody ?? {}).includes("thread-acp-replay-e2e"),
    `open=${fsSession.status} call=${fsList?.status} ${fsList?.body.slice(0, 200)}`,
  );
  const readTool = async (id: number, args: Json) => {
    const response = await mcpPost(
      tokenA,
      { jsonrpc: "2.0", id, method: "tools/call", params: { name: "t3_thread_read", arguments: args } },
      sessionA.headers,
    );
    return response.status === 200 ? JSON.parse(response.body).result?.structuredContent : undefined;
  };
  const readBase = { threadId: "thread-acp-replay-e2e", view: "activity" };
  const firstRead = await readTool(33, readBase);
  const allPositions: number[] = [];
  const pageOrders: boolean[] = [];
  const ascending = (items: any[]) => items.every((item, index) => index === 0 || items[index - 1].position < item.position);
  const backward: number[] = [];
  let cursor: Json = { ...readBase, limit: 1 };
  for (let page = 0, id = 40; page < 200; page++) {
    const result = await readTool(id++, cursor);
    const items: any[] = result?.items ?? [];
    pageOrders.push(ascending(items));
    backward.unshift(...items.map((item) => item.position));
    if (result?.earlierPosition == null) break;
    cursor = { ...readBase, limit: 1, beforePosition: result.earlierPosition };
  }
  const forward: number[] = [];
  cursor = { ...readBase, limit: 2, afterPosition: -1 };
  for (let page = 0, id = 300; page < 200; page++) {
    const result = await readTool(id++, cursor);
    const items: any[] = result?.items ?? [];
    pageOrders.push(ascending(items));
    forward.push(...items.map((item) => item.position));
    if (result?.hasMore !== true || result?.nextPosition == null) break;
    cursor = { ...readBase, limit: 2, afterPosition: result.nextPosition };
  }
  allPositions.push(...forward);
  const unique = (values: number[]) => new Set(values).size === values.length;
  record(
    "P1-2 t3_thread_read: archived/pinned and lossless ascending paging",
    "a live unarchived, unpinned thread reads archived:false pinned:false; walking beforePosition pages back and afterPosition pages forward visits every activity item exactly once, each page ascending",
    firstRead?.thread?.archived === false &&
      firstRead?.thread?.pinned === false &&
      forward.length > 1 &&
      unique(forward) &&
      unique(backward) &&
      JSON.stringify(backward) === JSON.stringify(forward) &&
      ascending(forward.map((position) => ({ position }))) &&
      pageOrders.every(Boolean),
    `archived=${firstRead?.thread?.archived} pinned=${firstRead?.thread?.pinned} backward=${JSON.stringify(backward)} forward=${JSON.stringify(forward)} orders=${JSON.stringify(pageOrders)}`,
  );
  const textItem = (firstRead?.items ?? []).find((item: any) => typeof item.text === "string" && item.text.length > 1);
  const chunks: any[] = [];
  let textOffset = 1;
  for (let step = 0, id = 600; step < 50 && textItem !== undefined; step++) {
    const result = await readTool(id++, { ...readBase, itemId: textItem.itemId, textOffset });
    const items: any[] = result?.items ?? [];
    chunks.push({ count: items.length, itemIds: items.map((item) => item.itemId), truncated: items[0]?.textTruncated, next: items[0]?.nextTextOffset });
    if (items[0]?.textTruncated !== true) break;
    textOffset = items[0].nextTextOffset;
  }
  record(
    "P1-2 t3_thread_read itemId + textOffset reaches a final chunk",
    "with itemId the page holds only that item, and reading from a non-zero textOffset ends with textTruncated:false (no endless loop)",
    textItem !== undefined &&
      chunks.length > 0 &&
      chunks.every((chunk) => chunk.count === 1 && chunk.itemIds[0] === textItem.itemId) &&
      chunks.at(-1)?.truncated === false,
    `item=${textItem?.itemId} chunks=${JSON.stringify(chunks).slice(0, 300)}`,
  );

  const readOnlyBody = JSON.stringify({ access: "read-only", label: "smoke read-only" });
  const readOnlyPairing = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/pairing-token`, {
    headers: {
      authorization: `Bearer ${liveUser.access_token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(readOnlyBody)),
    },
    body: readOnlyBody,
  });
  const readOnlyIssued = readOnlyPairing.status === 200 ? JSON.parse(readOnlyPairing.body) : undefined;
  const pairingExchange = (subjectToken: string) =>
    formPost(fourthPort, "/oauth/token", {
      grant_type: authContracts.AuthTokenExchangeGrantType,
      subject_token: subjectToken,
      subject_token_type: authContracts.AuthEnvironmentBootstrapTokenType,
      requested_token_type: authContracts.AuthAccessTokenType,
    });
  const readOnlyExchange = await pairingExchange(readOnlyIssued?.credential ?? "missing");
  const readOnlyAccess = readOnlyExchange.status === 200 ? JSON.parse(readOnlyExchange.body).access_token : undefined;
  const readOnlyState = readOnlyAccess === undefined ? undefined : await sessionState(fourthPort, readOnlyAccess);
  const unknownField = await postJson(fourthPort, "/api/auth/pairing-token", liveUser.access_token, { scope: "terminal:operate" });
  record(
    "P0-2 POST /api/auth/pairing-token {access:\"read-only\"} mints only orchestration:read",
    "the credential carries access read-only and redeems to a session whose scopes are exactly [orchestration:read]; an unknown body field is a 400",
    readOnlyIssued?.access === "read-only" &&
      readOnlyState?.state.authenticated === true &&
      JSON.stringify(readOnlyState?.state.scopes) === JSON.stringify(["orchestration:read"]) &&
      unknownField.status === 400,
    `mint=${readOnlyPairing.status} access=${readOnlyIssued?.access} exchange=${readOnlyExchange.status} scopes=${JSON.stringify(readOnlyState?.state.scopes)} unknown=${unknownField.status}`,
  );
  const standardBody = JSON.stringify({ label: "smoke oauth pairing" });
  const standardPairing = await httpRequest("POST", `${baseUrl(fourthPort)}/api/auth/pairing-token`, {
    headers: {
      authorization: `Bearer ${liveUser.access_token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(standardBody)),
    },
    body: standardBody,
  });
  const standardCredential = standardPairing.status === 200 ? JSON.parse(standardPairing.body).credential : "missing";
  const oauthPairing = await pairingExchange(standardCredential);
  const oauthReplay = await pairingExchange(standardCredential);
  record(
    "P1-8 POST /oauth/token redeems a one-time pairing credential",
    "a pairing-token credential exchanges for an access token once; replaying it is refused",
    oauthPairing.status === 200 &&
      typeof JSON.parse(oauthPairing.body).access_token === "string" &&
      oauthReplay.status >= 400,
    `first=${oauthPairing.status} ${oauthPairing.body.replace(/"access_token":"[^"]+"/, '"access_token":"<redacted>"').slice(0, 160)} replay=${oauthReplay.status}`,
  );
  process.kill(fourthServer.pid!, "SIGTERM");
  await waitExit(fourthServer, 15_000);

  // --- t3-cli: pair, browser session cookie, cookie WS ticket, static web.
  const webDist = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-web-dist-"));
  NodeFS.mkdirSync(NodePath.join(webDist, "assets"));
  NodeFS.writeFileSync(NodePath.join(webDist, "index.html"), "<!doctype html><title>t3 smoke</title>");
  NodeFS.writeFileSync(NodePath.join(webDist, "assets", "app-abc12345.js"), "console.log('t3');");
  NodeFS.writeFileSync(NodePath.join(webDist, "assets", "custom-abcdefgh.js"), "console.log('custom');");
  // Like TS http.ts, only files the Vite build manifest names are immutable.
  NodeFS.mkdirSync(NodePath.join(webDist, ".vite"));
  NodeFS.writeFileSync(
    NodePath.join(webDist, ".vite", "manifest.json"),
    JSON.stringify({ "index.html": { file: "assets/app-abc12345.js" } }),
  );
  NodeFS.writeFileSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-secret.txt"), "secret");
  // No server runs on this home yet, so the credential is minted with an explicit --base-url.
  const pairOutput = NodeChildProcess.execFileSync(
    cliBin,
    ["pair", "--t3-home", t3Home, "--base-url", "http://127.0.0.1:1"],
    { encoding: "utf8" },
  );
  let noServerPair = "";
  try {
    NodeChildProcess.execFileSync(cliBin, ["pair", "--t3-home", t3Home], { encoding: "utf8", stdio: "pipe" });
    noServerPair = "succeeded";
  } catch (cause: any) {
    noServerPair = `${cause.status}:${String(cause.stderr ?? cause.stdout ?? "")}`;
  }
  const credential = /Token: (\S+)/.exec(pairOutput)?.[1] ?? "";
  const cliJson = (...cliArgs: string[]) =>
    JSON.parse(NodeChildProcess.execFileSync(cliBin, [...cliArgs, "--t3-home", t3Home], { encoding: "utf8" }));
  const createdLink = cliJson("auth", "pairing", "create", "--label", "cli smoke", "--json");
  const listedBefore = cliJson("auth", "pairing", "list", "--json");
  NodeChildProcess.execFileSync(cliBin, ["auth", "pairing", "revoke", createdLink.id, "--t3-home", t3Home]);
  const listedAfter = cliJson("auth", "pairing", "list", "--json");
  const cliPort = await freePort();
  const cliServer = NodeChildProcess.spawn(
    cliBin,
    ["--t3-home", t3Home, "--port", String(cliPort), "--web-dist", webDist],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  spawnedChildren.push(cliServer);
  cliServer.stdout?.pipe(process.stdout);
  cliServer.stderr?.pipe(process.stderr);
  await waitListening(cliServer, cliPort);
  // No --base-url: like TS `t3 pair`, the CLI finds the live server through
  // <stateDir>/server-runtime.json (pid alive, /.well-known/t3/environment answers).
  const discoveredPair = NodeChildProcess.execFileSync(cliBin, ["pair", "--t3-home", t3Home], { encoding: "utf8" });
  const discoveredOrigin = /Pairing URL: (http:\/\/127\.0\.0\.1:(\d+))\/pair#token=\S+/.exec(discoveredPair);
  const runtimeState = JSON.parse(NodeFS.readFileSync(NodePath.join(userDataDir, "server-runtime.json"), "utf8"));
  const discoveredProbe = discoveredOrigin === null ? undefined : await httpRequest("GET", `${discoveredOrigin[1]}/.well-known/t3/environment`);
  record(
    "t3 pair discovers the running server",
    "t3 pair without --base-url reads <stateDir>/server-runtime.json ({version:1,pid,port,origin,startedAt,serverVersion}), checks the pid and probes the origin, then prints the TS lines; with no live server it exits 1 naming the paths it checked, like TS NoRunningServerError: Pairing with <label> (<origin>), Pairing URL, Token, Expires",
    discoveredOrigin !== null &&
      Number(discoveredOrigin[2]) === cliPort &&
      runtimeState.version === 1 &&
      runtimeState.port === cliPort &&
      runtimeState.origin === discoveredOrigin[1] &&
      /^Pairing with .+ \(http:\/\/127\.0\.0\.1:\d+\)\.$/m.test(discoveredPair) &&
      /^Token: \S+$/m.test(discoveredPair) &&
      /^Expires: \S+$/m.test(discoveredPair) &&
      discoveredProbe?.status === 200 &&
      noServerPair.startsWith("1:") &&
      noServerPair.includes("No running T3 Code server found."),
    `origin=${discoveredOrigin?.[1]} cli=${cliPort} noServer=${JSON.stringify(noServerPair.slice(0, 80))} state=${JSON.stringify(runtimeState)} probe=${discoveredProbe?.status}`,
  );
  const exchangeBody = JSON.stringify({ credential });
  const browserSession = await httpRequest("POST", `${baseUrl(cliPort)}/api/auth/browser-session`, {
    headers: { "content-type": "application/json", "content-length": String(Buffer.byteLength(exchangeBody)) },
    body: exchangeBody,
  });
  const setCookie = ([] as string[]).concat(browserSession.headers["set-cookie"] ?? []);
  const cookie = setCookie[0]?.split(";")[0] ?? "";
  const replayed = await httpRequest("POST", `${baseUrl(cliPort)}/api/auth/browser-session`, {
    headers: { "content-type": "application/json", "content-length": String(Buffer.byteLength(exchangeBody)) },
    body: exchangeBody,
  });
  const browserResult = browserSession.status === 200
    ? Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthBrowserSessionResult))(JSON.parse(browserSession.body))
    : undefined;
  record(
    "t3-cli pair -> POST /api/auth/browser-session sets an HttpOnly cookie",
    "the minted one-time credential exchanges for an AuthBrowserSessionResult and a HttpOnly; SameSite=Lax; Path=/ session cookie with no-store; replaying it fails 401",
    credential.length > 0 &&
      browserResult?.sessionMethod === "browser-session-cookie" &&
      /HttpOnly/i.test(setCookie[0] ?? "") &&
      /SameSite=Lax/i.test(setCookie[0] ?? "") &&
      /Path=\//.test(setCookie[0] ?? "") &&
      browserSession.headers["cache-control"] === "no-store" &&
      replayed.status === 401,
    `pair=${JSON.stringify(pairOutput).slice(0, 120)} status=${browserSession.status} cookie=${setCookie[0]?.replace(/=[^;]+/, "=<token>")} replay=${replayed.status}`,
  );
  const cliRevokedBody = JSON.stringify({ credential: createdLink.credential });
  const cliRevokedExchange = await httpRequest("POST", `${baseUrl(cliPort)}/api/auth/browser-session`, {
    headers: { "content-type": "application/json", "content-length": String(Buffer.byteLength(cliRevokedBody)) },
    body: cliRevokedBody,
  });
  record(
    "t3-cli auth pairing create / list / revoke",
    "create prints a JSON pairing link, list shows it, revoke removes it, and the served /api/auth/browser-session refuses its credential",
    typeof createdLink.credential === "string" &&
      (listedBefore as any[]).some((link) => link.id === createdLink.id) &&
      !(listedAfter as any[]).some((link) => link.id === createdLink.id) &&
      cliRevokedExchange.status === 401,
    `created=${createdLink.id} before=${(listedBefore as any[]).length} after=${(listedAfter as any[]).length} exchange=${cliRevokedExchange.status}`,
  );
  const cookieSession = await httpRequest("GET", `${baseUrl(cliPort)}/api/auth/session`, { headers: { cookie } });
  const cookieState = Schema.decodeUnknownSync(sessionStateCodec)(JSON.parse(cookieSession.body));
  const cookieTicketResponse = await httpRequest("POST", `${baseUrl(cliPort)}/api/auth/websocket-ticket/rpc`, {
    headers: { cookie, "content-length": "0" },
  });
  record(
    "cookie session: GET /api/auth/session and a cookie-minted WS ticket",
    "the browser cookie authenticates the session route as browser-session-cookie and mints an rpc WebSocket ticket",
    cookieState.authenticated === true &&
      cookieState.sessionMethod === "browser-session-cookie" &&
      cookieTicketResponse.status === 200,
    `state=${JSON.stringify(cookieState).slice(0, 200)} ticket=${cookieTicketResponse.status}`,
  );
  const cookieTicket = Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthWebSocketTicketResult))(
    JSON.parse(cookieTicketResponse.body),
  );
  await withClient(cliPort, Redacted.value(cookieTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const persisted = yield* client["server.getSettings"]({});
      record(
        "cookie WS: the TS client connects over /ws and settings persisted across restart",
        "the t3-cli server (a restart of the same home) answers getSettings over the cookie-minted ticket with the earlier updateSettings patch",
        persisted.keepAwakeWhileAgentsWork === false,
        `keepAwakeWhileAgentsWork=${persisted.keepAwakeWhileAgentsWork}`,
      );
    }),
  );
  const indexPage = await httpRequest("GET", `${baseUrl(cliPort)}/`);
  const asset = await httpRequest("GET", `${baseUrl(cliPort)}/assets/app-abc12345.js`);
  const spaRoute = await httpRequest("GET", `${baseUrl(cliPort)}/settings/providers`);
  const traversal = await rawHttpStatus(cliPort, "/..%2f..%2ft3-smoke-secret.txt");
  const dotdot = await rawHttpStatus(cliPort, "/assets/../../t3-smoke-secret.txt");
  const apiMiss = await httpRequest("GET", `${baseUrl(cliPort)}/api/nope`);
  record(
    "t3-cli --web-dist serves the web app",
    "index.html with no-cache, Vite-manifest hashed assets immutable with a JS MIME type, SPA routes fall back to index.html; ../ traversal and unknown /api paths are 404",
    indexPage.status === 200 &&
      indexPage.body.includes("t3 smoke") &&
      String(indexPage.headers["cache-control"]).includes("no-cache") &&
      asset.status === 200 &&
      /javascript/.test(String(asset.headers["content-type"])) &&
      String(asset.headers["cache-control"]).includes("immutable") &&
      spaRoute.status === 200 &&
      spaRoute.body.includes("t3 smoke") &&
      traversal === 404 &&
      dotdot === 404 &&
      apiMiss.status === 404,
    `index=${indexPage.status} ${indexPage.headers["cache-control"]} asset=${asset.status} ${asset.headers["content-type"]} ${asset.headers["cache-control"]} spa=${spaRoute.status} traversal=${traversal} dotdot=${dotdot} api=${apiMiss.status}`,
  );

  // --- Review 3B hardening (cookie server): CSWSH/CSRF origin checks, JSON content type, cookie
  // name, re-pairing replaces the browser session, static web escapes and cache rules.
  const cliBase = baseUrl(cliPort);
  const evil = { origin: "https://evil.example", "sec-fetch-site": "cross-site" };
  const cookiePost = (path: string, body: string, headers: Record<string, string>) =>
    httpRequest("POST", `${cliBase}${path}`, {
      headers: { cookie, "content-length": String(Buffer.byteLength(body)), ...headers },
      body,
    });
  const crossSession = await httpRequest("GET", `${cliBase}/api/auth/session`, { headers: { cookie, ...evil } });
  const crossTicket = await cookiePost("/api/auth/websocket-ticket/rpc", "", evil);
  const crossPairing = await cookiePost("/api/auth/pairing-token", "{}", { ...evil, "content-type": "application/json" });
  const crossRevoke = await cookiePost("/api/auth/clients/revoke", JSON.stringify({ sessionId: "session-none" }), {
    ...evil,
    "content-type": "application/json",
  });
  const crossWs = await rawWsStatus(cliPort, "/ws?orchestrationProtocol=2", { cookie, ...evil });
  const sameOriginSession = await httpRequest("GET", `${cliBase}/api/auth/session`, {
    headers: { cookie, origin: cliBase },
  });
  const sameOriginWs = await rawWsStatus(cliPort, "/ws?orchestrationProtocol=2", { cookie, origin: cliBase });
  const plainPairing = await cookiePost("/api/auth/pairing-token", "{}", { "content-type": "text/plain" });
  record(
    "P0-1 cross-origin cookie requests are refused (CSWSH/CSRF)",
    "with Origin https://evil.example + Sec-Fetch-Site cross-site the cookie is ignored: /api/auth/session unauthenticated, websocket-ticket / pairing-token / clients/revoke 401, /ws not upgraded; the same cookie from the app's own origin works; a text/plain JSON POST is 415/400",
    JSON.parse(crossSession.body).authenticated === false &&
      crossTicket.status === 401 &&
      crossPairing.status === 401 &&
      crossRevoke.status === 401 &&
      crossWs !== 101 &&
      JSON.parse(sameOriginSession.body).authenticated === true &&
      sameOriginWs === 101 &&
      [400, 415].includes(plainPairing.status),
    `session=${crossSession.body.slice(0, 60)} ticket=${crossTicket.status} pairing=${crossPairing.status} revoke=${crossRevoke.status} ws=${crossWs} same=${sameOriginSession.body.slice(0, 40)} sameWs=${sameOriginWs} plain=${plainPairing.status}`,
  );
  const cookieName = cookie.split("=")[0] ?? "";
  const userDataStateDir = NodePath.join(t3Home, "userdata");
  const expectedCookieName = `t3_session_${cliPort}_${NodeCrypto.createHash("sha256").update(userDataStateDir).digest("hex").slice(0, 12)}`;
  const secondPair = NodeChildProcess.execFileSync(cliBin, ["pair", "--t3-home", t3Home], { encoding: "utf8" });
  const secondCredential = /Token: (\S+)/.exec(secondPair)?.[1] ?? "";
  const repairBody = JSON.stringify({ credential: secondCredential });
  const repaired = await cookiePost("/api/auth/browser-session", repairBody, { "content-type": "application/json" });
  const newCookie = ([] as string[]).concat(repaired.headers["set-cookie"] ?? [])[0]?.split(";")[0] ?? "";
  const oldAfter = await httpRequest("GET", `${cliBase}/api/auth/session`, { headers: { cookie } });
  const newAfter = await httpRequest("GET", `${cliBase}/api/auth/session`, { headers: { cookie: newCookie } });
  record(
    "P1-8 session cookie name and re-pairing",
    "the cookie is named like TS resolveSessionCookieName (web mode, loopback: t3_session_<port>_<sha256(stateDir)[0..12]>); pairing again with the old cookie present revokes the old browser session",
    cookieName === expectedCookieName &&
      repaired.status === 200 &&
      newCookie.startsWith(`${expectedCookieName}=`) &&
      JSON.parse(oldAfter.body).authenticated === false &&
      JSON.parse(newAfter.body).authenticated === true,
    `cookie=${cookieName} expected=${expectedCookieName} repaired=${repaired.status} old=${oldAfter.body.slice(0, 40)} new=${newAfter.body.slice(0, 40)}`,
  );
  NodeFS.writeFileSync(NodePath.join(webDist, "assets", "logo.png"), "png");
  NodeFS.writeFileSync(NodePath.join(webDist, "assets", "sub.html"), "<p>sub</p>");
  NodeFS.symlinkSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-secret.txt"), NodePath.join(webDist, "escape_noext"));
  const doubleSlash = await rawHttpStatus(cliPort, "//api/nonexistent");
  const dotSlash = await rawHttpStatus(cliPort, "/./api/nonexistent");
  const logo = await httpRequest("GET", `${cliBase}/assets/logo.png`);
  const unlisted = await httpRequest("GET", `${cliBase}/assets/custom-abcdefgh.js`);
  const subHtml = await httpRequest("GET", `${cliBase}/assets/sub.html`);
  const escapeNoExt = await httpRequest("GET", `${cliBase}/escape_noext`);
  NodeFS.rmSync(NodePath.join(webDist, "index.html"));
  NodeFS.writeFileSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-outside-index.html"), "<title>outside secret</title>");
  NodeFS.symlinkSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-outside-index.html"), NodePath.join(webDist, "index.html"));
  const escapedIndex = await httpRequest("GET", `${cliBase}/`);
  const escapedSpa = await httpRequest("GET", `${cliBase}/settings/providers`);
  record(
    "P0-3/P2-1 static web refuses escapes and caches only hashed assets",
    "//api/x and /./api/x are 404 (not SPA HTML); an extensionless symlink out of --web-dist is 404; an index.html symlinked outside --web-dist is 404 on / and SPA routes; logo.png, sub.html and a hash-named file the Vite manifest does not list are not immutable",
    doubleSlash === 404 &&
      dotSlash === 404 &&
      escapeNoExt.status === 404 &&
      !escapeNoExt.body.includes("secret") &&
      escapedIndex.status === 404 &&
      escapedSpa.status === 404 &&
      !escapedIndex.body.includes("outside secret") &&
      !escapedSpa.body.includes("outside secret") &&
      logo.status === 200 &&
      !String(logo.headers["cache-control"]).includes("immutable") &&
      subHtml.status === 200 &&
      !String(subHtml.headers["cache-control"]).includes("immutable") &&
      unlisted.status === 200 &&
      !String(unlisted.headers["cache-control"]).includes("immutable"),
    `//=${doubleSlash} /./=${dotSlash} noext=${escapeNoExt.status} index=${escapedIndex.status} spa=${escapedSpa.status} logo=${logo.headers["cache-control"]} sub=${subHtml.headers["cache-control"]} unlisted=${unlisted.headers["cache-control"]}`,
  );
  NodeFS.rmSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-outside-index.html"), { force: true });
  process.kill(cliServer.pid!, "SIGTERM");
  await waitExit(cliServer, 15_000);
  NodeFS.rmSync(webDist, { recursive: true, force: true });
  NodeFS.rmSync(NodePath.join(NodeOS.tmpdir(), "t3-smoke-secret.txt"), { force: true });
  }

  // ---------------------------------------------------------------------------
  // Convergence: the satellite RPCs and their HTTP routes, decoded by the real TS client.
  // Checkpoint diffs read checkpoint rows the TS ProjectionStore projected and TS-named refs in a
  // real repository; the MCP gateway list is recomputed from the TS helpers McpSignIn uses; an
  // attachment uploads, serves through a signed asset URL and deletes. `t3 update --check` and
  // `--verify` read a release manifest from a local server.
  // ---------------------------------------------------------------------------
  {
  const cliBin = NodePath.join(NodePath.dirname(serverBin), "t3-cli");
  const CheckpointService = await repoModule("apps/server/src/orchestration-v2/CheckpointService.ts");
  const checkpointErrors = await repoModule("apps/server/src/checkpointing/Errors.ts");
  const agentToolsContracts = await repoModule("packages/contracts/src/agentTools.ts");
  const { resolveAgentTools } = await repoModule("apps/server/src/mcp/resolveAgentTools.ts");
  const { parseCredentialDestination } = await repoModule("apps/server/src/mcp/mcpUpstreamDestination.ts");

  // A real repository: a baseline commit and a turn-1 commit behind the TS checkpoint refs.
  const diffRepo = NodeFS.mkdtempSync(NodePath.join(t3Home, "convergence-repo-"));
  const git = (...gitArgs: string[]) =>
    NodeChildProcess.execFileSync(
      "git",
      ["-c", "user.name=T3 Smoke", "-c", "user.email=smoke@t3.invalid", "-c", "commit.gpgsign=false", ...gitArgs],
      { cwd: diffRepo, encoding: "utf8" },
    );
  git("init", "-q");
  NodeFS.writeFileSync(NodePath.join(diffRepo, "notes.txt"), "alpha\nbeta\n");
  NodeFS.writeFileSync(NodePath.join(diffRepo, "spacing.txt"), "one two\n");
  git("add", "-A");
  git("commit", "-q", "-m", "baseline");
  const baselineSha = git("rev-parse", "HEAD").trim();
  NodeFS.writeFileSync(NodePath.join(diffRepo, "notes.txt"), "alpha\nbeta, revised\n");
  NodeFS.writeFileSync(NodePath.join(diffRepo, "spacing.txt"), "one   two\n");
  NodeFS.writeFileSync(NodePath.join(diffRepo, "added.txt"), "turn one\n");
  git("add", "-A");
  git("commit", "-q", "-m", "turn 1");
  const turnSha = git("rev-parse", "HEAD").trim();

  // thread-two's seeded run is completed, so it is turn 1 of the thread.
  const DIFF_THREAD = THREAD_IDS[1]!;
  const DIFF_RUN = `run:${DIFF_THREAD}:1`;
  const DIFF_NODE = `node:${DIFF_THREAD}:1`;
  const DIFF_SCOPE = `checkpoint-scope:${DIFF_THREAD}:root`;
  const [baselineRef, turnRef] = await Effect.runPromise(
    Effect.all(
      [0, 1].map((ordinalWithinScope) =>
        CheckpointService.checkpointRefForScopeOrdinal({ scopeId: DIFF_SCOPE, ordinalWithinScope }),
      ),
    ).pipe(Effect.provide(Digest.layerWebCrypto)),
  );
  git("update-ref", baselineRef, baselineSha);
  git("update-ref", turnRef, turnSha);
  const checkpointAt = iso(70);
  const decodeCheckpointEvent = Schema.decodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2DomainEvent));
  const checkpointEvent = (ordinal: number, ref: string) => ({
    id: `event:${DIFF_THREAD}:checkpoint:${ordinal}`,
    type: "checkpoint.captured",
    threadId: DIFF_THREAD,
    nodeId: DIFF_NODE,
    occurredAt: checkpointAt,
    ...(ordinal === 0 ? {} : { runId: DIFF_RUN }),
    payload: {
      id: `checkpoint:${DIFF_THREAD}:${ordinal}`,
      threadId: DIFF_THREAD,
      scopeId: DIFF_SCOPE,
      runId: ordinal === 0 ? null : DIFF_RUN,
      nodeId: DIFF_NODE,
      parentCheckpointId: ordinal === 0 ? null : `checkpoint:${DIFF_THREAD}:0`,
      ordinalWithinScope: ordinal,
      appRunOrdinal: ordinal === 0 ? null : ordinal,
      ref,
      status: "ready",
      files: [],
      capturedAt: checkpointAt,
    },
  });
  await Effect.runPromise(
    Effect.gen(function* () {
      const projections = yield* ProjectionStore.ProjectionStoreV2;
      const sql = yield* SqlClient.SqlClient;
      for (const event of [
        {
          id: `event:${DIFF_THREAD}:checkpoint-scope`,
          type: "checkpoint-scope.created",
          threadId: DIFF_THREAD,
          runId: DIFF_RUN,
          nodeId: DIFF_NODE,
          occurredAt: checkpointAt,
          payload: {
            id: DIFF_SCOPE,
            threadId: DIFF_THREAD,
            runId: DIFF_RUN,
            nodeId: DIFF_NODE,
            parentScopeId: null,
            providerThreadId: `provider-thread:${DIFF_THREAD}`,
            kind: "root_run",
            ordinalWithinParent: 0,
            advancesAppRunCount: true,
            cwd: diffRepo,
            createdAt: checkpointAt,
          },
        },
        checkpointEvent(0, baselineRef),
        checkpointEvent(1, turnRef),
      ]) {
        yield* sql.withTransaction(projections.apply(decodeCheckpointEvent(event)));
      }
    }).pipe(
      Effect.provide(
        ProjectionStore.layer.pipe(
          Layer.provideMerge(NodeSqliteClient.layer({ filename: dbPath })),
          Layer.provide(Digest.layerWebCrypto),
        ),
      ),
      Effect.scoped,
    ),
  );
  {
    const db = new NodeSQLite.DatabaseSync(dbPath);
    db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    db.close();
  }
  const diffRunStatus = queryDb(
    "SELECT status FROM orchestration_v2_projection_runs WHERE run_id = ?",
    DIFF_RUN,
  )[0]?.status;
  // The patch TS CheckpointStore.diffCheckpoints asks git for (GitVcsDriver.ts), between the refs.
  const tsCheckpointPatch = (from: string, to: string, ignoreWhitespace: boolean) =>
    git(
      "-c", "diff.relative=false", "-c", "diff.suppressBlankEmpty=false", "diff", "--patch",
      "--no-color", "--no-ext-diff", "--no-textconv", "--submodule=short", "--src-prefix=a/", "--dst-prefix=b/",
      ...(ignoreWhitespace ? ["--ignore-all-space"] : []),
      `${from}^{commit}`, `${to}^{commit}`,
    );

  // The gateway's servers, with a secret in every place one can hide.
  const convergenceSettingsPath = NodePath.join(userDataDir, "settings.json");
  const gatewaySettings = {
    mcpGatewayEnabled: true,
    mcpServers: {
      github: {
        enabled: true,
        transport: {
          type: "http",
          url: "https://api.example.com/mcp",
          headers: [{ name: "Authorization", value: "Bearer SMOKE-SECRET-HEADER", sensitive: true }],
        },
      },
      local: {
        transport: {
          type: "stdio",
          command: "node",
          args: ["server.js", "--port", "1"],
          env: [{ name: "API_KEY", value: "SMOKE-SECRET-ENV", sensitive: true }],
        },
      },
      plain: { transport: { type: "http", url: "http://mcp.example.com/mcp" } },
      off: { enabled: false, transport: { type: "http", url: "https://off.example.com/mcp" } },
    },
  };
  NodeFS.writeFileSync(convergenceSettingsPath, `${JSON.stringify(gatewaySettings)}\n`);
  // McpSignIn.gatewayServers on a server without OAuth or icon services, from the TS helpers.
  const tsGatewaySettings = Schema.decodeUnknownSync(settingsCodec)(gatewaySettings);
  const tsSwitchedOn = new Set(resolveAgentTools(tsGatewaySettings, null).servers.map((server: any) => server.name));
  const tsGatewayServers = {
    enabled: tsGatewaySettings.mcpGatewayEnabled,
    servers: Object.entries(tsGatewaySettings.mcpServers as Record<string, any>)
      .map(([name, config]) => ({ name, transport: config.transport }))
      .toSorted((left, right) => left.name.localeCompare(right.name))
      .map((server) => {
        const unavailable =
          server.transport.type !== "http"
            ? "runs-locally"
            : !tsSwitchedOn.has(server.name)
              ? "turned-off"
              : parseCredentialDestination(server.transport.url) === undefined
                ? "insecure-address"
                : tsGatewaySettings.mcpGatewayEnabled
                  ? undefined
                  : "labs-off";
        return {
          name: server.name,
          summary: agentToolsContracts.mcpServerTransportSummary(server.transport),
          ...(unavailable === undefined ? {} : { unavailable }),
          signIn: "no-sign-in",
        };
      }),
  };

  const convergencePort = await freePort();
  const convergenceServer = await spawnServer(convergencePort);
  await waitListening(convergenceServer, convergencePort);
  const convergenceBase = baseUrl(convergencePort);
  const fullConvergence = await exchangeToken(convergencePort);
  const fullConvergenceTicket = await mintTicket(convergencePort, fullConvergence.access_token);
  const uploadText = "converged attachment body\n";
  await withClient(convergencePort, Redacted.value(fullConvergenceTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      // --- orchestration.getTurnDiff / getFullThreadDiff.
      const turnDiff = yield* client["orchestration.getTurnDiff"]({
        threadId: DIFF_THREAD,
        fromTurnCount: 0,
        toTurnCount: 1,
        ignoreWhitespace: false,
      });
      const expectedTurnPatch = tsCheckpointPatch(baselineRef, turnRef, false);
      record(
        "orchestration.getTurnDiff answers the real patch between TS checkpoint refs",
        "checkpoint-scope.created + checkpoint.captured applied by the TS ProjectionStore, refs named by TS checkpointRefForScopeOrdinal in a real repository; the Rust patch equals the git diff TS CheckpointStore runs, and the TS client decodes ThreadTurnDiff",
        diffRunStatus === "completed" &&
          turnDiff.threadId === DIFF_THREAD &&
          turnDiff.fromTurnCount === 0 &&
          turnDiff.toTurnCount === 1 &&
          turnDiff.repositories === undefined &&
          turnDiff.diff === expectedTurnPatch &&
          turnDiff.diff.includes("+beta, revised") &&
          turnDiff.diff.includes("b/added.txt") &&
          turnDiff.diff.includes("spacing.txt"),
        `run=${diffRunStatus} range=${turnDiff.fromTurnCount}..${turnDiff.toTurnCount} bytes=${turnDiff.diff.length}/${expectedTurnPatch.length} equal=${turnDiff.diff === expectedTurnPatch}`,
      );
      const fullDiff = yield* client["orchestration.getFullThreadDiff"]({ threadId: DIFF_THREAD, toTurnCount: 1 });
      const expectedFullPatch = tsCheckpointPatch(baselineRef, turnRef, true);
      record(
        "orchestration.getFullThreadDiff ignores whitespace by default like TS",
        "the full-thread range 0..1 with ignoreWhitespace omitted equals git diff --ignore-all-space between the same refs, so the whitespace-only spacing.txt edit has no hunk",
        fullDiff.fromTurnCount === 0 &&
          fullDiff.toTurnCount === 1 &&
          fullDiff.diff === expectedFullPatch &&
          !fullDiff.diff.includes("+one   two"),
        `bytes=${fullDiff.diff.length}/${expectedFullPatch.length} equal=${fullDiff.diff === expectedFullPatch}`,
      );
      const beyond = yield* Effect.exit(
        client["orchestration.getTurnDiff"]({ threadId: DIFF_THREAD, fromTurnCount: 1, toTurnCount: 2 }),
      );
      const beyondError: any = Exit.isFailure(beyond) ? Cause.squash(beyond.cause) : null;
      const tsBeyond = new checkpointErrors.CheckpointTurnRangeUnavailableError({
        operation: "CheckpointDiffQuery.getTurnDiff",
        threadId: DIFF_THREAD,
        requestedTurnCount: 2,
        availableTurnCount: 1,
      }).message;
      const missing = yield* Effect.exit(
        client["orchestration.getFullThreadDiff"]({ threadId: "thread-convergence-missing", toTurnCount: 1 }),
      );
      const missingError: any = Exit.isFailure(missing) ? Cause.squash(missing.cause) : null;
      // TS getFullThreadDiff delegates to getTurnDiff, whose errors name that operation.
      const tsMissing = new checkpointErrors.CheckpointThreadNotFoundError({
        operation: "CheckpointDiffQuery.getTurnDiff",
        threadId: "thread-convergence-missing",
      }).message;
      record(
        "checkpoint diff failures carry the TS error and cause",
        "a range past the last turn is OrchestrationGetTurnDiffError('Failed to load turn diff') caused by TS CheckpointTurnRangeUnavailableError's message; an unknown thread is OrchestrationGetFullThreadDiffError caused by CheckpointThreadNotFoundError's",
        beyondError?._tag === "OrchestrationGetTurnDiffError" &&
          beyondError?.message === "Failed to load turn diff" &&
          beyondError?.cause?.message === tsBeyond &&
          missingError?._tag === "OrchestrationGetFullThreadDiffError" &&
          missingError?.message === "Failed to load full thread diff" &&
          missingError?.cause?.message === tsMissing,
        `beyond=${beyondError?._tag}/${beyondError?.cause?.message} missing=${missingError?._tag}/${missingError?.cause?.message}`,
      );

      // --- mcpGateway.servers / mcpGateway.serverIcons.
      const gateway = yield* client["mcpGateway.servers"]({});
      const icons = yield* client["mcpGateway.serverIcons"]({});
      const gatewayText = JSON.stringify([gateway, icons]);
      record(
        "mcpGateway.servers and serverIcons match TS McpSignIn without leaking a secret",
        "settings.json holds four servers with secrets in headers and env; the Rust list equals the one recomputed with TS resolveAgentTools, mcpServerTransportSummary and parseCredentialDestination (local runs-locally, off turned-off, plain insecure-address), icons are empty, and no secret or header/env name is answered",
        eqJson(wire(gateway), tsGatewayServers) &&
          eqJson(wire(icons), { icons: {} }) &&
          !["SMOKE-SECRET-HEADER", "SMOKE-SECRET-ENV", "Authorization", "API_KEY"].some((secret) =>
            gatewayText.includes(secret),
          ),
        `rust=${JSON.stringify(wire(gateway))} ts=${JSON.stringify(tsGatewayServers)}`,
      );

      // --- attachments.createUploadUrl -> POST upload -> assets.createUrl -> GET asset -> delete.
      const issued = yield* client["attachments.createUploadUrl"]({
        type: "file",
        name: "converged.txt",
        mimeType: "text/plain",
        sizeBytes: Buffer.byteLength(uploadText),
      });
      const uploadToken = issued.relativeUrl.replace(/^\/api\/attachments\/upload\//, "");
      const uploaded = yield* Effect.promise(() =>
        httpRequest("POST", `${convergenceBase}/api/attachments/upload/${uploadToken}`, {
          headers: { "content-type": "text/plain", "content-length": String(Buffer.byteLength(uploadText)) },
          body: uploadText,
        }),
      );
      const forgedUpload = yield* Effect.promise(() =>
        httpRequest("POST", `${convergenceBase}/api/attachments/upload/${uploadToken.slice(0, -2)}xx`, {
          headers: { "content-type": "text/plain", "content-length": String(Buffer.byteLength(uploadText)) },
          body: uploadText,
        }),
      );
      const signed = yield* client["assets.createUrl"]({
        resource: { _tag: "attachment", attachmentId: issued.attachmentId, fileName: "converged.txt", mimeType: "text/plain" },
      });
      const assetPath = signed.relativeUrl.replace(/^\/api\/assets\//, "");
      const served = yield* Effect.promise(() => httpRequest("GET", `${convergenceBase}/api/assets/${assetPath}`));
      const forgedAsset = yield* Effect.promise(() =>
        httpRequest("GET", `${convergenceBase}/api/assets/${assetPath.replace(/^[^/]+/, "forged-token")}`),
      );
      record(
        "attachments.createUploadUrl -> POST /api/attachments/upload/* -> assets.createUrl -> GET /api/assets/* round-trips",
        "the TS client decodes AttachmentCreateUploadUrlResult and AssetCreateUrlResult (their relativeUrl patterns); the signed upload stores the bytes (204), a forged upload token is refused, the signed asset URL serves the same bytes as a nosniff download, and a forged asset token is refused",
        issued.relativeUrl.startsWith("/api/attachments/upload/") &&
          uploaded.status === 204 &&
          forgedUpload.status >= 400 &&
          signed.relativeUrl.startsWith("/api/assets/") &&
          served.status === 200 &&
          served.body === uploadText &&
          served.headers["x-content-type-options"] === "nosniff" &&
          String(served.headers["content-disposition"]).startsWith("attachment") &&
          forgedAsset.status >= 400 &&
          !forgedAsset.body.includes(uploadText.trim()),
        `id=${issued.attachmentId} upload=${uploaded.status} forgedUpload=${forgedUpload.status} served=${served.status} type=${served.headers["content-type"]} disposition=${served.headers["content-disposition"]} forgedAsset=${forgedAsset.status}`,
      );
      yield* client["attachments.delete"]({ attachmentId: issued.attachmentId });
      const afterDelete = yield* Effect.promise(() => httpRequest("GET", `${convergenceBase}/api/assets/${assetPath}`));
      record(
        "attachments.delete removes the upload",
        "after attachments.delete the still-signed asset URL no longer serves the bytes",
        afterDelete.status === 404 && !afterDelete.body.includes(uploadText.trim()),
        `afterDelete=${afterDelete.status} body=${afterDelete.body.slice(0, 80)}`,
      );
    }),
  );

  // A read-only session may read diffs and the gateway list but never upload.
  const readOnlyConvergence = await exchangeToken(convergencePort, authContracts.AuthOrchestrationReadScope);
  const readOnlyConvergenceTicket = await mintTicket(convergencePort, readOnlyConvergence.access_token);
  await withClient(convergencePort, Redacted.value(readOnlyConvergenceTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const readDiff = yield* Effect.exit(
        client["orchestration.getTurnDiff"]({ threadId: DIFF_THREAD, fromTurnCount: 0, toTurnCount: 1 }),
      );
      const denied = yield* Effect.exit(
        client["attachments.createUploadUrl"]({ type: "file", name: "x.txt", mimeType: "text/plain", sizeBytes: 1 }),
      );
      const deniedError: any = Exit.isFailure(denied) ? Cause.squash(denied.cause) : null;
      record(
        "satellite RPC scopes: read-only reads diffs, cannot upload",
        "an orchestration:read session gets getTurnDiff and is refused attachments.createUploadUrl",
        Exit.isSuccess(readDiff) && Exit.isFailure(denied),
        `diff=${Exit.isSuccess(readDiff)} denied=${JSON.stringify(deniedError)?.slice(0, 200)}`,
      );
    }),
  );
  // ---------------------------------------------------------------------------
  // Wave 4A: orchestration queries, project creation, favicons, chat attachments and server
  // diagnostics, every success decoded by the real TS client's contract schemas.
  // ---------------------------------------------------------------------------
  const wave4aThread = THREAD_IDS[0]!;
  const faviconRoot = NodeFS.mkdtempSync(NodePath.join(t3Home, "wave4a-favicon-"));
  const faviconPng = Buffer.from("89504e470d0a1a0a0000000d49484452", "hex");
  NodeFS.writeFileSync(NodePath.join(faviconRoot, "favicon.png"), faviconPng);
  // Each bootstrap exchange replaces the previous session, so this block exchanges its own.
  const wave4aFull = await exchangeToken(convergencePort);
  const wave4aFullTicket = await mintTicket(convergencePort, wave4aFull.access_token);
  await withClient(convergencePort, Redacted.value(wave4aFullTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const family = yield* client["orchestration.getThreadFamily"]({ threadId: wave4aThread });
      const worktree = yield* client["orchestration.getWorktreeThreadIds"]({ worktreePath: "/wave4a/none" });
      const metadata = yield* client["orchestration.getThreadLinkMetadata"]({ threadIds: [wave4aThread] });
      const older = yield* client["orchestration.getOlderSettledThreads"]({
        before: { settledAt: "2100-01-01T00:00:00.000Z" },
        limit: 10,
      });
      const titlesOnly = yield* client["orchestration.searchThreads"]({ query: "thread", titlesOnly: true });
      const messages = yield* client["orchestration.searchThreads"]({ query: "thread" });
      const childWork = yield* client["orchestration.getNativeChildWork"]({ threadId: wave4aThread });
      const missingItem = yield* Effect.exit(
        client["orchestration.getTurnItem"]({ threadId: "thread-wave4a-missing", itemId: "item-1" }),
      );
      const missingError: any = Exit.isFailure(missingItem) ? Cause.squash(missingItem.cause) : null;
      record(
        "wave 4A orchestration queries decode through the TS client",
        "getThreadFamily, getWorktreeThreadIds, getThreadLinkMetadata, getOlderSettledThreads, searchThreads (titlesOnly empty), getNativeChildWork decode with the TS schemas; getTurnItem for an unknown thread fails with OrchestrationV2GetThreadProjectionError",
        family.threads.some((thread: any) => thread.id === wave4aThread) &&
          worktree.threadIds.length === 0 &&
          typeof metadata[wave4aThread]?.title === "string" &&
          Array.isArray(older.threads ?? []) &&
          titlesOnly.matches.length === 0 &&
          Array.isArray(messages.matches) &&
          Array.isArray(childWork.children) &&
          missingError?._tag === "OrchestrationV2GetThreadProjectionError",
        `family=${family.threads.length} worktree=${JSON.stringify(worktree)} metadata=${JSON.stringify(metadata).slice(0, 120)} titlesOnly=${titlesOnly.matches.length} messages=${messages.matches.length} missing=${missingError?._tag}`,
      );

      const scratchA = yield* client["projects.ensureScratch"]({});
      const scratchB = yield* client["projects.ensureScratch"]({});
      const named = yield* client["projects.createNew"]({ name: "Wave Four App" });
      const escape = yield* Effect.exit(client["projects.createNew"]({ name: "../escape" }));
      record(
        "wave 4A projects.ensureScratch / createNew stay in the managed home",
        "ensureScratch is idempotent; createNew makes a folder under <T3 home>/projects and refuses a traversal name",
        scratchA.projectId === scratchB.projectId &&
          NodeFS.existsSync(named.workspaceRoot) &&
          NodeFS.realpathSync(named.workspaceRoot).startsWith(NodeFS.realpathSync(t3Home)) &&
          Exit.isFailure(escape),
        `scratch=${scratchA.projectId}/${scratchB.projectId} named=${named.workspaceRoot} escape=${Exit.isFailure(escape)}`,
      );

      yield* client["projects.mutate"]({
        type: "project.create",
        commandId: "cmd:wave4a:favicon",
        projectId: "project-wave4a-favicon",
        title: "Wave 4A favicon",
        workspaceRoot: faviconRoot,
      });
      const favicon = yield* client["assets.createUrl"]({ resource: { _tag: "project-favicon", cwd: faviconRoot } });
      const servedFavicon = yield* Effect.promise(() =>
        httpRequest("GET", `${convergenceBase}${favicon.relativeUrl}`),
      );
      record(
        "wave 4A project-favicon is signed and served as a confined image",
        "assets.createUrl signs the project's favicon.png (versioned name); GET serves image/png with nosniff and a CSP",
        favicon.relativeUrl.endsWith("-favicon.png") &&
          servedFavicon.status === 200 &&
          servedFavicon.headers["content-type"] === "image/png" &&
          servedFavicon.headers["x-content-type-options"] === "nosniff" &&
          String(servedFavicon.headers["content-security-policy"]).includes("default-src 'none'"),
        `url=${favicon.relativeUrl.slice(-40)} status=${servedFavicon.status} type=${servedFavicon.headers["content-type"]}`,
      );

      const persisted = yield* client["assets.persistChatAttachments"]({
        threadId: wave4aThread,
        messageId: "message-wave4a",
        attachments: [
          {
            type: "image",
            name: "pixel.png",
            mimeType: "image/png",
            sizeBytes: faviconPng.length,
            dataUrl: `data:image/png;base64,${faviconPng.toString("base64")}`,
          },
        ],
      });
      record(
        "wave 4A assets.persistChatAttachments stores the decoded image",
        "the TS client decodes PersistChatAttachmentsResult with one image attachment",
        persisted.attachments.length === 1 && persisted.attachments[0]?.type === "image",
        JSON.stringify(persisted).slice(0, 200),
      );

      const storage: any = Array.from(
        yield* Stream.runCollect(client["server.getDatabaseStorage"]({}).pipe(Stream.take(1))),
      )[0];
      // `canReclaim: false` (no desktop restart path): the reclaim names the offline command.
      const reclaim = yield* Effect.exit(client["server.reclaimDatabaseSpace"]({}));
      const reclaimError: any = Exit.isFailure(reclaim) ? Cause.squash(reclaim.cause) : null;
      const cleanup = yield* client["server.runStorageCleanup"]({});
      const cleanupStream: any = Array.from(
        yield* Stream.runCollect(client["server.getStorageCleanupReport"]({}).pipe(Stream.take(1))),
      )[0];
      const processes = yield* client["server.getProcessDiagnostics"]({});
      const resourceHistory = yield* client["server.getProcessResourceHistory"]({ windowMs: 60_000, bucketMs: 10_000 });
      const telemetry = yield* client["server.getResourceTelemetryHistory"]({ windowMs: 60_000, bucketMs: 10_000 });
      const usage = yield* client["server.getUsageSummary"]({ sinceDay: "2026-12-01", untilDay: "2026-12-08", timeZone: "UTC" });
      const limits = yield* client["server.getProviderRuntimeModeLimits"]({ instanceId: "codex", cwd: faviconRoot });
      const traces = yield* client["server.getTraceDiagnostics"]({});
      const otlp = yield* client["server.checkOtlpEndpoint"]({
        signal: "traces",
        url: "http://user:hunter2@127.0.0.1:9/v1/traces",
      });
      record(
        "wave 4A server diagnostics decode through the TS client",
        "getDatabaseStorage streams real SQLite sizes, reclaimDatabaseSpace fails with DatabaseReclaimError naming the compactCommand, runStorageCleanup succeeds, getStorageCleanupReport streams the manual report, process diagnostics name the Rust server pid, histories/usage/limits/traces decode, checkOtlpEndpoint reports a closed port unreachable without echoing userinfo",
        storage !== null &&
          storage.databaseBytes > 0 &&
          storage.canReclaim === false &&
          reclaimError?._tag === "DatabaseReclaimError" &&
          String(reclaimError?.reason).endsWith(storage.compactCommand) &&
          cleanup.trigger === "manual" &&
          cleanupStream?.trigger === "manual" &&
          processes.serverPid === convergenceServer.pid &&
          resourceHistory !== undefined &&
          telemetry !== undefined &&
          usage !== undefined &&
          Array.isArray(limits.limits) &&
          traces !== undefined &&
          otlp._tag === "Unreachable" &&
          !JSON.stringify(otlp).includes("hunter2"),
        `db=${storage?.databaseBytes} reclaim=${reclaimError?._tag} cleanup=${cleanup.trigger} pid=${processes.serverPid}/${convergenceServer.pid} otlp=${otlp._tag}`,
      );
    }),
  );

  // Wave 4A HTTP reads and scope denials.
  const wave4aReadOnly = await exchangeToken(convergencePort, authContracts.AuthOrchestrationReadScope);
  const orchestrationHeaders = (token: string) => ({
    authorization: `Bearer ${token}`,
    "x-t3-orchestration-protocol": "2",
  });
  const shellHttp = await httpRequest("GET", `${convergenceBase}/api/orchestration/shell`, {
    headers: orchestrationHeaders(wave4aReadOnly.access_token),
  });
  const threadHttp = await Promise.all(
    ["", "/bounded", "/transcript"].map((suffix) =>
      httpRequest("GET", `${convergenceBase}/api/orchestration/threads/${wave4aThread}${suffix}`, {
        headers: orchestrationHeaders(wave4aReadOnly.access_token),
      }),
    ),
  );
  const missingThreadHttp = await httpRequest("GET", `${convergenceBase}/api/orchestration/threads/thread-wave4a-missing`, {
    headers: orchestrationHeaders(wave4aReadOnly.access_token),
  });
  const projectsHttp = await httpRequest("GET", `${convergenceBase}/api/projects`, {
    headers: { authorization: `Bearer ${wave4aReadOnly.access_token}` },
  });
  const anonymousHttp = await Promise.all(
    ["/api/orchestration/shell", `/api/orchestration/threads/${wave4aThread}`, "/api/projects"].map((path) =>
      httpRequest("GET", `${convergenceBase}${path}`),
    ),
  );
  const mutateBody = JSON.stringify({
    type: "project.update",
    commandId: "cmd:wave4a:http-denied",
    projectId: "project-wave4a-favicon",
    title: "Denied rename",
  });
  const deniedMutate = await httpRequest("POST", `${convergenceBase}/api/projects/mutate`, {
    headers: {
      authorization: `Bearer ${wave4aReadOnly.access_token}`,
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(mutateBody)),
    },
    body: mutateBody,
  });
  record(
    "wave 4A HTTP: /api/orchestration/* and /api/projects authenticate and serve JSON",
    "a read-only bearer reads the shell (with the seeded thread), the thread, bounded and transcript snapshots and the project list; an unknown thread is 404; no credential is 401; a read-only POST /api/projects/mutate is 403",
    shellHttp.status === 200 &&
      shellHttp.body.includes(wave4aThread) &&
      threadHttp.every((reply) => reply.status === 200 && reply.body.startsWith("{")) &&
      missingThreadHttp.status === 404 &&
      projectsHttp.status === 200 &&
      projectsHttp.body.includes("project-wave4a-favicon") &&
      anonymousHttp.every((reply) => reply.status === 401) &&
      deniedMutate.status === 403,
    `shell=${shellHttp.status} threads=${threadHttp.map((reply) => reply.status).join(",")} missing=${missingThreadHttp.status} projects=${projectsHttp.status} anonymous=${anonymousHttp.map((reply) => reply.status).join(",")} mutate=${deniedMutate.status}`,
  );
  const wave4aReadOnlyTicket = await mintTicket(convergencePort, wave4aReadOnly.access_token);
  await withClient(convergencePort, Redacted.value(wave4aReadOnlyTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const denials = [];
      for (const [method, payload] of [
        ["orchestration.forceStopThread", { threadId: wave4aThread }],
        ["projects.ensureScratch", {}],
        ["assets.persistChatAttachments", { threadId: wave4aThread, messageId: "message-denied", attachments: [] }],
        ["server.reclaimDatabaseSpace", {}],
        ["server.runStorageCleanup", {}],
        ["server.getProcessDiagnostics", {}],
      ] as const) {
        const exit = yield* Effect.exit(client[method](payload));
        const error: any = Exit.isFailure(exit) ? Cause.squash(exit.cause) : null;
        denials.push(`${method}:${error?._tag ?? "allowed"}`);
      }
      record(
        "wave 4A scopes: a read-only session is refused every mutating or diagnostic RPC",
        "forceStopThread, ensureScratch, persistChatAttachments, reclaimDatabaseSpace, runStorageCleanup and getProcessDiagnostics fail with EnvironmentAuthorizationError",
        denials.every((denial) => denial.endsWith(":EnvironmentAuthorizationError")),
        denials.join(" "),
      );
    }),
  );
  process.kill(convergenceServer.pid!, "SIGTERM");
  await waitExit(convergenceServer, 15_000);
  NodeFS.rmSync(convergenceSettingsPath, { force: true });

  // ---------------------------------------------------------------------------
  // Waves 4A–4E: every served RPC the sections above leave out, called through the real TS
  // RpcClient with a payload sampled from its TS contract schema. A call passes when the client
  // decodes the answer with the TS success schema (a stream's first element), or when it fails
  // with a typed error the contract declares; a defect, an unserved method, a transport error or
  // a silent stream fails. Behavior is asserted by each wave's Rust integration tests; this proves
  // the wire contract against the TS client.
  //
  // The server is sandboxed: HOME, the working directory, git and forge config point at empty
  // temp directories, forge and provider credentials are dropped from its environment, and the
  // methods whose effects reach past that sandbox (editors, installers, downloads, clones, pushes,
  // provider sign-in/out, self-update) are not called here.
  // ---------------------------------------------------------------------------
  const sweepRoot = NodeFS.mkdtempSync(NodePath.join(t3Home, "wave4-sweep-"));
  const sweepHome = NodePath.join(sweepRoot, "home");
  const sweepRepo = NodePath.join(sweepRoot, "repo");
  NodeFS.mkdirSync(NodePath.join(sweepHome, ".config", "gh"), { recursive: true });
  NodeFS.mkdirSync(sweepRepo, { recursive: true });
  const sweepGit = (...gitArgs: string[]) =>
    NodeChildProcess.execFileSync("git", gitArgs, {
      cwd: sweepRepo,
      env: { ...process.env, HOME: sweepHome, GIT_CONFIG_NOSYSTEM: "1" },
      stdio: "ignore",
    });
  sweepGit("init", "-q", "-b", "main");
  NodeFS.writeFileSync(NodePath.join(sweepRepo, "README.md"), "# sweep\n");
  sweepGit("add", "README.md");
  sweepGit("-c", "user.name=Sweep", "-c", "user.email=sweep@example.invalid", "commit", "-q", "-m", "init");
  const sweepEnv: NodeJS.ProcessEnv = Object.fromEntries(
    Object.entries(process.env).filter(
      ([key]) =>
        !/^(GH_|GITHUB_|GITLAB_|GLAB_|GITEA_|BITBUCKET_|ANTHROPIC_|OPENAI_|CODEX_|CLAUDE_|CURSOR_|XAI_|GEMINI_|GOOGLE_|AZURE_|AWS_|OPENROUTER_|SSH_AUTH_SOCK)/.test(key),
    ),
  );
  Object.assign(sweepEnv, {
    HOME: sweepHome,
    XDG_CONFIG_HOME: NodePath.join(sweepHome, ".config"),
    GH_CONFIG_DIR: NodePath.join(sweepHome, ".config", "gh"),
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_TERMINAL_PROMPT: "0",
    BROWSER: "/bin/false",
    EDITOR: "/bin/false",
    VISUAL: "/bin/false",
  });
  const sweepPort = await freePort();
  const sweepServer = await spawnServer(sweepPort, { env: sweepEnv, cwd: sweepRoot });
  await waitListening(sweepServer, sweepPort);
  const sweepFull = await exchangeToken(sweepPort);
  const sweepTicket = await mintTicket(sweepPort, sweepFull.access_token);

  /** Rewrites sampled JSON so every path, URL and id lands inside the sandbox or the seed. */
  const sandboxed = (value: Json, key = ""): Json => {
    if (Array.isArray(value)) return value.map((item) => sandboxed(item, key));
    if (isObject(value)) {
      return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, sandboxed(v, k)]));
    }
    if (typeof value !== "string") return value;
    if (/^(cwd|path|root|directory|folder)$|(Path|Root|Cwd|Directory|Folder)$/.test(key)) return sweepRepo;
    if (/(url|Url|URL|urls|Urls)$/.test(key)) return "https://example.invalid/acme/widget";
    // Wave 4D refuses flag-like and shell-metacharacter device and host ids as a defect, by design.
    if (key === "hostId") return "local";
    if (key === "deviceId") return "emulator-sweep";
    if (key === "threadId") return THREAD_IDS[0]!;
    if (key === "projectId") return PROJECT_IDS[0]!;
    return value;
  };
  /** One schema-valid payload for `tag`, sandboxed; the raw sample when sandboxing breaks it. */
  const sweepPayload = (tag: string, seed: number): unknown => {
    const rpc: any = rpcContracts.WsRpcGroup.requests.get(tag);
    const codec = Schema.toCodecJson(rpc.payloadSchema);
    let sample: unknown;
    try {
      sample = sampleTypes(rpc.payloadSchema, seed, 1)[0];
    } catch {
      sample = undefined;
    }
    if (sample === undefined) {
      try {
        return Schema.decodeUnknownSync(codec)({});
      } catch {
        return {};
      }
    }
    try {
      return Schema.decodeUnknownSync(codec)(sandboxed(wire(Schema.encodeUnknownSync(codec)(sample))));
    } catch {
      return sample;
    }
  };
  const transportTags = new Set(["RpcClientError", "SchemaError", "ParseError", "Defect"]);
  const sweepOutcome = (exit: any): { ok: boolean; how: string } => {
    if (Exit.isSuccess(exit)) {
      const head = exit.value;
      return head === "silent"
        ? { ok: false, how: "stream sent nothing in 5s" }
        : { ok: true, how: "decoded" };
    }
    if (Cause.hasDies(exit.cause) || !Cause.hasFails(exit.cause)) {
      return { ok: false, how: `defect ${String(Cause.squash(exit.cause)).slice(0, 160)}` };
    }
    const error: any = Cause.squash(exit.cause);
    const tag = typeof error?._tag === "string" ? error._tag : "untagged";
    return transportTags.has(tag) || tag === "untagged"
      ? { ok: false, how: `${tag} ${String(error?.message ?? error).slice(0, 160)}` }
      : { ok: true, how: `typed ${tag}` };
  };
  const sweepCall = (call: (payload: unknown) => any, payload: unknown) =>
    Effect.suspend(() => {
      const answer = call(payload);
      return Stream.isStream(answer)
        ? Stream.runHead(answer).pipe(
            Effect.timeoutOption("5 seconds"),
            Effect.map((head: any) => (head._tag === "None" ? "silent" : head.value)),
          )
        : answer.pipe(Effect.timeout("20 seconds"));
    });
  // Served but silent without an event this sandbox cannot cause: linked-thread refreshes need a
  // forge-backed project, and no Wave 4D preview change is published on Wave 4E's preview event hub.
  const sweepQuietStreams = ["pullRequests.subscribeLinkedThreadRefreshes", "subscribePreviewEvents"];
  const sweepNotCalled = [
    "agentSessions.import",
    "cloud.installRelayClient",
    "device.action",
    "device.configure",
    "device.open",
    "device.shutdown",
    "device.testHost",
    "git.preparePullRequestThread",
    "git.runStackedAction",
    "issueTrackers.connect",
    "issues.comment",
    "issues.create",
    "issues.react",
    "issues.setState",
    "issues.update",
    "mcpApps.callTool",
    "mcpApps.readResource",
    "mcpGateway.signIn.start",
    "peerLinks.link",
    "peerLinks.pairClient",
    "peerLinks.pairLink",
    "preview.open",
    "preview.stopLocalServer",
    "projectClone.retry",
    "projectClone.start",
    "provider.auth.logout",
    "provider.auth.removeMethod",
    "provider.auth.start",
    "provider.chatgpt.import-profile",
    "provider.chatgpt.reconnect-profile",
    "provider.consumeResetCredit",
    "provider.install.remove",
    "provider.install.start",
    "provider.mcpSignIn.start",
    "provider.uploadFeedback",
    "pullRequests.comment",
    "pullRequests.generateReviewGuide",
    "pullRequests.replyToThread",
    "pullRequests.requestReviewers",
    "pullRequests.runAction",
    "pullRequests.setLabels",
    "pullRequests.setReaction",
    "pullRequests.setThreadResolution",
    "pullRequests.submitReview",
    "pullRequests.update",
    "pullRequests.updateComment",
    "server.acceptAcpRegistryUrlAuth",
    "server.commitDesktopUpdate",
    "server.listAcpRegistryProviders",
    "server.logoutAcpRegistry",
    "server.prepareAcpRegistryAgent",
    "server.searchAcpRegistry",
    "server.updateServer",
    "server.updateServerWithProgress",
    "shell.openInEditor",
    "sourceControl.cloneRepository",
    "sourceControl.publishRepository",
    "sourceControl.signInStart",
    "sourceControl.star",
    "threadHandoff.adopt",
    "threadHandoff.start",
    "threads.moveWorkspace",
    "workspace.addTaskFolderRepository",
  ];
  const sweepTally = { decoded: 0, typed: 0 };
  await withClient(sweepPort, Redacted.value(sweepTicket.ticket), (client: any) =>
    Effect.gen(function* () {
      const cases: ReadonlyArray<readonly [string, (payload: unknown) => any]> = [
        ["orchestration.forceStopThread", (payload) => client["orchestration.forceStopThread"](payload)],
        ["orchestration.searchThread", (payload) => client["orchestration.searchThread"](payload)],
        ["orchestration.subscribeCommandOutput", (payload) => client["orchestration.subscribeCommandOutput"](payload)],
        ["projects.createFromThread", (payload) => client["projects.createFromThread"](payload)],
        ["scheduledTasks.delete", (payload) => client["scheduledTasks.delete"](payload)],
        ["scheduledTasks.getWebhookDelivery", (payload) => client["scheduledTasks.getWebhookDelivery"](payload)],
        ["scheduledTasks.listWebhookDeliveries", (payload) => client["scheduledTasks.listWebhookDeliveries"](payload)],
        ["scheduledTasks.rotateWebhookToken", (payload) => client["scheduledTasks.rotateWebhookToken"](payload)],
        ["scheduledTasks.runNow", (payload) => client["scheduledTasks.runNow"](payload)],
        ["scheduledTasks.setEnabled", (payload) => client["scheduledTasks.setEnabled"](payload)],
        ["scheduledTasks.subscribe", (payload) => client["scheduledTasks.subscribe"](payload)],
        ["scheduledTasks.upsert", (payload) => client["scheduledTasks.upsert"](payload)],
        ["workflows.about", (payload) => client["workflows.about"](payload)],
        ["workflows.answer", (payload) => client["workflows.answer"](payload)],
        ["workflows.cancel", (payload) => client["workflows.cancel"](payload)],
        ["workflows.counts", (payload) => client["workflows.counts"](payload)],
        ["workflows.deleteDefinition", (payload) => client["workflows.deleteDefinition"](payload)],
        ["workflows.get", (payload) => client["workflows.get"](payload)],
        ["workflows.getDefinition", (payload) => client["workflows.getDefinition"](payload)],
        ["workflows.resume", (payload) => client["workflows.resume"](payload)],
        ["workflows.saveDefinition", (payload) => client["workflows.saveDefinition"](payload)],
        ["workflows.subscribe", (payload) => client["workflows.subscribe"](payload)],
        ["issues.candidates", (payload) => client["issues.candidates"](payload)],
        ["issues.comments", (payload) => client["issues.comments"](payload)],
        ["issues.detail", (payload) => client["issues.detail"](payload)],
        ["issues.linkedThreads", (payload) => client["issues.linkedThreads"](payload)],
        ["issues.list", (payload) => client["issues.list"](payload)],
        ["issues.templates", (payload) => client["issues.templates"](payload)],
        ["pullRequests.activity", (payload) => client["pullRequests.activity"](payload)],
        ["pullRequests.changeBreakdown", (payload) => client["pullRequests.changeBreakdown"](payload)],
        ["pullRequests.checks", (payload) => client["pullRequests.checks"](payload)],
        ["pullRequests.detail", (payload) => client["pullRequests.detail"](payload)],
        ["pullRequests.diffFileContents", (payload) => client["pullRequests.diffFileContents"](payload)],
        ["pullRequests.filesViewed", (payload) => client["pullRequests.filesViewed"](payload)],
        ["pullRequests.filterOptions", (payload) => client["pullRequests.filterOptions"](payload)],
        ["pullRequests.invalidate", (payload) => client["pullRequests.invalidate"](payload)],
        ["pullRequests.labelCandidates", (payload) => client["pullRequests.labelCandidates"](payload)],
        ["pullRequests.linkedThreads", (payload) => client["pullRequests.linkedThreads"](payload)],
        ["pullRequests.list", (payload) => client["pullRequests.list"](payload)],
        ["pullRequests.listStats", (payload) => client["pullRequests.listStats"](payload)],
        ["pullRequests.preview", (payload) => client["pullRequests.preview"](payload)],
        ["pullRequests.reportState", (payload) => client["pullRequests.reportState"](payload)],
        ["pullRequests.reviewGuide", (payload) => client["pullRequests.reviewGuide"](payload)],
        ["pullRequests.reviewerCandidates", (payload) => client["pullRequests.reviewerCandidates"](payload)],
        ["pullRequests.routing", (payload) => client["pullRequests.routing"](payload)],
        ["pullRequests.routingIdentity", (payload) => client["pullRequests.routingIdentity"](payload)],
        ["pullRequests.setFilesViewed", (payload) => client["pullRequests.setFilesViewed"](payload)],
        ["pullRequests.stack", (payload) => client["pullRequests.stack"](payload)],
        ["pullRequests.summary", (payload) => client["pullRequests.summary"](payload)],
        ["pullRequests.threadComments", (payload) => client["pullRequests.threadComments"](payload)],
        ["sourceControl.appAccess", (payload) => client["sourceControl.appAccess"](payload)],
        ["sourceControl.lookupRepository", (payload) => client["sourceControl.lookupRepository"](payload)],
        ["sourceControl.signInCancel", (payload) => client["sourceControl.signInCancel"](payload)],
        ["sourceControl.signInWait", (payload) => client["sourceControl.signInWait"](payload)],
        ["sourceControl.starred", (payload) => client["sourceControl.starred"](payload)],
        ["device.close", (payload) => client["device.close"](payload)],
        ["device.detail", (payload) => client["device.detail"](payload)],
        ["device.easAccount", (payload) => client["device.easAccount"](payload)],
        ["device.list", (payload) => client["device.list"](payload)],
        ["device.simlockIdentity", (payload) => client["device.simlockIdentity"](payload)],
        ["peerLinks.answerRequest", (payload) => client["peerLinks.answerRequest"](payload)],
        ["peerLinks.list", (payload) => client["peerLinks.list"](payload)],
        ["peerLinks.names", (payload) => client["peerLinks.names"](payload)],
        ["peerLinks.subscribeThread", (payload) => client["peerLinks.subscribeThread"](payload)],
        ["peerLinks.threadHistoryPage", (payload) => client["peerLinks.threadHistoryPage"](payload)],
        ["peerLinks.threadItem", (payload) => client["peerLinks.threadItem"](payload)],
        ["peerLinks.unlink", (payload) => client["peerLinks.unlink"](payload)],
        ["preview.adjust", (payload) => client["preview.adjust"](payload)],
        ["preview.clearProfile", (payload) => client["preview.clearProfile"](payload)],
        ["preview.close", (payload) => client["preview.close"](payload)],
        ["preview.list", (payload) => client["preview.list"](payload)],
        ["preview.reportProfiles", (payload) => client["preview.reportProfiles"](payload)],
        ["preview.reportStatus", (payload) => client["preview.reportStatus"](payload)],
        ["preview.resize", (payload) => client["preview.resize"](payload)],
        ["agentFeedback.answerRequest", (payload) => client["agentFeedback.answerRequest"](payload)],
        ["agentSessions.scan", (payload) => client["agentSessions.scan"](payload)],
        ["cloud.getRelayClientStatus", (payload) => client["cloud.getRelayClientStatus"](payload)],
        ["git.resolvePullRequest", (payload) => client["git.resolvePullRequest"](payload)],
        ["guestShare.create", (payload) => client["guestShare.create"](payload)],
        ["issueTrackers.bindProject", (payload) => client["issueTrackers.bindProject"](payload)],
        ["issueTrackers.list", (payload) => client["issueTrackers.list"](payload)],
        ["mcpApps.toolInfo", (payload) => client["mcpApps.toolInfo"](payload)],
        ["mcpApps.updateModelContext", (payload) => client["mcpApps.updateModelContext"](payload)],
        ["mcpGateway.signIn.complete", (payload) => client["mcpGateway.signIn.complete"](payload)],
        ["mcpGateway.signOut", (payload) => client["mcpGateway.signOut"](payload)],
        ["projectClone.cancel", (payload) => client["projectClone.cancel"](payload)],
        ["provider.auth.cancel", (payload) => client["provider.auth.cancel"](payload)],
        ["provider.auth.complete", (payload) => client["provider.auth.complete"](payload)],
        ["provider.auth.respond", (payload) => client["provider.auth.respond"](payload)],
        ["provider.auth.subscribe", (payload) => client["provider.auth.subscribe"](payload)],
        ["provider.chatgpt.handoff.subscribe", (payload) => client["provider.chatgpt.handoff.subscribe"](payload)],
        ["provider.install.cancel", (payload) => client["provider.install.cancel"](payload)],
        ["provider.install.subscribe", (payload) => client["provider.install.subscribe"](payload)],
        ["provider.mcpSignIn.complete", (payload) => client["provider.mcpSignIn.complete"](payload)],
        ["review.getBranchCommits", (payload) => client["review.getBranchCommits"](payload)],
        ["review.getDiffFileContents", (payload) => client["review.getDiffFileContents"](payload)],
        ["review.getDiffPreview", (payload) => client["review.getDiffPreview"](payload)],
        ["secrets.answerRequest", (payload) => client["secrets.answerRequest"](payload)],
        ["server.deleteAcpRegistrySession", (payload) => client["server.deleteAcpRegistrySession"](payload)],
        ["server.disableAcpRegistryProvider", (payload) => client["server.disableAcpRegistryProvider"](payload)],
        ["server.importAcpRegistrySession", (payload) => client["server.importAcpRegistrySession"](payload)],
        ["server.listAcpRegistrySessions", (payload) => client["server.listAcpRegistrySessions"](payload)],
        ["server.setAcpRegistryProvider", (payload) => client["server.setAcpRegistryProvider"](payload)],
        ["server.uninstallAcpRegistryManagedBinary", (payload) => client["server.uninstallAcpRegistryManagedBinary"](payload)],
        ["subscribeAuthAccess", (payload) => client["subscribeAuthAccess"](payload)],
        ["subscribeDiscoveredLocalServers", (payload) => client["subscribeDiscoveredLocalServers"](payload)],
        ["subscribeHtmlPreviewTheme", (payload) => client["subscribeHtmlPreviewTheme"](payload)],
        ["subscribeProjectClones", (payload) => client["subscribeProjectClones"](payload)],
        ["subscribeResourceTelemetry", (payload) => client["subscribeResourceTelemetry"](payload)],
        ["subscribeTerminalMetadata", (payload) => client["subscribeTerminalMetadata"](payload)],
        ["subscribeVcsBranch", (payload) => client["subscribeVcsBranch"](payload)],
        ["subscribeVcsStatus", (payload) => client["subscribeVcsStatus"](payload)],
        ["subscribeWorktreeSetup", (payload) => client["subscribeWorktreeSetup"](payload)],
        ["threadHandoff.cancel", (payload) => client["threadHandoff.cancel"](payload)],
        ["threadHandoff.options", (payload) => client["threadHandoff.options"](payload)],
        ["tools.agentMcpServers", (payload) => client["tools.agentMcpServers"](payload)],
        ["tools.list", (payload) => client["tools.list"](payload)],
        ["workspace.approveLayoutCommands", (payload) => client["workspace.approveLayoutCommands"](payload)],
        ["workspace.layoutCommands", (payload) => client["workspace.layoutCommands"](payload)],
        ["workspace.listFolders", (payload) => client["workspace.listFolders"](payload)],
        ["workspace.scanFolders", (payload) => client["workspace.scanFolders"](payload)],
        ["workspace.taskFolder", (payload) => client["workspace.taskFolder"](payload)],
        ["worktreeSetup.cancel", (payload) => client["worktreeSetup.cancel"](payload)],
      ];
      // pullRequests.subscribeRefreshes only emits on a refresh: subscribe, invalidate, then read it.
      const refreshFiber = yield* Effect.forkChild(
        Stream.runHead(client["pullRequests.subscribeRefreshes"]({})).pipe(Effect.timeoutOption("10 seconds")),
      );
      yield* Effect.sleep("300 millis");
      yield* client["pullRequests.invalidate"]({});
      const refreshHead: any = yield* Fiber.join(refreshFiber);
      const refreshValue = refreshHead?._tag === "Some" ? refreshHead.value?.value ?? refreshHead.value : undefined;
      record(
        "wave 4 TS client pullRequests.subscribeRefreshes",
        "a subscriber receives the revision pullRequests.invalidate publishes, decoded by the TS client",
        refreshHead?._tag === "Some" && typeof refreshValue === "number" && refreshValue >= 1,
        JSON.stringify(refreshHead),
      );
      for (const [index, [tag, call]] of cases.entries()) {
        const exit = yield* Effect.exit(sweepCall(call, sweepPayload(tag, 4_000 + index)));
        const outcome = sweepOutcome(exit);
        if (outcome.ok) {
          if (outcome.how === "decoded") sweepTally.decoded += 1;
          else sweepTally.typed += 1;
        }
        record(`wave 4 TS client ${tag}`, `the TS RpcClient ${outcome.how === "decoded" ? "decodes the TS success schema" : `decodes the declared ${outcome.how.slice(6)}`}`, outcome.ok, outcome.how);
      }
    }),
  );
  console.log(`info: wave 4 sweep: ${sweepTally.decoded} decoded successes, ${sweepTally.typed} declared typed errors; not called (effects past the sandbox): ${sweepNotCalled.join(", ")}; quiet streams not counted: ${sweepQuietStreams.join(", ")}`);

  // --- Waves 4B + 4F over /mcp on the sandboxed server: the full TS tool list, the live
  // database-backed link and schedule tools, the in-process platform tools, and the access tiers.
  const sweepMcpToken = (...scopes: string[]) =>
    NodeChildProcess.execFileSync(
      cliBin,
      ["auth", "session", "issue", "--t3-home", t3Home, "--subject", "mcp-client", "--token-only", ...scopes.flatMap((scope) => ["--scope", scope])],
      { encoding: "utf8" },
    ).trim();
  const fullMcp = sweepMcpToken("orchestration:read", "orchestration:operate", "settings:write", "source-control:write");
  const readOnlyMcp = sweepMcpToken("orchestration:read");
  const sweepMcpPost = (token: string, body: Json, extra: Record<string, string> = {}) => {
    const text = JSON.stringify(body);
    return httpRequest("POST", `${baseUrl(sweepPort)}/mcp`, {
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        "content-length": String(Buffer.byteLength(text)),
        authorization: `Bearer ${token}`,
        ...extra,
      },
      body: text,
    });
  };
  const sweepInitialize = { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "sweep", version: "1" } } };
  const sweepMcpSession = async (token: string) => {
    const init = await sweepMcpPost(token, sweepInitialize);
    const session = { "mcp-session-id": String(init.headers["mcp-session-id"] ?? "") };
    await sweepMcpPost(token, { jsonrpc: "2.0", method: "notifications/initialized" }, session);
    return session;
  };
  const fullSession = await sweepMcpSession(fullMcp);
  const readOnlySession = await sweepMcpSession(readOnlyMcp);
  let mcpId = 100;
  const mcpToolCall = async (name: string, args: Json, token = fullMcp, session = fullSession, extra: Record<string, string> = {}) => {
    mcpId += 1;
    const response = await sweepMcpPost(token, { jsonrpc: "2.0", id: mcpId, method: "tools/call", params: { name, arguments: args } }, { ...session, ...extra });
    return response.status === 200 ? JSON.parse(response.body).result : { isError: true, status: response.status, body: response.body };
  };
  const coreToolNames = new Set(["orchestrator_capabilities", "t3_project_list", "t3_thread_list", "t3_thread_read"]);
  const goldenTools: any[] = JSON.parse(NodeFS.readFileSync(NodePath.join(ROOT, "rust/golden/mcp/tools_list.json"), "utf8")).tools;
  const sweepToolsList = await sweepMcpPost(fullMcp, { jsonrpc: "2.0", id: 99, method: "tools/list" }, fullSession);
  const servedTools: any[] = sweepToolsList.status === 200 ? JSON.parse(sweepToolsList.body).result.tools : [];
  const servedByName = new Map(servedTools.map((tool) => [tool.name, tool]));
  record(
    "/mcp tools/list serves the 99 TS tools once each, the 95 Wave 4B/4F descriptors equal to the TS goldens",
    "every golden tool is listed exactly once; all but the four Phase 3 core tools (whose descriptors predate the goldens) carry the TS inputSchema, description and annotations",
    servedTools.length === 99 &&
      servedByName.size === 99 &&
      goldenTools.every((tool) => servedByName.has(tool.name)) &&
      goldenTools.filter((tool) => !coreToolNames.has(tool.name)).every((tool) => {
        const served = servedByName.get(tool.name);
        return served !== undefined && eqJson(served.inputSchema, tool.inputSchema) && served.description === tool.description && eqJson(served.annotations, tool.annotations);
      }),
    `listed=${servedTools.length} unique=${servedByName.size} mismatched=${goldenTools.filter((tool) => !coreToolNames.has(tool.name) && !eqJson(servedByName.get(tool.name)?.inputSchema, tool.inputSchema)).map((tool) => tool.name).join(",")}`,
  );

  const sweepThread = THREAD_IDS[0]!;
  const prUrl = "https://github.com/acme/widget/pull/7";
  const linkedPr = await mcpToolCall("link_pull_request", { threadId: sweepThread, url: prUrl });
  const listedPrs = await mcpToolCall("list_thread_pull_requests", { threadId: sweepThread });
  const unlinkedPr = await mcpToolCall("unlink_pull_request", { threadId: sweepThread, url: prUrl });
  const relistedPrs = await mcpToolCall("list_thread_pull_requests", { threadId: sweepThread });
  const batchPrs = await mcpToolCall("link_pull_requests", { threadId: sweepThread, urls: ["https://github.com/acme/widget/pull/8", "https://github.com/acme/widget/pull/9"] });
  const hostileBatch = await mcpToolCall("link_pull_requests", { threadId: sweepThread, urls: ["https://github.com/acme/widget/pull/10", "javascript:alert(1)"] });
  const unlinkByState = await mcpToolCall("unlink_pull_requests", { threadId: sweepThread, states: ["open"] });
  record(
    "/mcp live pull request links persist in the state database",
    "link_pull_request, list_thread_pull_requests, unlink_pull_request, link_pull_requests and unlink_pull_requests act on the thread's stored links; a batch with a javascript: URL is refused whole",
    linkedPr?.isError === false &&
      linkedPr.structuredContent.number === 7 &&
      JSON.stringify(listedPrs?.structuredContent).includes(prUrl) &&
      unlinkedPr?.structuredContent?.wasLinked === true &&
      !JSON.stringify(relistedPrs?.structuredContent).includes(prUrl) &&
      batchPrs?.structuredContent?.linkedCount === 2 &&
      hostileBatch?.isError === true &&
      unlinkByState?.isError === false &&
      unlinkByState.structuredContent.unlinkedCount === 0 &&
      unlinkByState.structuredContent.remaining === 2 &&
      queryDb("SELECT count(*) AS n FROM projection_thread_pull_requests WHERE thread_id = ?", sweepThread)[0]?.n === 2,
    `link=${JSON.stringify(linkedPr).slice(0, 160)} unlink=${JSON.stringify(unlinkedPr).slice(0, 120)} batch=${JSON.stringify(batchPrs).slice(0, 120)} hostile=${JSON.stringify(hostileBatch).slice(0, 120)} byState=${JSON.stringify(unlinkByState).slice(0, 120)}`,
  );

  const issueUrl = "https://github.com/acme/widget/issues/42";
  const linkedIssue = await mcpToolCall("link_issue", { threadId: sweepThread, url: issueUrl });
  const listedIssues = await mcpToolCall("list_thread_issues", { threadId: sweepThread });
  const unlinkedIssue = await mcpToolCall("unlink_issue", { threadId: sweepThread, url: issueUrl });
  const relistedIssues = await mcpToolCall("list_thread_issues", { threadId: sweepThread });
  record(
    "/mcp live issue links persist on the thread",
    "link_issue, list_thread_issues and unlink_issue read and write the thread's issues in the state database",
    linkedIssue?.isError === false &&
      JSON.stringify(listedIssues?.structuredContent).includes(issueUrl) &&
      unlinkedIssue?.structuredContent?.wasLinked === true &&
      eqJson(relistedIssues?.structuredContent?.issues, []),
    `link=${JSON.stringify(linkedIssue).slice(0, 160)} list=${JSON.stringify(listedIssues).slice(0, 160)} unlink=${JSON.stringify(unlinkedIssue).slice(0, 120)}`,
  );

  const scheduled = await mcpToolCall("schedule_task", {
    projectId: PROJECT_IDS[0]!,
    prompt: "sweep task",
    schedule: { type: "interval", everyMs: 3_600_000 },
    title: "Sweep task",
  });
  const scheduledId = scheduled?.structuredContent?.scheduledTaskId;
  const listedTasks = await mcpToolCall("list_scheduled_tasks", { projectId: PROJECT_IDS[0]! });
  const planLimited = await mcpToolCall("schedule_task", {
    projectId: PROJECT_IDS[0]!,
    prompt: "plan task",
    schedule: { type: "interval", everyMs: 3_600_000 },
  }, fullMcp, fullSession, { "t3-mode-limit": "approval-required/plan" });
  const planModes = queryDb("SELECT runtime_mode, interaction_mode FROM scheduled_tasks WHERE task_id = ?", String(planLimited?.structuredContent?.scheduledTaskId ?? ""))[0];
  const runNowEnv = await mcpToolCall("run_scheduled_task_now", { scheduledTaskId: String(scheduledId) }, fullMcp, fullSession, { "t3-mode-limit": "auto/default" });
  const deletedTask = await mcpToolCall("delete_scheduled_task", { scheduledTaskId: String(scheduledId) });
  const deletedPlan = await mcpToolCall("delete_scheduled_task", { scheduledTaskId: String(planLimited?.structuredContent?.scheduledTaskId ?? "") });
  record(
    "/mcp live scheduled tasks: schedule, list, plan-mode ceiling, environment tier, delete",
    "schedule_task stores a task, list_scheduled_tasks returns it, a plan-mode T3-Mode-Limit narrows the stored modes instead of refusing, run_scheduled_task_now under a non-full-access limit is refused as writesEnvironment, delete_scheduled_task removes both",
    scheduled?.isError === false &&
      typeof scheduledId === "string" &&
      JSON.stringify(listedTasks?.structuredContent).includes(scheduledId) &&
      planModes?.runtime_mode === "approval-required" &&
      planModes?.interaction_mode === "plan" &&
      runNowEnv?.isError === true &&
      JSON.stringify(runNowEnv).includes("full-access") &&
      deletedTask?.structuredContent?.deleted === true &&
      deletedPlan?.structuredContent?.deleted === true,
    `scheduled=${JSON.stringify(scheduled).slice(0, 160)} plan=${JSON.stringify(planModes)} runNow=${JSON.stringify(runNowEnv).slice(0, 160)} deleted=${JSON.stringify(deletedTask).slice(0, 80)}`,
  );

  const themeSet = await mcpToolCall("t3_theme_set", { themeId: "ocean", appearance: "dark" });
  const themeRead = await mcpToolCall("t3_theme_read", {});
  const toolSearch = await mcpToolCall("tool_search", { query: "pull_request" });
  const serversRead = await mcpToolCall("t3_mcp_servers_read", {});
  const projectRead = await mcpToolCall("t3_project_read", { projectId: PROJECT_IDS[0]! });
  const threadSearch = await mcpToolCall("t3_thread_search", { query: "thread" });
  const worktrees = await mcpToolCall("t3_worktree_list", {});
  const environmentLinks = await mcpToolCall("t3_environment_links", {});
  const sentToUser = await mcpToolCall("send_to_user", { message: "sweep says hi" });
  const previewOpened = await mcpToolCall("preview_open", { url: "http://localhost:5173" });
  const previewTabs = await mcpToolCall("t3_preview_list", {});
  const previewTab = previewTabs?.structuredContent?.sessions?.[0]?.tabId ?? previewOpened?.structuredContent?.tabId;
  const previewClosed = await mcpToolCall("t3_preview_close", { tabId: String(previewTab) });
  const devices = await mcpToolCall("device_list", {});
  const platformChecks: Record<string, boolean> = {
    t3_theme_set: themeSet?.isError === false,
    t3_theme_read: JSON.stringify(themeRead?.structuredContent).includes("ocean"),
    tool_search: JSON.stringify(toolSearch?.structuredContent).includes("pull_request"),
    t3_mcp_servers_read: serversRead?.isError === false,
    t3_project_read: JSON.stringify(projectRead?.structuredContent).includes(PROJECT_IDS[0]!),
    t3_thread_search: threadSearch?.isError === false,
    t3_worktree_list: worktrees?.isError === false,
    t3_environment_links: environmentLinks?.isError === false,
    send_to_user: sentToUser?.isError === false,
    preview_open: previewOpened?.isError === false,
    t3_preview_list: JSON.stringify(previewTabs?.structuredContent).includes("localhost:5173"),
    t3_preview_close: previewClosed?.structuredContent?.closed === true,
    device_list: devices?.isError === false,
  };
  const platformFailed = Object.entries(platformChecks).filter(([, ok]) => !ok).map(([name]) => name);
  record(
    "/mcp platform tools answer from in-process state",
    "t3_theme_set then t3_theme_read round-trip, tool_search finds the PR tools, t3_mcp_servers_read, t3_project_read of the seeded project, t3_thread_search, t3_worktree_list, t3_environment_links, send_to_user, preview_open/t3_preview_list/t3_preview_close and device_list all answer without a tool error",
    platformFailed.length === 0,
    `failed: ${platformFailed.join(", ")}; search=${JSON.stringify(threadSearch).slice(0, 200)} worktrees=${JSON.stringify(worktrees).slice(0, 200)} links=${JSON.stringify(environmentLinks).slice(0, 200)} servers=${JSON.stringify(serversRead).slice(0, 200)} send=${JSON.stringify(sentToUser).slice(0, 200)}`,
  );

  const readOnlyRefusals = await Promise.all(
    ["schedule_task", "link_pull_request", "unlink_issue", "t3_theme_set", "t3_thread_launch", "preview_open"].map(async (name) => [name, await mcpToolCall(name, {}, readOnlyMcp, readOnlySession)] as const),
  );
  const readOnlyRead = await mcpToolCall("list_thread_pull_requests", { threadId: sweepThread }, readOnlyMcp, readOnlySession);
  record(
    "/mcp a read-only MCP client is refused every write tier, and still reads",
    "schedule_task, link_pull_request, unlink_issue, t3_theme_set, t3_thread_launch and preview_open answer the read-only refusal; list_thread_pull_requests still answers",
    readOnlyRefusals.every(([, result]) => result?.isError === true && JSON.stringify(result).includes("read-only")) &&
      readOnlyRead?.isError === false,
    readOnlyRefusals.map(([name, result]) => `${name}=${JSON.stringify(result).slice(0, 80)}`).join(" "),
  );

  // --- Wave 4A/4B/4D/4F HTTP routes on the sandboxed server: each answers through its own
  // handler (not the static fallback), with the TS status family for this request.
  const sweepBase = baseUrl(sweepPort);
  const sweepBearer = { authorization: `Bearer ${sweepFull.access_token}` };
  const jsonPost = (path: string, body: Json) => {
    const text = JSON.stringify(body);
    return httpRequest("POST", `${sweepBase}${path}`, {
      headers: { ...sweepBearer, "content-type": "application/json", "content-length": String(Buffer.byteLength(text)) },
      body: text,
    });
  };
  const sweepJson = (body: string): any => {
    try {
      return JSON.parse(body);
    } catch {
      return undefined;
    }
  };
  // A TS thread-history cursor: base64url JSON naming the page anchor.
  const historyCursor = Buffer.from(JSON.stringify({ v: 1, seq: 0, st: "2026-01-01T00:00:00.000Z", si: "sweep", p: 0 })).toString("base64url");
  const sweepOrchestrationHeaders = { ...sweepBearer, "x-t3-orchestration-protocol": "2" };
  // Routes whose handler only answers a constant (voice models and transcription without a voice
  // engine, Connect link proof, relay config, reachability and unlink without a tunnel) are not
  // driven here, so the audit does not count them.
  const httpCases: ReadonlyArray<readonly [string, () => Promise<{ status: number; headers: NodeHTTP.IncomingHttpHeaders; body: string }>, (status: number, body: any) => boolean]> = [
    ["GET /.well-known/oauth-authorization-server", () => httpRequest("GET", `${sweepBase}/.well-known/oauth-authorization-server`), (status, body) => status === 200 && String(body?.authorization_endpoint).endsWith("/oauth/mcp/authorize")],
    ["GET /.well-known/oauth-protected-resource", () => httpRequest("GET", `${sweepBase}/.well-known/oauth-protected-resource`), (status, body) => status === 200 && typeof body === "object"],
    ["GET /.well-known/oauth-protected-resource/mcp", () => httpRequest("GET", `${sweepBase}/.well-known/oauth-protected-resource/mcp`), (status, body) => status === 200 && String(body?.resource).endsWith("/mcp")],
    ["POST /oauth/mcp/register", () => jsonPost("/oauth/mcp/register", { client_name: "sweep", redirect_uris: ["http://127.0.0.1:9/callback"] }), (status, body) => (status === 201 || status === 200) && typeof body?.client_id === "string"],
    ["GET /oauth/mcp/authorize", () => httpRequest("GET", `${sweepBase}/oauth/mcp/authorize?client_id=unknown&response_type=code`), (status) => status === 400],
    ["POST /oauth/mcp/approval", () => jsonPost("/oauth/mcp/approval", {}), (status) => status >= 400 && status < 500],
    ["POST /oauth/mcp/decision", () => jsonPost("/oauth/mcp/decision", {}), (status) => status >= 400 && status < 500],
    ["POST /oauth/mcp/token", () => jsonPost("/oauth/mcp/token", { grant_type: "authorization_code", code: "unknown" }), (status) => status >= 400 && status < 500],
    ["POST /oauth/mcp/revoke", () => jsonPost("/oauth/mcp/revoke", { token: "unknown" }), (status) => status >= 200 && status < 500],
    ["POST /api/connect/preferences", () => jsonPost("/api/connect/preferences", { publishAgentActivity: true, holdWebhooksWhileOffline: true }), (status, body) => status === 200 && body?.publishAgentActivity === true],
    ["GET /api/connect/link-state", () => httpRequest("GET", `${sweepBase}/api/connect/link-state`, { headers: sweepBearer }), (status, body) => status === 200 && body?.publishAgentActivity === true && body?.holdWebhooksWhileOffline === true],
    ["POST /api/connect/live-activity-preference", () => jsonPost("/api/connect/live-activity-preference", { liveActivitiesEnabled: true }), (status, body) => status === 200 && body?.ok === true],
    ["POST /api/voice/cloud/:provider/key", () => jsonPost("/api/voice/cloud/openai/key", { key: "sk-sweep-not-a-real-key" }), (status) => status === 204],
    ["GET /api/voice/cloud/keys", () => httpRequest("GET", `${sweepBase}/api/voice/cloud/keys`, { headers: sweepBearer }), (status, body) => status === 200 && body?.openai === true && body?.xai === false],
    ["GET /api/hooks/:hookId/:token", () => httpRequest("GET", `${sweepBase}/api/hooks/hook-unknown/token-unknown`), (status) => status === 404 || status === 405],
    ["GET /api/links/thread/history", () => httpRequest("GET", `${sweepBase}/api/links/thread/history`, { headers: sweepBearer }), (status) => status >= 400 && status < 500],
    ["GET /api/links/thread/item", () => httpRequest("GET", `${sweepBase}/api/links/thread/item`, { headers: sweepBearer }), (status) => status >= 400 && status < 500],
    ["GET /api/links/thread/stream", () => httpRequest("GET", `${sweepBase}/api/links/thread/stream`, { headers: sweepBearer }), (status) => status >= 400 && status < 500],
    ["POST /api/auth/connect-devices/approve", () => jsonPost("/api/auth/connect-devices/approve", {}), (status) => status >= 400 && status < 500],
    ["POST /api/auth/connect-devices/revoke", () => jsonPost("/api/auth/connect-devices/revoke", {}), (status) => status >= 400 && status < 500],
    ["GET /api/orchestration/threads/:threadId/bounded", () => httpRequest("GET", `${sweepBase}/api/orchestration/threads/${sweepThread}/bounded`, { headers: sweepOrchestrationHeaders }), (status, body) => status === 200 && typeof body === "object"],
    ["GET /api/orchestration/threads/:threadId/history", () => httpRequest("GET", `${sweepBase}/api/orchestration/threads/${sweepThread}/history?cursor=${historyCursor}`, { headers: sweepOrchestrationHeaders }), (status, body) => status === 200 && typeof body === "object"],
    ["GET /api/orchestration/threads/:threadId/transcript", () => httpRequest("GET", `${sweepBase}/api/orchestration/threads/${sweepThread}/transcript`, { headers: sweepOrchestrationHeaders }), (status) => status === 200],
  ];
  for (const [route, send, expected] of httpCases) {
    const response = await send();
    const type = String(response.headers["content-type"] ?? "");
    // The static-web fallback answers unknown GETs with the SPA shell; a route's own handler never does.
    const ownHandler = !type.startsWith("text/html") || route.includes("/oauth/mcp/authorize");
    record(`wave 4 HTTP ${route}`, `answers ${response.status} from its own handler with the TS shape`, ownHandler && expected(response.status, sweepJson(response.body)), `${response.status} ${type} ${response.body.slice(0, 200)}`);
  }
  process.kill(sweepServer.pid!, "SIGTERM");
  await waitExit(sweepServer, 15_000);

  // --- t3 update --check / --verify against a local release manifest.
  let manifestBody = "";
  const manifestServer = NodeHTTP.createServer((_request, response) => {
    response.writeHead(200, { "content-type": "application/json" });
    response.end(manifestBody);
  });
  await new Promise<void>((resolve) => manifestServer.listen(0, "127.0.0.1", resolve));
  const manifestAddress = manifestServer.address();
  const manifestUrl = `http://127.0.0.1:${typeof manifestAddress === "object" && manifestAddress !== null ? manifestAddress.port : 0}/release-manifest.json`;
  // Async: the manifest server answers on this event loop, which spawnSync would block.
  const updateCheck = (...updateArgs: string[]) =>
    new Promise<{ code: number | null; stdout: string; stderr: string }>((resolve) => {
      NodeChildProcess.execFile(cliBin, ["update", ...updateArgs], { encoding: "utf8", timeout: 30_000 }, (error, stdout, stderr) =>
        resolve({ code: error === null ? 0 : typeof error.code === "number" ? error.code : -1, stdout, stderr }),
      );
    });
  const releaseManifest = (commit: string, assets: Json[]) =>
    JSON.stringify({
      channel: "nightly-rust",
      version: "0.0.0-nightly.20261208.smoke00",
      commit,
      builtAt: "2026-12-08T00:00:00Z",
      assets,
    });
  manifestBody = releaseManifest("0000000000000000000000000000000000000000", []);
  const firstCheck = await updateCheck("--check", "--json", "--manifest-url", manifestUrl);
  const current = firstCheck.code === 0 ? JSON.parse(firstCheck.stdout).current : null;
  const tarball = NodePath.join(t3Home, "t3-smoke.tar.gz");
  NodeFS.writeFileSync(tarball, "smoke release bytes");
  const tarballSha = NodeCrypto.createHash("sha256").update(NodeFS.readFileSync(tarball)).digest("hex");
  manifestBody = releaseManifest(String(current?.commit ?? ""), [
    { target: String(current?.target ?? ""), name: "t3-smoke.tar.gz", url: "https://example.invalid/t3-smoke.tar.gz", sha256: tarballSha, size: 19 },
  ]);
  const secondCheck = await updateCheck("--check", "--json", "--manifest-url", manifestUrl);
  const second = secondCheck.code === 0 ? JSON.parse(secondCheck.stdout) : null;
  const verified = await updateCheck("--manifest-url", manifestUrl, "--verify", tarball, "--json");
  NodeFS.writeFileSync(tarball, "tampered release bytes");
  const tampered = await updateCheck("--manifest-url", manifestUrl, "--verify", tarball, "--json");
  await new Promise<void>((resolve) => manifestServer.close(() => resolve()));
  record(
    "t3 update --check / --verify read a live release manifest",
    "against a local manifest: an older commit is update-available, this build's own commit with an asset for its target is up-to-date and names the asset, --verify accepts the file whose SHA-256 Node computed and rejects it once tampered",
    firstCheck.code === 0 &&
      JSON.parse(firstCheck.stdout).status === "update-available" &&
      typeof current?.commit === "string" &&
      current.commit.length > 0 &&
      second?.status === "up-to-date" &&
      second?.asset?.name === "t3-smoke.tar.gz" &&
      verified.code === 0 &&
      JSON.parse(verified.stdout).verified === true &&
      JSON.parse(verified.stdout).sha256 === tarballSha &&
      tampered.code !== 0,
    `first=${firstCheck.code}:${firstCheck.stdout.slice(0, 120)}${firstCheck.stderr.slice(0, 120)} second=${JSON.stringify(second)?.slice(0, 160)} verify=${verified.code}:${verified.stdout.slice(0, 120)}${verified.stderr.slice(0, 120)} tampered=${tampered.code}`,
  );
  }
} catch (cause) {
  fail("e2e", cause instanceof Error ? (cause.stack ?? cause.message) : String(cause));
} finally {
  killChildren();
  NodeFS.rmSync(t3Home, { recursive: true, force: true });
}

process.exit(failed ? 1 : 0);
