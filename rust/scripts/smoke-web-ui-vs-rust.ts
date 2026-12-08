// F3-11 real-browser E2E: the production `apps/web` bundle, served by the Rust `t3-cli`
// (`--web-dist`), driven in headless Chromium through pairing, the shell subscription, a devReplay
// turn and the terminal drawer. Zero mocks: the browser talks only to the Rust server.
// Run from the repo root with Node 24 after `vp build` in apps/web and a `cargo build`:
//   node rust/scripts/smoke-web-ui-vs-rust.ts [--cli-bin <t3-cli>] [--web-dist <dir>] [--shots <dir>]
// Screenshots go to --shots (default /tmp/wave3c-web-e2e); never commit them.
// Exit 0 when every check passes, 1 otherwise.
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const serverRequire = NodeModule.createRequire(NodePath.join(ROOT, "apps/server/package.json"));
const webRequire = NodeModule.createRequire(NodePath.join(ROOT, "apps/web/package.json"));
const fromServer = (spec: string) =>
  import(NodeURL.pathToFileURL(serverRequire.resolve(spec)).href);
const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);

const args = process.argv.slice(2);
const flag = (name: string) => {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : undefined;
};
const cliBin =
  flag("--cli-bin") ??
  NodePath.join(process.env.CARGO_TARGET_DIR ?? NodePath.join(ROOT, "rust", "target"), "debug", "t3-cli");
const webDist = flag("--web-dist") ?? NodePath.join(ROOT, "apps/web/dist");
const shots = flag("--shots") ?? "/tmp/wave3c-web-e2e";
const headed = args.includes("--headed");

let failed = false;
const record = (name: string, ok: boolean, detail: string) => {
  console.log(`${ok ? "ok" : "FAIL"} ${name} — ${detail}`);
  if (!ok) failed = true;
};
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

const Effect = await fromServer("effect/Effect");
const Layer = await fromServer("effect/Layer");
const Schema = await fromServer("effect/Schema");
const Schedule = await fromServer("effect/Schedule");
const RpcClient = await fromServer("effect/rpc/RpcClient");
const RpcSerialization = await fromServer("effect/rpc/RpcSerialization");
const Socket = await fromServer("effect/socket/Socket");
const Redacted = await fromServer("effect/Redacted");
const rpcContracts = await repoModule("packages/contracts/src/rpc.ts");
const authContracts = await repoModule("packages/contracts/src/auth.ts");
const playwright = await import(NodeURL.pathToFileURL(webRequire.resolve("playwright")).href);
const chromium = playwright.chromium ?? playwright.default.chromium;

for (const [label, path] of [["t3-cli", cliBin], ["apps/web dist", NodePath.join(webDist, "index.html")]]) {
  if (!NodeFS.existsSync(path)) {
    console.log(`FAIL setup — ${label} not found at ${path}`);
    process.exit(1);
  }
}
NodeFS.mkdirSync(shots, { recursive: true });

const t3Home = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-web-e2e-home-"));
const workspace = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-web-e2e-project-"));
// A real favicon, so the sidebar's project-favicon asset request has an image to serve.
const FAVICON_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);
NodeFS.writeFileSync(NodePath.join(workspace, "favicon.png"), FAVICON_PNG);
NodeFS.writeFileSync(NodePath.join(workspace, "README.md"), "# web e2e project\n");
const userData = NodePath.join(t3Home, "userdata");
NodeFS.mkdirSync(userData, { recursive: true });
// The same `Replay (dev)` seed TS dev servers use: the real TS dev-replay ACP agent.
NodeFS.writeFileSync(
  NodePath.join(userData, "settings.json"),
  `${JSON.stringify({
    providerInstances: {
      devReplay: {
        displayName: "Replay (dev)",
        driver: "acpRegistry",
        config: {
          source: "local",
          commandPath: process.execPath,
          commandArgs: [NodePath.join(ROOT, "apps/server/scripts/dev-replay-agent.ts")],
        },
      },
    },
  })}\n`,
);

const port = await freePort();
const origin = `http://127.0.0.1:${port}`;
const server = NodeChildProcess.spawn(
  cliBin,
  ["--t3-home", t3Home, "--port", String(port), "--web-dist", webDist],
  { stdio: ["ignore", "pipe", "pipe"] },
);
const serverLog: string[] = [];
server.stdout?.on("data", (chunk) => serverLog.push(String(chunk)));
server.stderr?.on("data", (chunk) => serverLog.push(String(chunk)));
const cleanup = () => {
  if (server.exitCode === null) server.kill("SIGTERM");
};
process.on("exit", cleanup);

