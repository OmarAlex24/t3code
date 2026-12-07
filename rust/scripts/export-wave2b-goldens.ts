// Wave 2B golden fixtures. Every expected output comes from running the repo's real TS modules:
// EffectOutboxV2 over an in-memory statev2 database, PayloadSigner, and GitVcsDriver's checkpoint
// operations on a temporary git repository.
// Run from the repo root:
//   node rust/scripts/export-wave2b-goldens.ts [outbox|auth|checkpoint]
// Output is byte-stable: the clock is a TestClock, git author and committer dates are pinned.
import * as NodeChild from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { Effect, Layer, Schema, fromServer, makeHeader, repoModule, wire, writeGolden } from "./golden-engine.ts";

const header = makeHeader("rust/scripts/export-wave2b-goldens.ts");
const only = process.argv[2];
const wants = (section: string) => only === undefined || only === section;

const OUTBOX_SOURCE = "apps/server/src/orchestration-v2/EffectOutbox.ts";
const WORKER_SOURCE = "apps/server/src/orchestration-v2/EffectWorker.ts";
const SIGNER_SOURCE = "apps/server/src/auth/PayloadSigner.ts";
const SESSION_STORE_SOURCE = "apps/server/src/auth/SessionStore.ts";
const SECRET_STORE_SOURCE = "apps/server/src/auth/ServerSecretStore.ts";
const GIT_DRIVER_SOURCE = "apps/server/src/vcs/GitVcsDriver.ts";
const CHECKPOINT_SERVICE_SOURCE = "apps/server/src/orchestration-v2/CheckpointService.ts";

const { TestClock } = await fromServer("effect/testing");
const Option = await fromServer("effect/Option");
const DateTime = await fromServer("effect/DateTime");
const SqlClient = await fromServer("effect/sql/SqlClient");
const NodeCrypto = await fromServer("@effect/platform-node/NodeCrypto");
const NodeServices = await fromServer("@effect/platform-node/NodeServices");

const BASE_MS = Date.UTC(2026, 0, 1, 0, 0, 0);

// ---------------------------------------------------------------------------------------------
// outbox: orchestration/effect_outbox_cases.json

