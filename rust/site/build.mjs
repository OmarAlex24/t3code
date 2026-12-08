#!/usr/bin/env node
// Builds rust/site/dist/ for static hosting. Pure Node 24, no npm packages.
//
//   node rust/site/build.mjs                 # uses rust/status/progress.json, else data/progress.initial.json
//   node rust/site/build.mjs --source <file> # build from any progress JSON (testing)
import * as NodeFS from "node:fs";
import * as NodeFSP from "node:fs/promises";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";
import * as NodeVM from "node:vm";

const { copyFile, mkdir, readFile, rm, writeFile } = NodeFSP;
const { dirname, join, relative, resolve } = NodePath;

const SITE = dirname(NodeURL.fileURLToPath(import.meta.url));
const REPO = resolve(SITE, "../..");
const SRC = join(SITE, "src");
const DIST = join(SITE, "dist");
const DOMAIN = "t3-rust.omaralex.dev";
const CANONICAL = `https://${DOMAIN}/`;
const DESCRIPTION =
  "Unofficial, public progress of the T3 Code port from TypeScript to Rust: total parity measured unit by unit against t3code, the plan, and the three-model pipeline writing it.";

const { values: args } = NodeUtil.parseArgs({ options: { source: { type: "string" } } });

function pickSource() {
  if (args.source) return resolve(process.cwd(), args.source);
  const live = resolve(SITE, "../status/progress.json");
  return NodeFS.existsSync(live) ? live : join(SITE, "data/progress.initial.json");
}

const sourcePath = pickSource();
let raw;
try {
  raw = JSON.parse(await readFile(sourcePath, "utf8"));
} catch (error) {
  // A corrupt status file must fail the build rather than publish stale numbers.
  console.error(`build: cannot read ${sourcePath}: ${error.message}`);
  process.exit(1);
}

// Optional: the upstream drift panel renders an empty state until the drift workflow writes it.
const driftPath = resolve(SITE, "../status/upstream-drift.json");
let drift = null;
if (NodeFS.existsSync(driftPath)) {
  try {
    drift = JSON.parse(await readFile(driftPath, "utf8"));
  } catch (error) {
    console.warn(`build: ignoring unreadable ${relative(REPO, driftPath)}: ${error.message}`);
  }
}

const [modelSrc, renderSrc, appSrc, template] = await Promise.all(
  ["model.js", "render.js", "app.js", "index.html"].map((f) => readFile(join(SRC, f), "utf8")),
);

const sandbox = NodeVM.createContext({});
NodeVM.runInContext(modelSrc, sandbox, { filename: "model.js" });
NodeVM.runInContext(renderSrc, sandbox, { filename: "render.js" });
const { T3RustModel, T3RustRender } = sandbox;

const model = T3RustModel.normalize(raw);
const sourceLabel = relative(REPO, sourcePath).split("\\").join("/");
const regions = T3RustRender.regions(model, T3RustRender.initialState(model), {
  sourcePath: sourceLabel,
});

// "<" is escaped so "</script>" inside a string can never close the data block.
const embedded = JSON.stringify(raw)
  .replace(/</g, "\\u003c")
  .replace(/\u2028/g, "\\u2028")
  .replace(/\u2029/g, "\\u2029");
const esc = T3RustRender.esc;

const html = template.replace(/\{\{([A-Za-z_-]+)\}\}/g, (match, key) => {
  switch (key) {
    case "DATA":
      return embedded;
    case "CANONICAL":
      return esc(CANONICAL);
    case "DESCRIPTION":
      return esc(DESCRIPTION);
    case "SOURCE_PATH":
      return esc(sourceLabel);
    case "DRIFT":
      return T3RustRender.drift(drift);
    default:
      if (key in regions) return regions[key];
      throw new Error(`build: unknown template token ${match}`);
  }
});

await rm(DIST, { recursive: true, force: true });
await mkdir(join(DIST, "fonts"), { recursive: true });
await Promise.all([
  writeFile(join(DIST, "index.html"), html),
  writeFile(join(DIST, "app.js"), [modelSrc, renderSrc, appSrc].join("\n")),
  writeFile(join(DIST, "progress.json"), JSON.stringify(raw, null, 2) + "\n"),
  writeFile(join(DIST, "CNAME"), DOMAIN + "\n"),
  copyFile(join(SRC, "styles.css"), join(DIST, "styles.css")),
  copyFile(join(SRC, "favicon.svg"), join(DIST, "favicon.svg")),
  ...[
    "archivo-latin.woff2",
    "martian-mono-latin.woff2",
    "Archivo-OFL.txt",
    "MartianMono-OFL.txt",
  ].map((f) => copyFile(join(SRC, "fonts", f), join(DIST, "fonts", f))),
]);

const parity = model.parity;
console.log(
  [
    `source   ${sourceLabel}`,
    `phase    ${model.current.phase.id} ${model.current.phase.title}${model.current.wave ? ` · wave ${model.current.wave.id}` : ""}`,
    `total    ${T3RustRender.pct1(parity.overall)}  (${parity.ported} / ${parity.units} units)  tickets ${model.tickets.length}  workers ${model.workers.length}`,
    `upstream ${drift?.nightly ? `nightly ${drift.nightly.version} +${drift.nightly.added} -${drift.nightly.removed}` : "no drift report"}`,
    `output   ${relative(process.cwd(), DIST) || "."}/`,
  ].join("\n"),
);