const waitListening = async () => {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (server.exitCode !== null) throw new Error(`t3-cli exited (${server.exitCode}): ${serverLog.join("")}`);
    try {
      if ((await fetch(`${origin}/.well-known/t3/environment`)).ok) return;
    } catch {
      // Not listening yet.
    }
    await sleep(100);
  }
  throw new Error("t3-cli did not listen within 60s");
};
await waitListening();

const cli = (...cliArgs: string[]) =>
  NodeChildProcess.execFileSync(cliBin, cliArgs, { encoding: "utf8" });

// Seed one project over the real TS RpcClient: the UI adds projects through a native folder picker.
const bearer = cli("auth", "session", "issue", "--t3-home", t3Home, "--token-only").trim();
const ticketResponse = await fetch(`${origin}/api/auth/websocket-ticket/rpc`, {
  method: "POST",
  headers: { authorization: `Bearer ${bearer}` },
});
const ticket = Schema.decodeUnknownSync(Schema.toCodecJson(authContracts.AuthWebSocketTicketResult))(
  await ticketResponse.json(),
).ticket;
const PROJECT_ID = "project-web-e2e";
const PROJECT_TITLE = "Rust web e2e";
await Effect.runPromise(
  Effect.gen(function* () {
    const client = yield* RpcClient.make(rpcContracts.WsRpcGroup, { disableTracing: true });
    yield* client["projects.mutate"]({
      type: "project.create",
      commandId: "cmd:web-e2e:project",
      projectId: PROJECT_ID,
      title: PROJECT_TITLE,
      workspaceRoot: workspace,
    });
  }).pipe(
    Effect.provide(
      Layer.effect(
        RpcClient.Protocol,
        RpcClient.makeProtocolSocket({ retryTransientErrors: false, retryPolicy: Schedule.recurs(0) }),
      ).pipe(
        Layer.provide(
          Layer.mergeAll(
            Socket.layerWebSocket(
              `ws://127.0.0.1:${port}/ws?orchestrationProtocol=2&wsTicket=${encodeURIComponent(Redacted.value(ticket))}`,
            ).pipe(
              Layer.provide(
                Layer.succeed(Socket.WebSocketConstructor, (url: string, protocols?: string | string[]) =>
                  new WebSocket(url, protocols),
                ),
              ),
            ),
            RpcSerialization.layerJson,
          ),
        ),
      ),
    ),
    Effect.scoped,
  ),
);
record("seed project over projects.mutate", true, `${PROJECT_TITLE} at ${workspace}`);

const pairOutput = cli("pair", "--t3-home", t3Home, "--base-url", origin);
const pairingUrl = /Pair(?:ing)? URL: (\S+)/.exec(pairOutput)?.[1] ?? "";
record("t3-cli pair prints a Pairing URL", pairingUrl.startsWith(origin), pairingUrl.replace(/token=[^&]+/, "token=<redacted>"));