if (wants("outbox")) {
  const SqlitePersistence = await repoModule("apps/server/src/persistence/Sqlite.ts");
  const Outbox = await repoModule(OUTBOX_SOURCE);
  const db = SqlitePersistence.layerMemory;
  const layer = Layer.mergeAll(db, Outbox.layer.pipe(Layer.provide(db)));

  const effect = (id: string, threadId: string, request: unknown, availableAtSeconds?: number) => ({
    id,
    commandId: `cmd:${id}`,
    threadId,
    request,
    ...(availableAtSeconds === undefined
      ? {}
      : { availableAt: DateTime.makeUnsafe(BASE_MS + availableAtSeconds * 1000) }),
  });
  const wireEffect = (value: any) => (value === null ? null : wire(value));
  type Step = { at: number; op: string; input: any };
  const steps: Step[] = [
    {
      at: 0,
      op: "enqueue",
      input: [
        effect("effect-01", "thread-a", { type: "checkpoint.capture", runId: "run-a1", scopeId: "scope-a" }),
        effect("effect-02", "thread-a", { type: "terminal.cleanup" }),
        effect("effect-03", "thread-b", { type: "thread-title.generate", kind: { type: "regenerate" } }),
        effect("effect-04", "thread-b", { type: "checkpoint.capture", runId: "run-b1", scopeId: "scope-b" }),
        effect("effect-05", "thread-c", { type: "scheduled-tasks.cleanup" }),
        effect("effect-06", "thread-c", { type: "preview.cleanup" }, 60),
        effect("effect-07", "thread-d", {
          type: "thread-title.generate",
          kind: { type: "initial", messageId: "message-d1" },
        }),
        effect("effect-08", "thread-f", {
          type: "provider-turn.interrupt",
          providerSessionId: "session-f",
          providerThreadId: "provider-thread-f",
          providerTurnId: "turn-f",
        }),
      ],
    },
    // A row this build cannot decode: claimNext fails it and keeps looking.
    { at: 0, op: "insertRaw", input: { effectId: "effect-00", threadId: "thread-e", effectType: "terminal.cleanup", payloadJson: "{not json" } },
    { at: 0, op: "claimNext", input: { workerId: "worker-1" } },
    { at: 0, op: "claimNext", input: { workerId: "worker-1" } },
    { at: 0, op: "claimNext", input: { workerId: "worker-1", maxRunningTitleGenerations: 1 } },
    { at: 0, op: "claimNext", input: { workerId: "worker-2", maxRunningTitleGenerations: 1 } },
    { at: 0, op: "claimNext", input: { workerId: "worker-2", maxRunningTitleGenerations: 1 } },
    { at: 0, op: "nextClaimableAt", input: { maxRunningTitleGenerations: 1 } },
    { at: 0, op: "nextClaimableAt", input: {} },
    // EffectWorker's retry delay: min(30s, 100ms * 2^(attempt - 1)).
    { at: 1, op: "retry", input: { effectId: "effect-01", workerId: "worker-1", error: "boom", delayMs: 100 } },
    { at: 1, op: "succeed", input: { effectId: "effect-01", workerId: "worker-2" } },
    { at: 1, op: "nextClaimableAt", input: {} },
    { at: 1, op: "claimNext", input: { workerId: "worker-1" } },
    { at: 2, op: "claimNext", input: { workerId: "worker-1" } },
    { at: 2, op: "retry", input: { effectId: "effect-01", workerId: "worker-1", error: "boom again", delayMs: 200 } },
    { at: 3, op: "claimNext", input: { workerId: "worker-1" } },
    // Dead-lettered after its last attempt.
    { at: 3, op: "fail", input: { effectId: "effect-01", workerId: "worker-1", error: "gave up" } },
    { at: 3, op: "fail", input: { effectId: "effect-01", workerId: "worker-1", error: "twice" } },
    { at: 4, op: "claimNext", input: { workerId: "worker-1" } },
    { at: 5, op: "succeed", input: { effectId: "effect-03", workerId: "worker-1" } },
    { at: 5, op: "succeed", input: { effectId: "effect-04", workerId: "worker-1" } },
    { at: 5, op: "cancelUnsettled", input: { threadId: "thread-c", effectTypes: ["preview.cleanup"], reason: "Stopped." } },
    { at: 5, op: "cancelUnsettled", input: { threadId: "thread-c", effectTypes: [], reason: "Nothing." } },
    { at: 6, op: "get", input: { effectId: "effect-06" } },
    { at: 6, op: "get", input: { effectId: "missing" } },
    { at: 6, op: "listByCommandId", input: { commandId: "cmd:effect-02" } },
    // A crash: effect-02 and effect-05 are running, effect-08 (process-bound) is pending.
    { at: 10, op: "reconcileAfterProcessLoss", input: {} },
    { at: 10, op: "claimNext", input: { workerId: "worker-3" } },
    { at: 10 + 7 * 24 * 3600 + 1, op: "pruneSettled", input: {} },
  ];

  const cases = await Effect.runPromise(
    Effect.gen(function* () {
      const outbox = yield* Outbox.EffectOutboxV2;
      const sql = yield* SqlClient.SqlClient;
      const results: any[] = [];
      for (const step of steps) {
        yield* TestClock.setTime(BASE_MS + step.at * 1000);
        let output: any;
        switch (step.op) {
          case "enqueue":
            yield* outbox.enqueue(step.input);
            output = null;
            break;
          case "insertRaw": {
            const now = new Date(BASE_MS + step.at * 1000).toISOString();
            yield* sql`INSERT INTO orchestration_v2_effect_outbox (effect_id, command_id, thread_id, effect_type, payload_json, status, attempt_count, available_at, created_at, updated_at) VALUES (${step.input.effectId}, ${"cmd:" + step.input.effectId}, ${step.input.threadId}, ${step.input.effectType}, ${step.input.payloadJson}, 'pending', 0, ${now}, ${now}, ${now})`;
            output = null;
            break;
          }
          case "claimNext":
          case "get": {
            const found =
              step.op === "get" ? yield* outbox.get(step.input.effectId) : yield* outbox.claimNext(step.input);
            output = Option.isSome(found) ? wireEffect(found.value) : null;
            break;
          }
          case "nextClaimableAt": {
            const found = yield* outbox.nextClaimableAt(step.input);
            output = Option.isSome(found) ? DateTime.formatIso(found.value) : null;
            break;
          }
          case "listByCommandId":
            output = wire(yield* outbox.listByCommandId(step.input.commandId));
            break;
          case "succeed":
          case "retry":
          case "fail":
            output = yield* (outbox as any)[step.op](step.input);
            break;
          case "cancelUnsettled":
            output = wire(yield* outbox.cancelUnsettled(step.input));
            break;
          case "reconcileAfterProcessLoss":
            output = wire(yield* outbox.reconcileAfterProcessLoss);
            break;
          case "pruneSettled":
            output = yield* outbox.pruneSettled;
            break;
          default:
            throw new Error(`unknown step ${step.op}`);
        }
        const rows = yield* sql`SELECT * FROM orchestration_v2_effect_outbox ORDER BY effect_id`;
        results.push({
          at: new Date(BASE_MS + step.at * 1000).toISOString(),
          op: step.op,
          input: wire(step.input),
          output,
          rows: wire(rows),
        });
      }
      return results;
    }).pipe(Effect.provide(layer), Effect.provide(TestClock.layer()), Effect.scoped),
  );
  const inputFor = (step: any) =>
    step.op === "enqueue"
      ? step.input.map((pending: any) => ({
          ...pending,
          ...(pending.availableAt === undefined ? {} : { availableAt: pending.availableAt }),
        }))
      : step.input;
  writeGolden("orchestration/effect_outbox_cases.json", {
    ...header([OUTBOX_SOURCE, WORKER_SOURCE]),
    notes: [
      "steps run in order against one freshly migrated in-memory statev2 database through the real EffectOutboxV2 (TestClock set to `at` before each step).",
      "enqueue inputs are PendingOrchestrationEffectV2 ({ id, commandId, threadId, request, availableAt? }); availableAt is an ISO string here. insertRaw writes a row whose payload_json does not decode.",
      "output is the operation's result: an OrchestrationEffectV2 object or null for claimNext/get, an ISO string or null for nextClaimableAt, a boolean for succeed/retry/fail, the cancelled effect ids for cancelUnsettled, { requeued, cancelled } for reconcileAfterProcessLoss and the deleted row count for pruneSettled.",
      "rows is SELECT * FROM orchestration_v2_effect_outbox ORDER BY effect_id after the step, as node:sqlite returns them.",
      "EffectWorker policy (not a step): maxAttempts defaults to 5; a failed attempt below it retries after min(30000, 100 * 2^max(0, attemptCount - 1)) ms; at maxAttempts it fails (dead-letters) the effect.",
    ],
    processBoundEffectTypes: wire(Outbox.PROCESS_BOUND_EFFECT_TYPES),
    replaySafeEffectTypesAfterProcessLoss: wire(Outbox.REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS),
    steps: cases.map((result, index) => ({ ...result, input: wire(inputFor({ ...steps[index], input: result.input })) })),
  });
}

