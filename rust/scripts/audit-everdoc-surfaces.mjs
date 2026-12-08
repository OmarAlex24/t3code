#!/usr/bin/env node
// F3-11: honest everdoc surface auditor.
// Counts what the Rust port actually serves/reads/spawns against the everdoc snapshot, with
// file:line evidence for every counted item. Writes status/everdoc-audit.json (byte-stable).
//
// Approximations (documented per the ticket):
// - Non-test Rust code = each .rs file cut at the first line matching ^#[cfg(test)].
// - processesExercised: the spawn site's file has a test-region spawn of the same literal, or an
//   E2E script spawns the real binary by that quoted name.
// - A driver program counts as spawned when a `program` field is assigned the name (literal or
//   const) in a crate whose non-test code also calls Command::new(program).
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeOS from "node:os";
import * as NodeURL from "node:url";

const SCRIPT_DIR = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const RUST_ROOT = NodePath.resolve(SCRIPT_DIR, "..");
const BASELINE_PATH = NodePath.join(RUST_ROOT, "status/everdoc-baseline.json");
const OUTPUT_PATH = NodePath.join(RUST_ROOT, "status/everdoc-audit.json");
const SNAPSHOT_URL = "https://t3code.everdoc.dev/stable/snapshot.json";

const argv = process.argv.slice(2);
const snapshotFlag = argv.indexOf("--snapshot");
const snapshotPath =
  snapshotFlag >= 0 && argv[snapshotFlag + 1]
    ? NodePath.resolve(argv[snapshotFlag + 1])
    : NodePath.join(NodeOS.homedir(), ".cache/t3-everdoc/snapshot.json");

