#!/usr/bin/env node
// Builds the site, serves dist/ on an ephemeral port, and checks it in headless Chrome:
// console errors, horizontal overflow, interactions, file:// parity. Writes PNGs outside git.
//
//   node rust/site/verify.mjs [--out /tmp/rust-site-preview] [--chrome /usr/bin/google-chrome]
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeFSP from "node:fs/promises";
import * as NodeHttp from "node:http";
import * as NodeModule from "node:module";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";
import * as NodeVM from "node:vm";

const { readFile, mkdir, readdir } = NodeFSP;
const { dirname, extname, join, normalize, resolve } = NodePath;

const SITE = dirname(NodeURL.fileURLToPath(import.meta.url));
const REPO = resolve(SITE, "../..");
const DIST = join(SITE, "dist");
const { values: args } = NodeUtil.parseArgs({
  options: {
    out: { type: "string", default: "/tmp/rust-site-preview" },
    chrome: { type: "string", default: process.env.CHROME_PATH || "/usr/bin/google-chrome" },
    source: { type: "string" },
    "skip-shots": { type: "boolean", default: false },
  },
});

async function loadPlaywright() {
  const require = NodeModule.createRequire(join(REPO, "package.json"));
  try {
    return require("playwright-core");
  } catch {
    const pnpm = join(REPO, "node_modules/.pnpm");
    const dir = (await readdir(pnpm)).find((d) => d.startsWith("playwright-core@"));
    if (!dir) throw new Error("playwright-core not found in node_modules; run `vp i` first");
    return require(join(pnpm, dir, "node_modules/playwright-core"));
  }
}

// Independent of model.js: baseline counts are the denominators, migrations carry their own total.
function expectedParity(data) {
  const parity = data.parity;
  const baseline = data.upstreamBaseline;
  if (!parity || !baseline || !Array.isArray(parity.surfaces)) return null;
  const rows = parity.surfaces.map((s) => ({
    id: s.id,
    ported: s.ported,
    total: s.id === "migrations" ? s.total : baseline[s.id],
  }));
  if (rows.some((r) => typeof r.ported !== "number" || typeof r.total !== "number")) return null;
  const ported = rows.reduce((n, r) => n + r.ported, 0);
  const units = rows.reduce((n, r) => n + r.total, 0);
  return { rows, ported, units, overall: ported / units };
}

// Independent of model.js: Anthropic API list prices, USD per 1M tokens, unless progress.json sets `pricing.rates`.
const LIST_RATES = [
  { model: "Claude Opus 5.5", input: 4, cacheRead: 0.2, output: 20 },
  { model: "Claude Sonnet 5.5", input: 2, cacheRead: 0.1, output: 10 },
];
// Reasoning is not a term: pi reports it as a subset of output.
function expectedCost(data) {
  const t = data.telemetry?.totals;
  if (!t) return null;
  const rates = Array.isArray(data.pricing?.rates) ? data.pricing.rates : LIST_RATES;
  return rates.map((r) => ({
    model: r.model,
    usd: (
      (t.inputTokens * r.input + t.cacheReadTokens * r.cacheRead + t.outputTokens * r.output) /
      1e6
    ).toFixed(2),
  }));
}

const DONE = ["done", "complete", "completed", "merged", "passed", "closed", "sealed"];
const OPEN = [
  "in_progress",
  "in-progress",
  "active",
  "running",
  "wip",
  "started",
  "review",
  "open",
];
const statusOf = (s) => {
  const k = String(s ?? "").toLowerCase();
  return DONE.includes(k) ? "done" : OPEN.includes(k) ? "in_progress" : "pending";
};

// Every review the data records, with the raw status of the wave it closes.
function expectedReviews(data) {
  const waves = (data.phases ?? []).flatMap((p) => p.waves ?? []);
  const loose = [data.review?.previous, data.review, ...(data.reviews ?? [])];
  const byWave = new Map();
  for (const w of waves) if (w.review) byWave.set(w.id, w.review);
  for (const r of loose) {
    const wave =
      r?.wave ??
      String(r?.id ?? "")
        .match(/(\d+[a-z])$/i)?.[1]
        ?.toUpperCase();
    if (wave && !byWave.has(wave)) byWave.set(wave, r);
  }
  return [...byWave].map(([wave, r]) => {
    const w = waves.find((x) => x.id === wave);
    return { wave, status: statusOf(r.status), waveStatus: w ? statusOf(w.status) : null };
  });
}