// ---------------------------------------------------------------------------------------------
// auth: auth/session_tokens.json

if (wants("auth")) {
  const Signer = await repoModule(SIGNER_SOURCE);
  const Base64Url = await fromServer("effect/encoding/Base64Url");
  const secretHex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
  const secret = Uint8Array.from(Buffer.from(secretHex, "hex"));
  const encodeJson = (value: unknown) => Base64Url.encode(new TextEncoder().encode(JSON.stringify(value)));
  const iat = BASE_MS;
  const day = 24 * 3600 * 1000;
  const sessionClaims: Array<{ name: string; claims: Record<string, unknown> }> = [
    {
      name: "bearer desktop bootstrap",
      claims: {
        v: 1,
        kind: "session",
        sid: "11111111-1111-4111-8111-111111111111",
        sub: "desktop-bootstrap",
        scopes: ["orchestration:read", "orchestration:operate"],
        method: "bearer-access-token",
        iat,
        exp: iat + 30 * day,
      },
    },
    {
      name: "browser cookie with every optional claim",
      claims: {
        v: 2,
        kind: "session",
        sid: "22222222-2222-4222-8222-222222222222",
        sub: "browser",
        scopes: ["orchestration:read"],
        method: "browser-session-cookie",
        jkt: "thumbprint-abc",
        rtc: "approval-required",
        plk: 1,
        rnw: 1,
        iat,
        exp: iat + day,
      },
    },
    {
      name: "dpop token, unicode subject",
      claims: {
        v: 1,
        kind: "session",
        sid: "33333333-3333-4333-8333-333333333333",
        sub: "Pareja ✓ iPhone",
        scopes: [],
        method: "dpop-access-token",
        jkt: "dpop-thumb",
        iat,
        exp: iat + 1000,
      },
    },
  ];
  const wsClaims = [
    {
      name: "websocket ticket",
      claims: { v: 1, kind: "websocket", sid: "11111111-1111-4111-8111-111111111111", iat, exp: iat + 5 * 60 * 1000 },
    },
    {
      name: "websocket ticket for a use",
      claims: {
        v: 1,
        kind: "websocket",
        sid: "22222222-2222-4222-8222-222222222222",
        aud: "terminal",
        jkt: "thumbprint-abc",
        iat,
        exp: iat + 5 * 60 * 1000,
      },
    },
  ];
  const result = await Effect.runPromise(
    Effect.gen(function* () {
      const signer = yield* Signer.fromSecret(secret);
      const signatures: any[] = [];
      for (const payload of ["", "hello", "eyJ2IjoxfQ", "ünïcödé ✓", "a.b.c"]) {
        signatures.push({ payload, signature: yield* signer.sign(payload) });
      }
      const verify: any[] = [];
      const good = yield* signer.sign("hello");
      for (const [payload, signature] of [
        ["hello", good],
        ["hello!", good],
        ["hello", good.slice(0, -1)],
        ["hello", `${good}=`],
        ["hello", "!!!"],
        ["hello", ""],
      ] as const) {
        verify.push({ payload, signature, valid: yield* signer.verify(payload, signature) });
      }
      const tokens = async () => [];
      void tokens;
      const sign = (list: typeof sessionClaims) =>
        Effect.forEach(list, ({ name, claims }) =>
          Effect.gen(function* () {
            const encodedPayload = encodeJson(claims);
            return { name, claims, token: `${encodedPayload}.${yield* signer.sign(encodedPayload)}` };
          }),
        );
      return {
        signatures,
        verify,
        sessionTokens: yield* sign(sessionClaims),
        webSocketTokens: yield* sign(wsClaims),
      };
    }).pipe(Effect.provide(NodeCrypto.layer)),
  );
  writeGolden("auth/session_tokens.json", {
    ...header([SIGNER_SOURCE, SESSION_STORE_SOURCE, SECRET_STORE_SOURCE]),
    notes: [
      "secretHex is the 32-byte server-signing-key. signatures and verify come from the real PayloadSigner.fromSecret (HMAC-SHA256, unpadded base64url).",
      "sessionTokens / webSocketTokens are `${base64url(JSON.stringify(claims))}.${sign(payload)}`, the format SessionStore.signClaims and issueWebSocketToken produce; claims keep the SessionClaims / WebSocketClaims field order (v, kind, sid, sub, scopes, method, jkt, rtc, plk, rnw, iat, exp).",
    ],
    secretHex,
    ...wire(result),
  });
}