// ---------------------------------------------------------------------------------------------
// The real web app in Chromium.
const browser = await chromium.launch({ executablePath: "/usr/bin/google-chrome", headless: !headed });
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
const pageErrors: string[] = [];
const consoleErrors: string[] = [];
const rpcFailures: string[] = [];
const rpcTags = new Set<string>();
let wsOpened = 0;
let terminalWrites = 0;
let terminalOutput = "";
let terminalPrompted = false;
// Request id -> method, with the asset resource kind when the payload names one.
const sentRequests = new Map<string, string>();
// Requests the UI cancelled itself (a closed subscription): their `Interrupt` exit is the answer.
const clientInterrupts = new Set<string>();
const httpFailures: string[] = [];
page.on("pageerror", (error: Error) => pageErrors.push(error.message));
const assetResponses: { url: string; status: number; type: string }[] = [];
page.on("response", (response: any) => {
  if (response.status() >= 400) httpFailures.push(`${response.status()} ${response.request().method()} ${response.url()}`);
  if (response.url().includes("/api/assets/")) {
    assetResponses.push({ url: response.url(), status: response.status(), type: response.headers()["content-type"] ?? "" });
  }
});
page.on("console", (message: any) => {
  if (message.type() === "error") consoleErrors.push(message.text());
});
page.on("websocket", (ws: any) => {
  if (!ws.url().includes("/ws")) return;
  wsOpened += 1;
  const inspect = (payload: string | Buffer, direction: "sent" | "received") => {
    const text = typeof payload === "string" ? payload : payload.toString("utf8");
    for (const line of text.split("\n")) {
      if (!line.startsWith("{") && !line.startsWith("[")) continue;
      let parsed: any;
      try {
        parsed = JSON.parse(line);
      } catch {
        rpcFailures.push(`unparseable ${direction} frame: ${line.slice(0, 160)}`);
        continue;
      }
      for (const message of Array.isArray(parsed) ? parsed : [parsed]) {
        if (direction === "sent" && message?._tag === "Request") {
          rpcTags.add(message.tag);
          const resourceKind = message.payload?.resource?._tag;
          sentRequests.set(String(message.id), resourceKind ? `${message.tag}(${resourceKind})` : message.tag);
          if (message.tag === "terminal.write") terminalWrites += 1;
        }
        if (direction === "sent" && message?._tag === "Interrupt") clientInterrupts.add(String(message.requestId));
        if (direction === "received" && line.includes("RUST_TERM_42")) terminalOutput = line;
        if (direction === "received" && line.includes("t3-web-e2e-project") && line.includes("$")) terminalPrompted = true;
        if (direction === "received" && message?._tag === "Exit" && message.exit?._tag === "Failure") {
          const answersClientInterrupt =
            clientInterrupts.has(String(message.requestId)) &&
            (message.exit.cause ?? []).every((cause: any) => cause?._tag === "Interrupt");
          if (!answersClientInterrupt) rpcFailures.push(JSON.stringify(message).slice(0, 1500));
        }
        if (direction === "received" && message?._tag === "Defect") {
          rpcFailures.push(JSON.stringify(message).slice(0, 1500));
        }
      }
    }
  };
  ws.on("framesent", (frame: any) => inspect(frame.payload, "sent"));
  ws.on("framereceived", (frame: any) => inspect(frame.payload, "received"));
});
const shot = async (name: string) => {
  const path = NodePath.join(shots, `${name}.png`);
  await page.screenshot({ path });
  return path;
};