const build = NodeChildProcess.spawnSync(
  process.execPath,
  [join(SITE, "build.mjs"), ...(args.source ? ["--source", args.source] : [])],
  {
    stdio: "inherit",
  },
);
if (build.status !== 0) process.exit(build.status ?? 1);

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
};
const server = NodeHttp.createServer(async (req, res) => {
  const path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname)).replace(
    /^(\.\.[/\\])+/,
    "",
  );
  const file = join(DIST, path.endsWith("/") ? path + "index.html" : path);
  if (!file.startsWith(DIST) || !NodeFS.existsSync(file)) {
    res.writeHead(404).end("not found");
    return;
  }
  res.writeHead(200, { "content-type": TYPES[extname(file)] || "application/octet-stream" });
  res.end(await readFile(file));
});
await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const base = `http://127.0.0.1:${server.address().port}/`;

const { chromium } = await loadPlaywright();
const browser = await chromium.launch({ executablePath: args.chrome, headless: true });
await mkdir(args.out, { recursive: true });

const failures = [];
const report = [];
const check = (ok, label) => {
  report.push(`${ok ? "ok  " : "FAIL"} ${label}`);
  if (!ok) failures.push(label);
};

async function open(url, viewport, theme) {
  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: viewport.width < 500 ? 3 : 1,
  });
  if (theme) {
    await context.addInitScript((t) => {
      // Init scripts also run on about:blank, where storage is denied.
      if (location.protocol.startsWith("http")) localStorage.setItem("t3-rust-theme", t);
    }, theme);
  }
  const page = await context.newPage();
  const errors = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(msg.text());
  });
  page.on("pageerror", (err) => errors.push(String(err)));
  page.on("requestfailed", (req) => errors.push(`request failed: ${req.url()}`));
  await page.goto(url, { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  await page.waitForFunction(() => document.documentElement.classList.contains("is-ready"));
  // Let the one-shot rule fill transition settle before measuring or capturing.
  await page.waitForTimeout(1000);
  return { context, page, errors };
}

const overflow = (page) =>
  page.evaluate(() => ({
    scroll: document.documentElement.scrollWidth,
    inner: window.innerWidth,
    offenders: Array.from(document.querySelectorAll("body *"))
      .filter((el) => {
        const r = el.getBoundingClientRect();
        return (
          r.width &&
          (r.right > window.innerWidth + 0.5 || r.left < -0.5) &&
          getComputedStyle(el).position !== "fixed"
        );
      })
      .slice(0, 5)
      .map((el) => `${el.tagName.toLowerCase()}.${[...el.classList].join(".")}`),
  }));

const DESKTOP = { width: 1440, height: 900 };
const MOBILE = { width: 390, height: 844 };
const runs = [
  { name: "desktop-dark", viewport: DESKTOP, theme: "dark" },
  { name: "desktop-light", viewport: DESKTOP, theme: "light" },
  { name: "mobile-dark", viewport: MOBILE, theme: "dark" },
  { name: "mobile-light", viewport: MOBILE, theme: "light" },
];

try {
  for (const run of runs) {
    const { context, page, errors } = await open(base, run.viewport, run.theme);
    const theme = await page.evaluate(() => document.documentElement.dataset.theme);
    check(theme === run.theme, `${run.name}: theme is ${theme}`);
    const o = await overflow(page);
    check(
      o.scroll <= o.inner && o.offenders.length === 0,
      `${run.name}: no horizontal overflow (scrollWidth ${o.scroll} / ${o.inner}${o.offenders.length ? `; ${o.offenders.join(", ")}` : ""})`,
    );
    const fonts = await page.evaluate(() =>
      [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family),
    );
    check(
      fonts.some((f) => f.includes("Archivo")) && fonts.some((f) => f.includes("Martian")),
      `${run.name}: web fonts loaded (${[...new Set(fonts)].join(", ")})`,
    );
    if (!args["skip-shots"]) {
      await page.screenshot({ path: join(args.out, `${run.name}-viewport.png`) });
      await page.screenshot({ path: join(args.out, `${run.name}-full.png`), fullPage: true });
    }
    check(
      errors.length === 0,
      `${run.name}: 0 console errors${errors.length ? ` (${errors.join(" | ")})` : ""}`,
    );
    await context.close();
  }

  // Numbers: the hero total and every ledger row must equal an independent recomputation from
  // the published progress.json, so a render bug cannot invent or inflate a figure.
  const data = JSON.parse(await readFile(join(DIST, "progress.json"), "utf8"));
  const expected = expectedParity(data);
  // Same rounding the page promises: one decimal below 10%, whole percent above.
  const fmt1 = (v) =>
    v === 0
      ? "0%"
      : v >= 1
        ? "100%"
        : v < 0.1
          ? `${(v * 100).toFixed(1)}%`
          : `${Math.round(v * 100)}%`;
  const fmtInt = (n) => n.toLocaleString("en-US");

  // Interactions and content on desktop dark.
  {
    const { context, page, errors } = await open(base, DESKTOP, null);
    check(
      (await page.evaluate(() => document.documentElement.dataset.theme)) === "dark",
      "default theme is dark with no stored preference",
    );
    const fetched = await page.evaluate(() =>
      performance.getEntriesByType("resource").some((e) => e.name.endsWith("/progress.json")),
    );
    check(fetched, "http: progress.json fetched at runtime");

    const total = await page.getAttribute(".tot-v", "data-total");
    check(
      expected !== null && total === fmt1(expected.overall),
      `hero total ${total} = Σ ported / Σ units${expected ? ` = ${expected.ported} / ${expected.units} = ${fmt1(expected.overall)}` : " (no parity data)"}`,
    );
    // The loupe (and its needle tag) only exists while the total is small enough to need zooming.
    const needleTag = await page.$(".needle-tag");
    check(
      (await page.getAttribute("[data-ledger-total]", "data-ledger-total")) === total &&
        (!needleTag || (await needleTag.textContent()).trim() === total),
      `ledger total${needleTag ? " and loupe needle" : ""} match the hero`,
    );
    const rows = await page.$$eval(".lg-row[data-surface]", (els) =>
      els.map((e) => ({ id: e.dataset.surface, n: e.querySelector(".lg-n").textContent.trim() })),
    );
    const wrongRows = (expected ? expected.rows : []).filter((r) => {
      const shown = rows.find((x) => x.id === r.id);
      return !shown || shown.n.replace(/\s+/g, " ") !== `${fmtInt(r.ported)} / ${fmtInt(r.total)}`;
    });
    check(
      expected !== null && rows.length === expected.rows.length && wrongRows.length === 0,
      `ledger rows match progress.json (${rows.length} surfaces${wrongRows.length ? `; wrong: ${wrongRows.map((r) => r.id).join(", ")}` : ""})`,
    );
    check(
      expected !== null &&
        (await page.textContent(".formula")).includes(
          `${fmtInt(expected.ported)} ÷ ${fmtInt(expected.units)}`,
        ),
      "formula shows Σ ported ÷ Σ units",
    );
    check(
      !/\b25%/.test(await page.textContent(".hero")),
      "hero no longer shows the phase-weighted 25%",
    );

    const tokensFor = async (role) =>
      (await page.textContent(`.mdl[data-role="${role}"] [data-row="tokens"] dd`)).trim();
    for (const role of ["architect", "foreman"]) {
      const t = await tokensFor(role);
      check(
        t === "Not metered in repo" && !/\d/.test(t),
        `${role} tokens read "Not metered in repo", no figure (${t})`,
      );
    }
    const qTokens = await tokensFor("workers");
    const tt = data.telemetry?.totals ?? {};
    check(
      qTokens.includes(fmtInt(tt.inputTokens)) && qTokens.includes(fmtInt(tt.outputTokens)),
      `Qwen4 tokens come from telemetry.totals (${qTokens})`,
    );
    for (const role of ["architect", "foreman"]) {
      const c = (await page.textContent(`.mdl[data-role="${role}"] [data-row="cost"] dd`)).trim();
      check(c.startsWith("Subscription (frontier)") && !/\d/.test(c), `${role} cost reads "${c}"`);
    }

    // API cost panel: every dollar figure must equal tokens × rate recomputed here.
    const wantCost = expectedCost(data);
    check(
      tt.reasoningTokens === undefined || tt.reasoningTokens <= tt.outputTokens,
      `reasoning tokens (${fmtInt(tt.reasoningTokens ?? 0)}) fit inside output (${fmtInt(tt.outputTokens ?? 0)}), so pricing output alone does not drop them`,
    );
    const volume = tt.inputTokens + tt.cacheReadTokens + tt.outputTokens;
    check(
      (await page.textContent('.cost-fig[data-cost="local"] .cost-k')).trim() ===
        "Local inference (Mac)" &&
        (await page.getAttribute('.cost-fig[data-cost="local"] .cost-v', "data-tokens")) ===
          String(volume),
      `cost: local inference shows token volume ${fmtInt(volume)} = input + cache read + output`,
    );
    // Feedback from the T3 Discord: no "$0" bragging anywhere; rates like $0.20 are fine.
    const zeroClaims = (await page.textContent("body")).match(
      /\$0(?:\.00)?(?![\d.])|no cost|for free|\$0\s*\/\s*token/gi,
    );
    check(
      !zeroClaims,
      `page makes no "$0" cost claims${zeroClaims ? ` (${zeroClaims.join(", ")})` : ""}`,
    );
    for (const w of wantCost ?? []) {
      const shown = await page.getAttribute(
        `.cost-fig[data-cost="${w.model}"] .cost-v`,
        "data-usd",
      );
      const totalCell = await page.textContent(
        `.cost-tbl .is-total td[data-k="${w.model.replace(/^Claude /, "")}"]`,
      );
      check(
        shown === w.usd &&
          totalCell.trim() ===
            `$${Number(w.usd).toLocaleString("en-US", { minimumFractionDigits: 2 })}`,
        `cost: ${w.model} API equivalent $${shown} = (${fmtInt(tt.inputTokens)} in, ${fmtInt(tt.cacheReadTokens)} cache read, ${fmtInt(tt.outputTokens)} out) × rates = $${w.usd}`,
      );
    }
    check(
      wantCost !== null && wantCost.length === 2,
      "cost: Opus 5.5 and Sonnet 5.5 equivalents rendered",
    );
    const frontier = await page.$$eval(".cf-list li", (els) =>
      els.map((e) => ({ model: e.dataset.model, text: e.textContent.replace(/\s+/g, " ").trim() })),
    );
    const meteredFrontier = new Set((data.telemetry?.frontier ?? []).map((f) => f.model));
    check(
      ["Gemini 4 Neon", "Claude Opus 5.5", "Claude Sonnet 5.5"].every((m) =>
        frontier.some((f) => f.model === m),
      ) &&
        frontier.every(
          (f) =>
            f.text.includes("Subscription (frontier)") &&
            (meteredFrontier.has(f.model) ||
              (f.text.includes("Not metered in repo") && !/\$/.test(f.text))),
        ),
      `cost: frontier models read "Subscription (frontier)" with no invented API figure (${frontier.map((f) => f.text).join(" | ")})`,
    );

    const lines = data.totals ?? {};
    const share = (await page.textContent(".kpi:nth-child(3) .kpi-value")).trim();
    const wantShare = `${(Math.round((lines.rustLinesByPiWorkers / (lines.rustLinesByPiWorkers + lines.rustLinesByCoordinator)) * 1000) / 10).toFixed(1)}%`;
    check(share === wantShare, `Qwen4 line share is workers / (workers + coordinator) (${share})`);

    const markOf = (kind, id) =>
      page.getAttribute(
        `.ck-row[data-kind="${kind}"]:has(.ck-id:text-is("${id}")) .ck`,
        "data-status",
      );
    // A wave with merged tickets stays [~] until its review closes; reviews show [x] + "Sealed".
    for (const r of expectedReviews(data)) {
      const reviewMark = await markOf("review", `Review ${r.wave}`);
      const seal = await page.textContent(
        `.ck-row[data-kind="review"]:has(.ck-id:text-is("Review ${r.wave}")) .seal`,
      );
      check(
        reviewMark === r.status && seal.trim() === (r.status === "done" ? "Sealed" : "Pending"),
        `checklist: review ${r.wave} is ${r.status} (${reviewMark}, ${seal.trim()})`,
      );
      if (r.waveStatus === null) continue;
      const waveMark = await markOf("wave", `Wave ${r.wave}`);
      const want = r.waveStatus === "done" && r.status !== "done" ? "in_progress" : r.waveStatus;
      check(waveMark === want, `checklist: wave ${r.wave} is ${want} (${waveMark})`);
    }
    check((await page.$$(".ck-group")).length === 6, "checklist lists F0 through F5");

    await page.click('.ms[data-phase="F2"]');
    const ro = (await page.textContent(".ro-title")).trim();
    check(ro.startsWith("Orchestrator"), `milestone F2 updates readout (${ro})`);
    check(
      (await page.getAttribute('.ms[data-phase="F2"]', "aria-pressed")) === "true",
      "milestone F2 is aria-pressed",
    );

    await page.click('.map-wide .cm-crate[data-phase="F4"] >> nth=0');
    check(
      (await page.textContent(".ro-title")).trim().startsWith("Native UI"),
      "crate block selects its phase",
    );

    const allRows = await page.$$eval(".ck-list .ck-row", (els) => els.length);
    await page.click('[data-action="filter-status"][data-value="done"]');
    const statuses = await page.$$eval(".ck-list .ck-row:not(.is-context)", (els) =>
      els.map((e) => e.dataset.status),
    );
    check(
      statuses.length > 0 && statuses.every((s) => s === "done"),
      `status filter "Closed" shows only closed rows (${statuses.length})`,
    );
    await page.click('[data-action="filter-phase"][data-value="F2"]');
    check(await page.isVisible(".ex-empty"), "empty filter combination shows a way out");
    await page.click('[data-action="clear-filters"]');
    const restored = await page.$$eval(".ck-list .ck-row", (els) => els.length);
    check(
      restored === allRows && restored >= 20,
      `clear filters restores the whole plan (${restored})`,
    );

    check(
      (await page.textContent(".tag")).trim() === "Unofficial" &&
        (await page.$('.foot-legal a[href$="TRADEMARK.md"]')) !== null,
      "Unofficial tag and TRADEMARK.md note present",
    );

    await page.click("#theme-toggle");
    check(
      (await page.evaluate(() => document.documentElement.dataset.theme)) === "light",
      "theme toggle switches to light",
    );
    await page.reload({ waitUntil: "load" });
    check(
      (await page.evaluate(() => document.documentElement.dataset.theme)) === "light",
      "theme choice persists across reload",
    );
    check(
      errors.length === 0,
      `interactions: 0 console errors${errors.length ? ` (${errors.join(" | ")})` : ""}`,
    );
    await context.close();
  }

  // file:// must render the same page from the embedded snapshot.
  {
    const url = NodeURL.pathToFileURL(join(DIST, "index.html")).href;
    const { context, page, errors } = await open(url, DESKTOP, null);
    const total = await page.getAttribute(".tot-v", "data-total");
    const title = await page.textContent(".ro-title");
    check(
      expected !== null && total === fmt1(expected.overall) && title.trim().length > 0,
      `file://: renders (total ${total}, focus ${title.trim()})`,
    );
    await page.click('.ms[data-phase="F0"]');
    check((await page.textContent(".ro-title")).trim() === "Infra", "file://: interactions work");
    const fonts = await page.evaluate(() => [...document.fonts].some((f) => f.status === "loaded"));
    check(fonts, "file://: fonts load");
    check(
      errors.length === 0,
      `file://: 0 console errors${errors.length ? ` (${errors.join(" | ")})` : ""}`,
    );
    await context.close();
  }

  // Without a parity block the hero says so instead of falling back to a phase-weighted figure.
  {
    const sandbox = NodeVM.createContext({});
    for (const f of ["model.js", "render.js"])
      NodeVM.runInContext(await readFile(join(SITE, "src", f), "utf8"), sandbox);
    const withoutParity = Object.assign({}, data, { parity: undefined });
    const model = sandbox.T3RustModel.normalize(withoutParity);
    const out = sandbox.T3RustRender.regions(model, sandbox.T3RustRender.initialState(model), {});
    check(
      model.parity.overall === null &&
        out.total.includes('data-total=""') &&
        !/\d%/.test(out.total),
      "no parity block: hero shows — and no percentage",
    );
  }

  // Head metadata.
  {
    const index = await readFile(join(DIST, "index.html"), "utf8");
    for (const needle of [
      '<link rel="canonical" href="https://t3-rust.omaralex.dev/"',
      'property="og:url" content="https://t3-rust.omaralex.dev/"',
      'property="og:title"',
      'name="twitter:card"',
    ])
      check(index.includes(needle), `head has ${needle}`);
    check(
      (await readFile(join(DIST, "CNAME"), "utf8")).trim() === "t3-rust.omaralex.dev",
      "CNAME is t3-rust.omaralex.dev",
    );
  }
} finally {
  await browser.close();
  await new Promise((ok) => server.close(ok));
}

console.log(report.join("\n"));
if (!args["skip-shots"]) console.log(`screenshots in ${args.out}`);
if (failures.length) {
  console.error(`\n${failures.length} check(s) failed`);
  process.exit(1);
}