// ---------------------------------------------------------------------------------------------
// checkpoint: git/checkpoint_cases.json

if (wants("checkpoint")) {
  const GitVcsDriver = await repoModule(GIT_DRIVER_SOURCE);
  const VcsProcess = await repoModule("apps/server/src/vcs/VcsProcess.ts");
  const VcsDriver = await repoModule("apps/server/src/vcs/VcsDriver.ts");
  const ServerConfig = await repoModule("apps/server/src/config.ts");
  const CheckpointService = await repoModule(CHECKPOINT_SERVICE_SOURCE);
  const pinnedDates = {
    GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
    GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
  };
  Object.assign(process.env, pinnedDates);
  const repo = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-wave2b-git-"));
  const git = (...args: string[]) =>
    NodeChild.execFileSync("git", args, { cwd: repo, encoding: "utf8", env: { ...process.env } }).trim();
  git("init", "-q", "-b", "main");
  git("config", "user.email", "test@test.com");
  git("config", "user.name", "Test");
  git("config", "commit.gpgsign", "false");
  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "one\ntwo\n");
  NodeFS.writeFileSync(NodePath.join(repo, "b.txt"), "bee\n");
  NodeFS.mkdirSync(NodePath.join(repo, "dir"));
  NodeFS.writeFileSync(NodePath.join(repo, "dir", "c.txt"), "sea\n");
  git("add", "-A");
  git("commit", "-q", "-m", "init");
  const initialHead = git("rev-parse", "HEAD");

  const layer = Layer.mergeAll(GitVcsDriver.layerVcs, GitVcsDriver.layer).pipe(
    Layer.provide(ServerConfig.layerTest(process.cwd(), { prefix: "t3-wave2b-git-config-" })),
    Layer.provideMerge(VcsProcess.layer),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer)),
  );
  const describeRef = (ref: string) => {
    const commit = git("rev-parse", ref);
    return {
      commit,
      tree: git("rev-parse", `${ref}^{tree}`),
      parents: git("rev-list", "--parents", "-n", "1", ref).split(" ").slice(1),
      message: git("log", "-1", "--format=%B", ref),
      files: git("ls-tree", "-r", "--name-only", ref).split("\n").filter(Boolean),
    };
  };
  const worktree = () => {
    const files: Record<string, string> = {};
    const walk = (dir: string) => {
      for (const entry of NodeFS.readdirSync(dir, { withFileTypes: true })) {
        if (entry.name === ".git") continue;
        const full = NodePath.join(dir, entry.name);
        if (entry.isDirectory()) walk(full);
        else files[NodePath.relative(repo, full)] = NodeFS.readFileSync(full, "utf8");
      }
    };
    walk(repo);
    return Object.fromEntries(Object.entries(files).sort(([a], [b]) => (a < b ? -1 : 1)));
  };
  const state = () => ({
    head: git("rev-parse", "HEAD"),
    status: git("status", "--porcelain=v1", "--untracked-files=all"),
    refs: git("for-each-ref", "--format=%(refname)", "refs/t3").split("\n").filter(Boolean),
    worktree: worktree(),
  });

  const output = await Effect.runPromise(
    Effect.gen(function* () {
      const driver = yield* VcsDriver.VcsDriver;
      const ops = driver.checkpoints;
      const refFor = (scopeId: string, ordinalWithinScope: number) =>
        CheckpointService.checkpointRefForScopeOrdinal({ scopeId, ordinalWithinScope });
      const refNames: any[] = [];
      for (const [scopeId, ordinal] of [
        ["scope:thread-1", 0],
        ["scope:thread-1", 1],
        ["scope:thread-1", 12],
        ["checkpoint-scope:ü/✓", 3],
      ] as const) {
        refNames.push({ scopeId, ordinalWithinScope: ordinal, ref: yield* refFor(scopeId, ordinal) });
      }
      const ref0 = refNames[0].ref;
      const ref1 = refNames[1].ref;
      const steps: any[] = [];
      const record = (op: string, input: unknown, result: unknown) =>
        steps.push({ op, input: wire(input), output: wire(result ?? null), after: state() });

      const capture0 = yield* ops.captureCheckpoint({ cwd: repo, checkpointRef: ref0 });
      record("captureCheckpoint", { checkpointRef: ref0 }, capture0);
      steps.at(-1).ref = describeRef(ref0);

      NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "one\nTWO\nthree\n");
      NodeFS.rmSync(NodePath.join(repo, "b.txt"));
      NodeFS.writeFileSync(NodePath.join(repo, "new.txt"), "fresh\n");
      NodeFS.writeFileSync(NodePath.join(repo, "dir", "d.txt"), "dee\n");
      const capture1 = yield* ops.captureCheckpoint({
        cwd: repo,
        checkpointRef: ref1,
        previousCheckpointRef: ref0,
      });
      record("captureCheckpoint", { checkpointRef: ref1, previousCheckpointRef: ref0 }, capture1);
      steps.at(-1).ref = describeRef(ref1);

      for (const format of ["patch", "numstat"] as const) {
        const diff = yield* ops.diffCheckpoints({
          cwd: repo,
          fromCheckpointRef: ref0,
          toCheckpointRef: ref1,
          ignoreWhitespace: false,
          format,
        });
        record("diffCheckpoints", { fromCheckpointRef: ref0, toCheckpointRef: ref1, ignoreWhitespace: false, format }, diff);
      }
      const filtered = yield* ops.diffCheckpoints({
        cwd: repo,
        fromCheckpointRef: ref0,
        toCheckpointRef: ref1,
        ignoreWhitespace: false,
        filePaths: ["a.txt"],
      });
      record("diffCheckpoints", { fromCheckpointRef: ref0, toCheckpointRef: ref1, ignoreWhitespace: false, filePaths: ["a.txt"] }, filtered);

      record("hasCheckpointRef", { checkpointRef: ref1 }, yield* ops.hasCheckpointRef({ cwd: repo, checkpointRef: ref1 }));
      record(
        "hasCheckpointRef",
        { checkpointRef: refNames[2].ref },
        yield* ops.hasCheckpointRef({ cwd: repo, checkpointRef: refNames[2].ref }),
      );
      record(
        "restoreCheckpoint",
        { checkpointRef: ref0 },
        yield* ops.restoreCheckpoint({ cwd: repo, checkpointRef: ref0 }),
      );
      record(
        "restoreCheckpoint",
        { checkpointRef: ref1 },
        yield* ops.restoreCheckpoint({ cwd: repo, checkpointRef: ref1 }),
      );
      record(
        "restoreCheckpoint",
        { checkpointRef: refNames[2].ref },
        yield* ops.restoreCheckpoint({ cwd: repo, checkpointRef: refNames[2].ref }),
      );
      record("deleteCheckpointRefs", { checkpointRefs: [ref1] }, yield* ops.deleteCheckpointRefs({ cwd: repo, checkpointRefs: [ref1] }));
      record("hasCheckpointRef", { checkpointRef: ref1 }, yield* ops.hasCheckpointRef({ cwd: repo, checkpointRef: ref1 }));
      return { refNames, steps };
    }).pipe(Effect.provide(layer), Effect.scoped),
  );
  writeGolden("git/checkpoint_cases.json", {
    ...header([GIT_DRIVER_SOURCE, CHECKPOINT_SERVICE_SOURCE, "apps/server/src/checkpointing/CheckpointStore.ts"]),
    notes: [
      "refNames come from CheckpointService.checkpointRefForScopeOrdinal: refs/t3/orchestration-v2/checkpoints/<base64url(hex(sha256(scopeId))[0..32])>/ordinal/<n>.",
      "steps ran in order through the real GitVcsDriver.checkpoints on one temporary repository (<repo>), created as: git init -b main; a.txt='one\\ntwo\\n', b.txt='bee\\n', dir/c.txt='sea\\n'; git add -A; git commit -m init. Between the two captures: a.txt='one\\nTWO\\nthree\\n', b.txt deleted, new.txt='fresh\\n', dir/d.txt='dee\\n' (untracked).",
      "Every git process ran with pinnedDates in its environment, so commit ids are reproducible: a port that runs git with the same environment gets the same commits.",
      "after is the repository state after the step: HEAD, git status --porcelain=v1 --untracked-files=all, the refs under refs/t3 and every worktree file. ref describes the checkpoint a capture wrote (commit, tree, parents, message, files).",
    ],
    pinnedDates,
    initialHead,
    ...wire(output),
  });
  NodeFS.rmSync(repo, { recursive: true, force: true });
}
