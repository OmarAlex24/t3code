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
const Fiber = await fromServer("effect/Fiber");
const Result = await fromServer("effect/Result");
const SqlClient = await fromServer("effect/sql/SqlClient");
const Digest = await fromServer("effect/crypto/Digest");
const Mac = await fromServer("effect/crypto/Mac");
const RpcClient = await fromServer("effect/rpc/RpcClient");
const RpcSerialization = await fromServer("effect/rpc/RpcSerialization");
const Socket = await fromServer("effect/socket/Socket");

const NodeSqliteClient = await repoModule("packages/shared/src/nodeSqliteClient.ts");
const Migrations = await repoModule("apps/server/src/persistence/Migrations.ts");
const OrchestrationEventStoreModule = await repoModule(
  "apps/server/src/persistence/OrchestrationEventStore.ts",
);
const ProjectStore = await repoModule("apps/server/src/orchestration-v2/ProjectStore.ts");
const ProjectionStore = await repoModule("apps/server/src/orchestration-v2/ProjectionStore.ts");
const appEvents = await repoModule("packages/contracts/src/applicationEvent.ts");
const v2 = await repoModule("packages/contracts/src/orchestrationV2.ts");
const projectContracts = await repoModule("packages/contracts/src/orchestrationProject.ts");
const settingsContracts = await repoModule("packages/contracts/src/settings.ts");
const authContracts = await repoModule("packages/contracts/src/auth.ts");
const rpcContracts = await repoModule("packages/contracts/src/rpc.ts");
const bootstrapContracts = await repoModule("packages/contracts/src/desktopBootstrap.ts");
const readiness = await repoModule("packages/shared/src/desktopReadinessProof.ts");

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
): Promise<{ status: number; body: string }> =>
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
          resolve({ status: response.statusCode ?? 0, body }),
        );
      },
    );
    request.on("error", reject);
    if (options.body !== undefined) request.write(options.body);
    request.end();
  });

const rawWsStatus = (port: number, path: string): Promise<number> =>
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
      },
    });
    request.once("upgrade", () => resolve(101));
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
      if (sampledProjects.length !== 2) throw new Error("expected 2 sampled project.created events");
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
          },
        };
        yield* sql.withTransaction(projections.apply(threadEvent));
      }

      const shells = yield* projects.listShells();
      const shellSnapshot = yield* projections.getShellSnapshot();
      const snapshotSequence = yield* eventStore.latestApplicationSequence;
      return { shells, shellSnapshot, snapshotSequence };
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
};

try {
  const result = await seedDatabase(dbPath);
  seeded = {
    projects: encodeShells(result.shells),
    threads: encodeThreads(result.shellSnapshot.threads),
    archivedThreads: encodeThreads(result.shellSnapshot.archivedThreads),
    snapshotSequence: result.snapshotSequence,
  };
  console.log(
    JSON.stringify(
      {
        projects: seeded.projects.length,
        liveThreads: seeded.threads.length,
        archivedThreads: seeded.archivedThreads.length,
        snapshotSequence: seeded.snapshotSequence,
        expected: seeded,
      },
      null,
      2,
    ),
  );
  await attempt(
    "seed-counts",
    "2 projects, 2 live threads, 1 archived thread, sequence > 0",
    () =>
      Promise.resolve(
        seeded.projects.length === 2 &&
          seeded.threads.length === 2 &&
          seeded.archivedThreads.length === 1 &&
          seeded.snapshotSequence > 0,
      ),
  );
} catch (cause) {
  fail("seed", cause instanceof Error ? cause.stack ?? cause.message : String(cause));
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

const spawnServer = async (port: number) => {
  const child = NodeChildProcess.spawn(serverBin, ["--bootstrap-delivery", "stdin"], {
    stdio: ["pipe", "inherit", "inherit"],
  });
  spawnedChildren.push(child);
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
  child.stdin?.on("error", () => {
    // The server may exit before draining stdin; readiness polling reports it.
  });
  child.stdin?.end(`${JSON.stringify(envelope)}\n`);
  return child;
};

const baseUrl = (port: number) => `http://127.0.0.1:${port}`;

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
  return Schema.decodeSync(authContracts.AuthAccessTokenResult)(JSON.parse(response.body));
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
  return Schema.decodeSync(authContracts.AuthWebSocketTicketResult)(JSON.parse(response.body));
};

const socketUrl = (port: number, ticket: string) =>
  `ws://127.0.0.1:${port}/ws?orchestrationProtocol=2&wsTicket=${encodeURIComponent(ticket)}`;