async function main() {
  let snapshot;
  if (NodeFS.existsSync(snapshotPath)) {
    snapshot = JSON.parse(NodeFS.readFileSync(snapshotPath, "utf8"));
  } else {
    console.log(`snapshot missing at ${snapshotPath}; downloading ${SNAPSHOT_URL}`);
    NodeFS.mkdirSync(NodePath.dirname(snapshotPath), { recursive: true });
    const response = await fetch(SNAPSHOT_URL, { signal: AbortSignal.timeout(60_000) });
    if (!response.ok) throw new Error(`snapshot download failed: ${response.status}`);
    const text = await response.text();
    NodeFS.writeFileSync(snapshotPath, text);
    snapshot = JSON.parse(text);
  }
  const baseline = JSON.parse(NodeFS.readFileSync(BASELINE_PATH, "utf8"));
  if (snapshot.contentHash !== baseline.contentHash) {
    console.error(
      `contentHash mismatch: snapshot=${snapshot.contentHash} baseline=${baseline.contentHash}`,
    );
    process.exit(1);
  }

  // --- file collection -------------------------------------------------------
  const rsFiles = [];
  const cratesDir = NodePath.join(RUST_ROOT, "crates");
  for (const crate of NodeFS.readdirSync(cratesDir).sort()) {
    const srcDir = NodePath.join(cratesDir, crate, "src");
    if (!NodeFS.existsSync(srcDir)) continue;
    const walk = (dir) => {
      for (const entry of NodeFS.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
        const full = NodePath.join(dir, entry.name);
        if (entry.isDirectory()) {
          if (entry.name === "tests") continue;
          walk(full);
        } else if (entry.name.endsWith(".rs") && entry.name !== "test_support.rs") {
          rsFiles.push(full);
        }
      }
    };
    walk(srcDir);
  }

  const rel = (p) => NodePath.relative(RUST_ROOT, p);
  /** Non-test code and the test region of a file, cut at the first ^#[cfg(test)] line. */
  const splitTest = (src) => {
    const match = /^#\[cfg\(test\)\]/m.exec(src);
    return match ? { code: src.slice(0, match.index), tests: src.slice(match.index) } : { code: src, tests: "" };
  };
  const lineOf = (src, index) => src.slice(0, index).split("\n").length;
  const files = new Map(); // rel path -> { code, tests, src }
  for (const file of rsFiles) {
    const src = NodeFS.readFileSync(file, "utf8");
    const parts = splitTest(src);
    files.set(rel(file), { ...parts, src });
  }
  const crateOf = (relPath) => relPath.split(NodePath.sep)[1];
  const filesOfCrate = (crate) => [...files].filter(([p]) => crateOf(p) === crate);

  // E2E scripts (the web-ui script may not exist yet: treat missing as empty).
  const e2eScripts = ["scripts/smoke-ts-client-vs-rust.ts", "scripts/smoke-web-ui-vs-rust.ts"];
  const e2e = e2eScripts
    .map((p) => {
      const full = NodePath.join(RUST_ROOT, p);
      return NodeFS.existsSync(full) ? { path: p, text: NodeFS.readFileSync(full, "utf8") } : { path: p, text: "" };
    })
    .filter((s) => s.text !== "");
  /** First evidence line across E2E scripts for a predicate; null when no script matches. */
  const e2eEvidence = (predicate) => {
    for (const script of e2e) {
      const lines = script.text.split("\n");
      for (let i = 0; i < lines.length; i += 1) {
        if (predicate(lines[i], i, lines, script.path)) return { file: script.path, line: i + 1 };
      }
    }
    return null;
  };

  const requestShape = /(httpRequest|postJson|fetch|WebSocket)\(|\brequest\(/;
  /**
   * HTTP evidence for `pattern`: a line that performs the request when one exists, otherwise the
   * first boundary-matching line of the case that makes it. Comments never count.
   */
  const httpEvidence = (pattern) => {
    const hits = [];
    for (const script of e2e) {
      const lines = script.text.split("\n");
      for (let i = 0; i < lines.length; i += 1) {
        if (!isComment(lines[i]) && pattern.test(lines[i])) {
          hits.push({ file: script.path, line: i + 1, invoked: requestShape.test(lines[i]) });
        }
      }
    }
    return hits.find((hit) => hit.invoked) ?? hits[0] ?? null;
  };

  const escapeLiteral = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  /** A comment line is never evidence: it describes a call instead of making one. */
  const isComment = (line) => /^\s*(\/\/|\*|\/\*)/.test(line);
  /**
   * The E2E lines that really invoke a method: the typed client's member call and the request
   * helpers of both smoke scripts pass the tag as their call argument. Bare names (record labels,
   * name allowlists, comments) are not invocations.
   */
  // The web E2E records each method it watched the real UI send: `for (const method of [...])`
  // whose body asserts `rpcTags.has(method)`. Names inside that array are observed invocations.
  const observedMethodLines = new Map(); // script path -> Set of 0-based line indexes
  for (const script of e2e) {
    const loop = /for \(const method of \[([^\]]*)\]\) \{\s*record\([^;]*rpcTags\.has\(method\)/g;
    const lines = new Set();
    for (const match of script.text.matchAll(loop)) {
      const first = script.text.slice(0, match.index + match[0].indexOf("[")).split("\n").length - 1;
      match[1].split("\n").forEach((_, offset) => lines.add(first + offset));
    }
    observedMethodLines.set(script.path, lines);
  }
  const rpcInvocation = (name) => {
    const escaped = escapeLiteral(name);
    return (line, index, _lines, path) =>
      !isComment(line) &&
      ((observedMethodLines.get(path)?.has(index) && line.includes(`"${name}"`)) ||
        new RegExp(`\\bclient\\[\\s*"${escaped}"\\s*\\]`).test(line) ||
        new RegExp(`\\b(?:request|[A-Za-z0-9_$]*(?:Call|Request|Rpc))\\([^)]*"${escaped}"`).test(line));
  };

  // --- const table (all crates, non-test code) --------------------------------
  const constValues = new Map();
  for (const [path, { code }] of files) {
    const re = /\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&str\s*=\s*"([^"]*)"/g;
    for (const match of code.matchAll(re)) {
      if (!constValues.has(match[1])) constValues.set(match[1], { value: match[2], file: path, line: lineOf(code, match.index) });
    }
  }
  const constIdentsWithValue = (value) =>
    [...constValues].filter(([, c]) => c.value === value).map(([name]) => name);

  // --- entities / flows ---------------------------------------------------------
  const entitiesOfKind = (kind) => snapshot.entities.filter((e) => e.kind === kind);
  const everdoc = {
    rpc: new Set(entitiesOfKind("rpc").map((e) => e.id)),
    httpRoutes: entitiesOfKind("http-route"),
    cliCommands: entitiesOfKind("cli-command"),
    mcpTools: entitiesOfKind("mcp-tool"),
    envVars: entitiesOfKind("env-var"),
    processes: entitiesOfKind("external-process"),
  };

  // --- rule 1: rpc ---------------------------------------------------------------
  const serverPrefix = `crates${NodePath.sep}t3-server${NodePath.sep}src${NodePath.sep}`;
  const serverFiles = [...files].filter(([p]) => p.startsWith(serverPrefix) && !p.slice(serverPrefix.length).includes(NodePath.sep));
  const rpcHelpers = ["typed_unary", "typed_stream", "unary", "stream"];
  const rpcServed = [];
  const helpersFound = new Set();
  for (const [path, { code }] of serverFiles) {
    const re = new RegExp(`\\b(${rpcHelpers.join("|")})\\s*\\(\\s*(?:\\n\\s*)?(?:"([^"]+)"|([A-Z][A-Z0-9_]*))`, "g");
    for (const match of code.matchAll(re)) {
      helpersFound.add(match[1]);
      const literal = match[2];
      let name = literal;
      let evidenceFile = path;
      let evidenceLine = lineOf(code, match.index);
      if (literal === undefined) {
        const constEntry = constValues.get(match[3]);
        if (!constEntry) continue;
        name = constEntry.value;
      }
      rpcServed.push({
        name,
        registration: `${evidenceFile}:${evidenceLine}`,
        helper: match[1],
        index: match.index,
      });
    }
    // Local registration macros (`unary!(router, ctx, "issues.list", list)`,
    // `method!(router, "sourceControl.star", |..| ..)`) expand to `typed_unary` with the literal.
    const macro = /\b(unary|stream|method)!\s*\(\s*[a-z_]+\s*,\s*(?:[a-z_]+\s*,\s*)?"([^"]+)"/g;
    for (const match of code.matchAll(macro)) {
      helpersFound.add(`${match[1]}!`);
      rpcServed.push({
        name: match[2],
        registration: `${path}:${lineOf(code, match.index)}`,
        helper: `${match[1]}!`,
        index: match.index,
      });
    }
  }
  const seenRpc = new Set();
  const rpcServedSorted = rpcServed
    .filter((r) => (seenRpc.has(r.name) ? false : seenRpc.add(r.name)))
    .sort((a, b) => a.name.localeCompare(b.name));
  /** The registration call's whole text, so a handler body can be judged. */
  const registrationBody = (code, index) => {
    const open = code.indexOf("(", index);
    if (open < 0) return code.slice(index);
    let depth = 0;
    for (let i = open; i < code.length; i += 1) {
      if (code[i] === "(") depth += 1;
      else if (code[i] === ")") {
        depth -= 1;
        if (depth === 0) return code.slice(index, i + 1);
      }
    }
    return code.slice(index);
  };
  /**
   * A handler that answers a constant and touches no store, reducer or provider is a stub: it
   * decodes its payload and does nothing, so its flows are not multi-step verifications.
   */
  const stubReason = (body) => {
    const constant = /Ok[^;]*Value::Null|json!\(\s*\{\s*\}\s*\)|\bdisabled_[a-z_]*\(\)/.test(body);
    const doesWork = /\.await|\.pool|dispatch_command|read_|write_|load_|commit_|events\(/.test(body);
    return constant && !doesWork ? "the registered handler only answers a constant (or reports its service disabled)" : null;
  };
  const stubRpcs = new Map(); // name -> reason
  for (const served of rpcServedSorted) {
    const code = files.get(served.registration.slice(0, served.registration.lastIndexOf(":"))).code;
    if (code === undefined) continue;
    const reason = stubReason(registrationBody(code, served.index));
    if (reason !== null) stubRpcs.set(served.name, reason);
  }
  const rpcVerified = [];
  const rpcServedNotVerified = [];
  for (const served of rpcServedSorted) {
    const evidence = e2eEvidence(rpcInvocation(served.name));
    if (evidence) rpcVerified.push({ name: served.name, registration: served.registration, e2e: `${evidence.file}:${evidence.line}` });
    else rpcServedNotVerified.push({ name: served.name, registration: served.registration });
  }

  // --- rule 2: http --------------------------------------------------------------
  const normalizePath = (p) => p.replace(/:[A-Za-z0-9_]+/g, ":param").replace(/\{[^}]+\}/g, ":param");
  /**
   * A TS wildcard route (`GET /api/assets/*`) parses its own tail; the Rust route names that tail
   * as params, so it matches only when nothing but params follows the shared prefix.
   */
  const routeMatches = (rustPath, everdocPath) => {
    const rust = normalizePath(rustPath);
    const doc = normalizePath(everdocPath);
    if (rust === doc) return true;
    if (!doc.endsWith("/*")) return false;
    const prefix = doc.slice(0, -1);
    return rust.startsWith(prefix) && rust.slice(prefix.length).split("/").every((segment) => segment === ":param");
  };
  /** A `format!` route path: `{CONST}` reads the const table, `{{param}}` is axum's `{param}`. */
  const formatRoutePath = (template) => {
    let resolved = true;
    const path = template.replace(/\{\{|\}\}|\{([A-Z][A-Z0-9_]*)\}/g, (token, ident) => {
      if (token === "{{") return "{";
      if (token === "}}") return "}";
      const constEntry = constValues.get(ident);
      if (!constEntry) resolved = false;
      return constEntry?.value ?? token;
    });
    return resolved ? path : undefined;
  };
  const httpRustRoutes = []; // { method, path, evidence }
  // The app merges the router modules of t3-rpc (`/oauth/token`, websocket tickets, `/ws`) and
  // t3-mcp (`/mcp`) into t3-server's, so their non-test routes count as served too.
  const routerFiles = [
    ...serverFiles,
    ...[...files].filter(([p]) => p === NodePath.join("crates", "t3-rpc", "src", "ws.rs") || p.startsWith(NodePath.join("crates", "t3-mcp", "src") + NodePath.sep)),
  ];
  for (const [path, { code }] of routerFiles) {
    const re = /\.route\(\s*(?:"([^"]+)"|([A-Z][A-Z0-9_]*)|&format!\(\s*"([^"]+)"\s*\))\s*,\s*(?:axum::routing::)?(get|post|put|delete|patch|head|options|link)\s*\(/g;
    for (const match of code.matchAll(re)) {
      let routePath = match[1];
      if (match[3] !== undefined) {
        routePath = formatRoutePath(match[3]);
        if (routePath === undefined) continue;
      } else if (routePath === undefined) {
        const constEntry = constValues.get(match[2]);
        if (!constEntry) continue;
        routePath = constEntry.value;
      }
      httpRustRoutes.push({ method: match[4].toUpperCase(), path: routePath, evidence: `${path}:${lineOf(code, match.index)}` });
    }
    const fallback = /\.fallback_service\s*\(/.exec(code);
    if (fallback) httpRustRoutes.push({ method: "GET", path: "*", wildcard: true, evidence: `${path}:${lineOf(code, fallback.index)}` });
  }
  const httpItems = [];
  const httpUnmatched = [];
  const matchedRustRoutes = new Set();
  const httpVerifiedEntityIds = new Set();
  for (const entity of [...everdoc.httpRoutes].sort((a, b) => a.id.localeCompare(b.id))) {
    // The id percent-encodes `:` in params (`%3Ause`); the name keeps the route as written.
    const space = entity.name.indexOf(" ");
    const method = entity.name.slice(0, space);
    const routePath = entity.name.slice(space + 1);
    const rust = httpRustRoutes.find((r) =>
      r.wildcard
        ? method === "GET" && (routePath === "*" || routePath === "/*")
        : r.method === method && routeMatches(r.path, routePath),
    );
    if (!rust) {
      httpUnmatched.push({ name: entity.name, id: entity.id });
      continue;
    }
    matchedRustRoutes.add(rust);
    let e2eEvidenceHit;
    if (rust.wildcard) {
      e2eEvidenceHit = e2eEvidence((line) => /httpRequest\("GET",[^\n]*\$\{baseUrl\([^)]*\)\}\/`/.test(line));
    } else {
      // Every route is boundary-checked, so `/api/auth/websocket-ticket` never matches a line
      // that only calls `/api/auth/websocket-ticket/rpc`.
      const routePattern = new RegExp(
        routePath
          .split(/(:[A-Za-z0-9_]+|\*)/)
          .map((part) =>
            part === "*" ? "[^\\s\"'`]+" : part.startsWith(":") ? "[A-Za-z0-9_.-]+" : escapeLiteral(part),
          )
          .join("") + "(?![A-Za-z0-9_/-])",
      );
      e2eEvidenceHit = httpEvidence(routePattern);
    }
    const item = { name: entity.name, id: entity.id, rust: rust.evidence };
    if (e2eEvidenceHit) {
      httpVerifiedEntityIds.add(entity.id);
      httpItems.push({ ...item, e2e: `${e2eEvidenceHit.file}:${e2eEvidenceHit.line}` });
    } else {
      httpItems.push({ ...item, servedNotVerified: true });
    }
  }
  httpItems.sort((a, b) => a.name.localeCompare(b.name));
  const httpVerified = httpItems.filter((i) => !i.servedNotVerified);
  const httpServedNotVerified = httpItems.filter((i) => i.servedNotVerified);
  const httpUnmatchedRust = httpRustRoutes
    .filter((r) => !matchedRustRoutes.has(r))
    .map((r) => ({ name: `${r.method} ${r.path}`, rust: r.evidence }));

  // --- rule 3: cli ----------------------------------------------------------------
  const cliCandidates = [
    "t3",
    "t3 serve",
    "t3 pair",
    "t3 auth session issue",
    "t3 auth pairing create",
    "t3 auth pairing list",
    "t3 auth pairing revoke",
  ];
  const argsPath = `crates${NodePath.sep}t3-cli${NodePath.sep}src${NodePath.sep}args.rs`;
  const argsCode = files.get(argsPath)?.code ?? "";
  const cliItems = [];
  const cliVerifiedEntityIds = new Set();
  for (const name of cliCandidates) {
    const entity = everdoc.cliCommands.find((e) => e.name === name);
    if (!entity) continue;
    const words = name.split(" ").slice(1);
    const parsed = files.has(argsPath) && words.every((word) => argsCode.includes(`"${word}"`));
    let e2eEvidenceHit = null;
    if (parsed) {
      if (words.length === 0) {
        // bare `t3`: the t3-cli binary spawned as the server with --t3-home and no subcommand.
        e2eEvidenceHit = e2eEvidence((line, index, lines) =>
          line.includes('"--t3-home", t3Home, "--port"') &&
          lines.slice(Math.max(0, index - 6), index + 7).some((l) => /cliBin|t3-cli/.test(l)),
        );
      } else {
        e2eEvidenceHit = e2eEvidence((line, index, lines) =>
          words.every((word) => line.includes(`"${word}"`)) &&
          lines.slice(Math.max(0, index - 6), index + 7).some((l) => /cliBin|cliJson|t3-cli/.test(l)),
        );
      }
    }
    const item = { name, id: entity.id, parsed, args: argsPath };
    if (parsed && e2eEvidenceHit) {
      cliVerifiedEntityIds.add(entity.id);
      cliItems.push({ ...item, verified: true, e2e: `${e2eEvidenceHit.file}:${e2eEvidenceHit.line}` });
    } else {
      cliItems.push({ ...item, verified: false });
    }
  }

  // --- rule 4: mcp ------------------------------------------------------------------
  const mcpFiles = [...files].filter(([p]) => p.startsWith(`crates${NodePath.sep}t3-mcp${NodePath.sep}src${NodePath.sep}`));
  const mcpRegistered = new Map(); // name -> evidence
  for (const [path, { code }] of mcpFiles) {
    for (const match of code.matchAll(/"name":\s*"([A-Za-z0-9_]+)"|"([A-Za-z0-9_]+)"\s*=>/g)) {
      const name = match[1] ?? match[2];
      if (everdoc.mcpTools.some((e) => e.name === name) && !mcpRegistered.has(name)) {
        mcpRegistered.set(name, `${path}:${lineOf(code, match.index)}`);
      }
    }
  }
  const mcpItems = [];
  const mcpVerifiedEntityIds = new Set();
  for (const entity of [...everdoc.mcpTools].sort((a, b) => a.name.localeCompare(b.name))) {
    const registration = mcpRegistered.get(entity.name);
    if (!registration) continue;
    const e2eEvidenceHit = e2eEvidence((line) => line.includes(`"${entity.name}"`));
    if (e2eEvidenceHit) {
      mcpVerifiedEntityIds.add(entity.id);
      mcpItems.push({ name: entity.name, id: entity.id, registration, e2e: `${e2eEvidenceHit.file}:${e2eEvidenceHit.line}` });
    } else {
      mcpItems.push({ name: entity.name, id: entity.id, registration, servedNotVerified: true });
    }
  }

  // --- rule 5: env -------------------------------------------------------------------
  const envPorted = [];
  const envPassedToChildren = new Map();
  for (const [path, { code }] of files) {
    for (const match of code.matchAll(/\.env\(\s*"([^"]+)"\s*,/g)) {
      if (!envPassedToChildren.has(match[1])) {
        envPassedToChildren.set(match[1], `${path}:${lineOf(code, match.index)}`);
      }
    }
  }
  for (const entity of [...everdoc.envVars].sort((a, b) => a.name.localeCompare(b.name))) {
    const name = entity.name;
    const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    let evidence = null;
    for (const [path, { code }] of files) {
      const direct = new RegExp(`\\benv::var(?:_os)?\\(\\s*"${escaped}"\\s*\\)`).exec(code);
      if (direct) {
        evidence = `${path}:${lineOf(code, direct.index)}`;
        break;
      }
      for (const ident of constIdentsWithValue(name)) {
        const viaConst = new RegExp(`\\benv::var(?:_os)?\\(\\s*${ident}\\s*\\)`).exec(code);
        if (viaConst) {
          evidence = `${path}:${lineOf(code, viaConst.index)}`;
          break;
        }
      }
      if (evidence) break;
    }
    if (evidence) envPorted.push({ name, evidence });
  }

  // --- rule 6: processes ---------------------------------------------------------------
  const spawnLiteral = (name) => new RegExp(`\\b(?:Command|CommandBuilder)::new\\(\\s*"${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"\\s*\\)`);
  const processItems = [];
  const processExercised = [];
  const cratesWithProgramSpawn = new Set();
  for (const [path, { code }] of files) {
    if (/\bCommand::new\(program\)/.test(code)) cratesWithProgramSpawn.add(crateOf(path));
  }
  for (const entity of [...everdoc.processes].sort((a, b) => a.name.localeCompare(b.name))) {
    const name = entity.name;
    let evidence = null;
    for (const [path, { code }] of files) {
      const direct = spawnLiteral(name).exec(code);
      if (direct) {
        evidence = `${path}:${lineOf(code, direct.index)}`;
        break;
      }
      for (const ident of constIdentsWithValue(name)) {
        const viaConst = new RegExp(`\\b(?:Command|CommandBuilder)::new\\(\\s*${ident}\\s*\\)`).exec(code);
        if (viaConst) {
          evidence = `${path}:${lineOf(code, viaConst.index)}`;
          break;
        }
      }
      if (evidence) break;
      if (cratesWithProgramSpawn.has(crateOf(path))) {
        const programField = new RegExp(`\\bprogram\\s*:\\s*(?:"${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"\\.to_owned\\(\\)|[A-Z][A-Z0-9_]*\\.to_owned\\(\\))`).exec(code);
        if (programField) {
          const viaConstProgram = constIdentsWithValue(name).some((ident) =>
            new RegExp(`program\\s*:\\s*${ident}\\.to_owned\\(\\)`).test(programField[0]),
          );
          if (programField[0].includes(`"${name}"`) || viaConstProgram) {
            evidence = `${path}:${lineOf(code, programField.index)}`;
            break;
          }
        }
      }
      if (evidence) break;
    }
    if (!evidence) continue;
    const item = { name, evidence };
    processItems.push(item);
    // exercised: a test region spawns the real binary, or an E2E script spawns it by quoted name.
    let exercisedEvidence = null;
    for (const [path, { tests }] of files) {
      const inTests = spawnLiteral(name).exec(tests);
      if (inTests) {
        const absolute = files.get(path).src.slice(0, files.get(path).src.indexOf(tests)).split("\n").length;
        exercisedEvidence = `${path}:${absolute + lineOf(tests, inTests.index) - 1}`;
        break;
      }
    }
    if (!exercisedEvidence) {
      exercisedEvidence = e2eEvidence((line) => new RegExp(`(?:execFileSync|spawnSync|spawn|execFile)\\([^)]*"${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"`).test(line));
    }
    if (exercisedEvidence) processExercised.push({ name, evidence: exercisedEvidence });
  }

  // --- rule 7: flows ---------------------------------------------------------------------
  const verifiedEntityIds = new Set();
  for (const verified of rpcVerified) {
    const id = `rpc:${verified.name}`;
    if (everdoc.rpc.has(id)) verifiedEntityIds.add(id);
  }
  for (const id of httpVerifiedEntityIds) verifiedEntityIds.add(id);
  for (const id of cliVerifiedEntityIds) verifiedEntityIds.add(id);
  for (const id of mcpVerifiedEntityIds) verifiedEntityIds.add(id);
  // A stub handler does no work, so the flow it triggers is not a verified multi-step flow.
  const excluded = [];
  const flowTriggerName = (entity) => entity.slice(entity.indexOf(":") + 1);
  const stubFlow = (flow) => {
    const name = flowTriggerName(flow.trigger.entity);
    return stubRpcs.get(name) ?? null;
  };
  for (const flow of snapshot.flows) {
    if (flow.trigger.kind === "ipc-channel") continue;
    const reason = stubFlow(flow);
    if (reason !== null) {
      excluded.push({ surface: "flow", name: flow.id, reason: `triggered by ${flowTriggerName(flow.trigger.entity)}: ${reason}` });
    }
  }
  const portedFlows = snapshot.flows
    .filter(
      (flow) =>
        flow.trigger.kind !== "ipc-channel" &&
        verifiedEntityIds.has(flow.trigger.entity) &&
        stubFlow(flow) === null,
    )
    .sort((a, b) => a.id.localeCompare(b.id));
  const flowsByTriggerKind = {};
  for (const flow of portedFlows) {
    flowsByTriggerKind[flow.trigger.kind] = (flowsByTriggerKind[flow.trigger.kind] ?? 0) + 1;
  }

  // --- flows overlap their trigger surfaces ----------------------------------------------
  // A flow counts as ported only through its trigger, which rpc/http/cli/mcp already count, so the
  // site shows flows beside the total and never adds them to it.
  const flowEntities = (flow) => [...new Set((flow.steps ?? []).map((step) => step.entity).filter(Boolean))];
  const multiEntityFlows = portedFlows.filter((flow) => flowEntities(flow).length > 1).length;
  for (const [name, reason] of stubRpcs) {
    if (rpcVerified.some((r) => r.name === name)) {
      excluded.push({ surface: "rpc", name, reason: `${reason}; served and called, but its flows do not count` });
    }
  }
  const excludedSorted = [...excluded].sort(
    (a, b) => a.surface.localeCompare(b.surface) || a.name.localeCompare(b.name),
  );

  // --- sanity checks (fail loudly rather than report a false audit) -----------------------
  const assert = (condition, message) => {
    if (!condition) {
      console.error(`sanity failure: ${message}`);
      process.exit(1);
    }
  };
  assert(processItems.some((p) => p.name === "git"), "git must be a ported process");
  assert(rpcVerified.some((r) => r.name === "server.getConfig"), "server.getConfig must be rpc verified");
  assert(rpcVerified.some((r) => r.name === "orchestration.dispatchCommand"), "orchestration.dispatchCommand must be rpc verified");
  assert(cliItems.some((c) => c.name === "t3 auth pairing create" && c.verified), "t3 auth pairing create must be cli verified");
  assert(portedFlows.length > 0, "flows ported must be > 0");
  assert(
    portedFlows.every((flow) => verifiedEntityIds.has(flow.trigger.entity)),
    "every counted flow trigger must be in a verified set",
  );

  // --- output -----------------------------------------------------------------------------
  const sortByName = (list) => [...list].sort((a, b) => String(a.name).localeCompare(String(b.name)));
  const audit = {
    generatedBy: "rust/scripts/audit-everdoc-surfaces.mjs",
    baselineContentHash: baseline.contentHash,
    rules: [
      "rpc served: method registered via RpcRouter helper (or a local unary!/stream!/method! registration macro that expands to one) in non-test crates/t3-server/src/*.rs; verified: quoted in an E2E script",
      "http verified: axum .route( in the non-test routers the app merges (t3-server, t3-rpc ws.rs, t3-mcp) matched to everdoc http-route by method+path AND path in an E2E script; /{*path} fallback matches GET * or GET /*",
      "cli verified: everdoc t3* command whose subcommand words are quoted literals in t3-cli/src/args.rs AND invoked by an E2E script through the t3-cli binary",
      "mcp verified: everdoc mcp-tool name registered in non-test crates/t3-mcp/src/*.rs AND called in an E2E script",
      "env ported: everdoc env-var name read via env::var/var_os (literal or const) in non-test Rust code; .env(\"NAME\", ..) passes to children and is not counted",
      "processes ported: everdoc external-process name passed to Command::new/CommandBuilder::new (literal, const, or driver program field in a crate that spawns Command::new(program)); exercised is informational",
      "flows ported: trigger.entity in the verified rpc/http/cli/mcp sets; ipc-channel flows never count; a flow whose trigger is a stub handler (one that answers a constant and touches no store) is excluded",
      "rpc verified evidence: an E2E line that invokes the method (a client member call or a request helper's tag argument), never a comment, record label or name allowlist",
      "http verified evidence: one boundary-checked regex per route, so /a/b never matches a line that only calls /a/b/c",
      "flows overlap: a ported flow is verified only through its trigger, which rpc/http/cli/mcp already count, so flows are reported beside the parity total and never added to it",
      "approximation: non-test code is each .rs file cut at the first ^#[cfg(test)] line",
    ],
    rpc: {
      total: everdoc.rpc.size,
      helpers: [...helpersFound].sort(),
      served: sortByName(rpcServedSorted),
      verified: sortByName(rpcVerified),
      servedNotVerified: sortByName(rpcServedNotVerified),
    },
    http: {
      total: everdoc.httpRoutes.length,
      served: sortByName(httpItems),
      verified: sortByName(httpVerified),
      servedNotVerified: sortByName(httpServedNotVerified),
      unmatchedEverdocRoutes: sortByName(httpUnmatched),
      unmatchedRustRoutes: sortByName(httpUnmatchedRust),
    },
    cli: { total: everdoc.cliCommands.length, verified: cliItems.filter((c) => c.verified).length, items: cliItems },
    mcp: { total: everdoc.mcpTools.length, registered: mcpItems.length, verified: mcpItems.filter((m) => !m.servedNotVerified).length, items: mcpItems },
    env: {
      total: everdoc.envVars.length,
      ported: envPorted.length,
      items: sortByName(envPorted),
      envPassedToChildren: [...envPassedToChildren].sort((a, b) => a[0].localeCompare(b[0])).map(([name, evidence]) => ({ name, evidence })),
    },
    processes: { total: everdoc.processes.length, ported: processItems.length, items: processItems, exercised: processExercised },
    flows: {
      total: snapshot.flows.length,
      ported: portedFlows.length,
      byTriggerKind: flowsByTriggerKind,
      multiEntity: multiEntityFlows,
      overlapsTriggerSurfaces: true,
      items: portedFlows.map((flow) => flow.id),
    },
    stubRpcs: sortByName([...stubRpcs].map(([name, reason]) => ({ name, reason }))),
    excluded: excludedSorted,
  };

  const table = [
    ["surface", "everdoc", "rust"],
    ["rpc", everdoc.rpc.size, `served ${rpcServedSorted.length}, verified ${rpcVerified.length}`],
    ["http", everdoc.httpRoutes.length, `matched ${httpItems.length}, verified ${httpVerified.length}`],
    ["cli", everdoc.cliCommands.length, `verified ${cliItems.filter((c) => c.verified).length}/${cliCandidates.length} candidates`],
    ["mcp", everdoc.mcpTools.length, `registered ${mcpItems.length}, verified ${mcpItems.filter((m) => !m.servedNotVerified).length}`],
    ["env", everdoc.envVars.length, `ported ${envPorted.length}`],
    ["processes", everdoc.processes.length, `ported ${processItems.length}, exercised ${processExercised.length}`],
    ["flows", snapshot.flows.length, `ported ${portedFlows.length}`],
  ];
  for (const row of table) console.log(row.join("\t"));
  console.log(`rpc helpers matched: ${[...helpersFound].sort().join(", ")}`);

  NodeFS.writeFileSync(OUTPUT_PATH, `${JSON.stringify(audit, null, 2)}\n`);
  console.log(`wrote ${rel(OUTPUT_PATH)}`);
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(1);
});