try {
  // Pairing: the one-time token in the URL fragment becomes an HttpOnly session cookie.
  await page.goto(pairingUrl);
  await page.getByText(PROJECT_TITLE).first().waitFor({ timeout: 30_000 });
  const cookies = await context.cookies();
  const sessionCookie = cookies.find((cookie: any) => cookie.name.startsWith("t3_session_"));
  record(
    "browser pairing sets the HttpOnly session cookie and opens /ws",
    sessionCookie?.httpOnly === true && wsOpened > 0 && !page.url().includes("token="),
    `cookie=${sessionCookie?.name} httpOnly=${sessionCookie?.httpOnly} sockets=${wsOpened} url=${page.url()}`,
  );
  record(
    "the shell renders the seeded project (orchestration.subscribeShell)",
    rpcTags.has("orchestration.subscribeShell") && (await page.getByText(PROJECT_TITLE).count()) > 0,
    `rpc methods called: ${[...rpcTags].length}`,
  );
  console.log(`screenshot ${await shot("01-shell")}`);

  // A devReplay turn sent from the real React composer.
  const composer = page.getByRole("textbox").first();
  await composer.waitFor({ timeout: 20_000 });
  await page.getByText("Showcase").first().waitFor({ timeout: 20_000 });
  await composer.click();
  await composer.fill("Add a clamp helper next to sum");
  await page.keyboard.press("Enter");
  const reply = page.getByText("I added", { exact: false }).first();
  await reply.waitFor({ timeout: 90_000 });
  await sleep(1500);
  record(
    "a devReplay turn sent from the composer renders the assistant reply",
    (await page.getByText("Add a clamp helper next to sum").count()) > 0 && (await reply.isVisible()),
    `thread url ${page.url().replace(origin, "")}`,
  );
  console.log(`screenshot ${await shot("02-turn")}`);

  // The terminal drawer (mod+j toggles it) runs a real PTY on the Rust server.
  await page.keyboard.press("Control+j");
  const drawer = page.locator("[data-thread-terminal-drawer]").first();
  await drawer.waitFor({ timeout: 20_000 });
  const until = async (ready: () => boolean, label: string) => {
    const deadline = Date.now() + 20_000;
    while (!ready()) {
      if (Date.now() > deadline) throw new Error(`timed out waiting for ${label}`);
      await sleep(100);
    }
  };
  // The renderer may paint to a canvas, so the PTY stream on /ws is the source of truth.
  await until(() => terminalPrompted, "the shell prompt over /ws");
  await drawer.locator("[data-workspace-focus-default]").first().focus();
  // `$((40+2))` keeps the expected text out of the echoed input: only the shell's output has it.
  await page.keyboard.type("echo RUST_TERM_$((40+2))");
  await page.keyboard.press("Enter");
  await until(() => terminalOutput.length > 0, "RUST_TERM_42 over /ws");
  await sleep(500);
  record(
    "the terminal drawer runs a shell on the Rust server",
    rpcTags.has("terminal.open") && terminalWrites > 0 && terminalOutput.length > 0,
    `terminal.write frames=${terminalWrites}; RUST_TERM_42 came back over /ws; methods: ${[...rpcTags].filter((tag) => tag.startsWith("terminal.")).join(", ")}`,
  );
  console.log(`screenshot ${await shot("03-terminal")}`);

  // The methods this E2E proves through the UI: each was called and none failed.
  const failedTags = new Set(
    rpcFailures.map((failure) => /RPC method (\S+) is not served/.exec(failure)?.[1]).filter(Boolean),
  );
  for (const method of [
    "subscribeServerLifecycle",
    "subscribeDeviceState",
    "server.reportClientActivity",
    "orchestration.launchThread",
    "orchestration.subscribeThread",
    "orchestration.subscribeShell",
    "subscribeServerConfig",
    "terminal.open",
    "terminal.attach",
    "terminal.write",
    "terminal.resize",
    "scheduledTasks.subscribe",
    "server.getProviderRuntimeModeLimits",
    "subscribeAuthAccess",
    "subscribeDiscoveredLocalServers",
    "subscribeProjectClones",
    "subscribeTerminalMetadata",
    "subscribeVcsStatus",
  ]) {
    record(`the UI drives ${method}`, rpcTags.has(method) && !failedTags.has(method), method);
  }

  // Hygiene: no page errors, no unparseable frames, and no RPC failure other than methods this
  // port does not serve yet (listed, so the gap stays visible).
  const unserved = new Set<string>();
  // A method served for some inputs answers the rest with "<method> serves only … on this server
  // yet" (assets.createUrl serves attachment resources); listed with the input the UI sent.
  const unservedInputs = new Set<string>();
  const otherFailures = rpcFailures.filter((failure) => {
    const method = /RPC method (\S+) is not served by this server yet/.exec(failure)?.[1];
    if (method !== undefined) {
      unserved.add(method);
      return false;
    }
    const partial = /"message":"(\S+) serves only [^"]+ on this server yet\."/.exec(failure)?.[1];
    if (partial !== undefined) {
      const requestId = /"requestId":"?(\d+)/.exec(failure)?.[1] ?? "";
      unservedInputs.add(sentRequests.get(requestId) ?? partial);
      return false;
    }
    return true;
  });
  const faviconResponses = assetResponses.filter((response) => /-favicon\.png(?:$|\?)/.test(response.url));
  record(
    "the sidebar loads the project favicon over assets.createUrl",
    faviconResponses.some((response) => response.status === 200 && response.type === "image/png") &&
      ![...unservedInputs].some((input) => input.includes("project-favicon")),
    `${faviconResponses.map((response) => `${response.status} ${response.type}`).join(", ") || "no favicon request"}; unserved inputs: ${[...unservedInputs].join(", ") || "none"}`,
  );
  record("no uncaught page errors", pageErrors.length === 0, pageErrors.join(" | ") || "0 page errors");
  record(
    "no broken RPC frames (every failure is an unserved method or input)",
    otherFailures.length === 0,
    otherFailures.length === 0 ? `${rpcTags.size} methods called` : otherFailures.join(" | "),
  );
  console.log(`info: methods the UI called: ${[...rpcTags].sort().join(", ")}`);
  console.log(`info: unserved methods the UI tolerates: ${[...unserved].sort().join(", ") || "none"}`);
  console.log(`info: unserved inputs the UI tolerates: ${[...unservedInputs].sort().join(", ") || "none"}`);
  console.log(`info: HTTP failures: ${[...new Set(httpFailures.map((line) => line.replace(/:[0-9]+\//, ":<port>/").replace(/threads\/[^/]+/, "threads/<id>")))].join(", ") || "none"}`);
  console.log(`info: console errors: ${consoleErrors.length}`);
} catch (cause) {
  record("web UI flow", false, cause instanceof Error ? cause.message.split("\n")[0]! : String(cause));
  console.log(`failure screenshot ${await shot("99-failure").catch(() => "none")}`);
  console.log(JSON.stringify({ httpFailures, pageErrors, rpcFailures, tags: [...rpcTags] }, null, 1));
  console.log(serverLog.join("").split("\n").filter((line) => /WARN|ERROR|error/.test(line)).slice(-20).join("\n"));
} finally {
  await browser.close();
  cleanup();
}
process.exit(failed ? 1 : 0);