const withClient = (port: number, ticket: string, run: (client: any) => any) => {
  const clientLayer = RpcClient.layerProtocolSocket().pipe(
    Layer.provide(Socket.layerWebSocket(socketUrl(port, ticket))),
    Layer.provide(RpcSerialization.layerJson),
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

const settingsCodec = Schema.toCodecJson(settingsContracts.ServerSettings);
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
  await attempt(
    "readiness-proof",
    "proof verifies against desktopReadinessSecret",
    () =>
      Effect.runPromise(
        Effect.gen(function* () {
          const valid = yield* readiness.isValidDesktopReadinessProof(
            desktopReadinessSecret,
            challenge,
            proof,
          );
          if (!valid) throw new Error(`proof mismatch for ${challenge}`);
          return true;
        }).pipe(Effect.provide(Mac.layerWebCrypto)),
      ),
  );

  // Credentials: one full token and one narrow token.
  const fullAccessToken = await exchangeToken(port);
  const fullTicket = await mintTicket(port, fullAccessToken.access_token);
  const narrowAccessToken = await exchangeToken(port, authContracts.AuthOrchestrationReadScope);
  const narrowTicket = await mintTicket(port, narrowAccessToken.access_token);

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
        `/ws?wsTicket=${encodeURIComponent(fullTicket.ticket)}`,
      ).then((status) => status === 426),
  );

  // The real client against the real server.
  await withClient(port, fullTicket.ticket, (client: any) =>
    Effect.gen(function* () {
      const config = yield* client.server.getConfig({});
      record(
        "server.getConfig",
        "protocol version 2, default settings, desktop-bootstrap advertised",
        config.environment?.orchestrationProtocolVersion === 2 &&
          eqJson(wire(config.settings), expectedSettings) &&
          Array.isArray(config.auth?.bootstrapMethods) &&
          config.auth.bootstrapMethods.includes("desktop-bootstrap"),
        `version=${config.environment?.orchestrationProtocolVersion}`,
      );

      const snapshot = yield* client.orchestration.getArchivedShellSnapshot({});
      record(
        "orchestration.getArchivedShellSnapshot",
        "projects/threads/snapshotSequence equal the TS services",
        eqJson(encodeShells(snapshot.projects), seeded.projects) &&
          eqJson(encodeThreads(snapshot.threads), seeded.threads) &&
          snapshot.snapshotSequence === seeded.snapshotSequence,
        `sequence=${snapshot.snapshotSequence} expected=${seeded.snapshotSequence}`,
      );

      const collected = [
        ...(yield* Stream.runCollect(
          client.orchestration.subscribeShell({ requestCompletionMarker: true }).pipe(
            Stream.take(2),
          ),
        )),
      ];
      const first = collected[0];
      const second = collected[1];
      record(
        "orchestration.subscribeShell completion marker",
        "item 1 snapshot matches TS, item 2 synchronized",
        collected.length === 2 &&
          first?.kind === "snapshot" &&
          first.snapshot?.snapshotSequence === seeded.snapshotSequence &&
          eqJson(encodeShells(first.snapshot?.projects ?? []), seeded.projects) &&
          eqJson(encodeThreads(first.snapshot?.threads ?? []), seeded.threads) &&
          eqJson(encodeThreads(first.snapshot?.archivedThreads ?? []), seeded.archivedThreads) &&
          second?.kind === "synchronized",
        `kinds=${collected.map((item: any) => item?.kind).join(",")}`,
      );

      // Interrupt a forked subscribeShell stream, then keep using the client.
      const firstItem = yield* Deferred.make();
      const streamFiber = yield* Effect.forkChild(
        client.orchestration.subscribeShell({}).pipe(
          Stream.runForEach(() => Deferred.succeed(firstItem, undefined).pipe(Effect.asVoid)),
        ),
      );
      yield* Deferred.await(firstItem);
      const interrupted = yield* Fiber.interrupt(streamFiber).pipe(
        Effect.race(Effect.sleep("5 seconds").pipe(Effect.as("timeout"))),
      );
      record(
        "subscribeShell interrupt",
        "forked stream interrupted within 5s, client still usable",
        interrupted !== "timeout",
        `interrupt outcome=${String(interrupted)}`,
      );
      yield* client.server.probe({});
      check("server.probe after interrupt", "same client answered after interrupt");
    }),
  );

  // Narrow-scope client: runStorageCleanup must be refused, getConfig still allowed.
  await withClient(port, narrowTicket.ticket, (client: any) =>
    Effect.gen(function* () {
      const denied = yield* Effect.result(client.server.runStorageCleanup({}));
      record(
        "narrow token runStorageCleanup refused",
        "EnvironmentAuthorizationError with requiredScope settings:write",
        Result.isFailure(denied) &&
          (denied.failure as any)._tag === "EnvironmentAuthorizationError" &&
          (denied.failure as any).requiredScope === authContracts.AuthSettingsWriteScope,
        `error=${Result.isFailure(denied) ? String((denied.failure as any)?._tag) : "succeeded"}`,
      );
      yield* client.server.getConfig({});
      check("narrow token getConfig", "orchestration:read token still reads config");
    }),
  );

  // A second server on the same state directory must refuse with exit code 78.
  const secondPort = await freePort();
  const secondServer = await spawnServer(secondPort);
  const secondExit = await waitExit(secondServer, 15_000);
  await attempt(
    "second server state-dir lock",
    "same t3Home exits 78 within 15s",
    () => Promise.resolve(secondExit === bootstrapContracts.SERVER_EXIT_CODE_STATE_DIR_OWNED),
  );

  // SIGTERM the first server; it must exit cleanly.
  process.kill(firstServer.pid, "SIGTERM");
  const firstExit = await waitExit(firstServer, 15_000);
  await attempt(
    "SIGTERM clean shutdown",
    "first server exits 0 within 15s",
    () => Promise.resolve(firstExit === 0),
  );
} catch (cause) {
  fail("e2e", cause instanceof Error ? cause.stack ?? cause.message : String(cause));
} finally {
  killChildren();
  NodeFS.rmSync(t3Home, { recursive: true, force: true });
}

process.exit(failed ? 1 : 0);