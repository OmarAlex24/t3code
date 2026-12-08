#!/usr/bin/env node
// Builds the site, serves dist/ on an ephemeral port, and checks it in headless Chrome: numbers
// recomputed from progress.json, console errors, horizontal overflow, text walls, interactions,
// live sync (polling, errors, recovery), no-JS and file:// parity. Writes PNGs outside git.
//
//   node rust/site/verify.mjs [--out /tmp/rust-site-preview] [--chrome /usr/bin/google-chrome]
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeFSP from "node:fs/promises";
import * as NodeHttp from "node:http";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";
import * as NodeVM from "node:vm";

const { readFile, mkdir, readdir, writeFile, mkdtemp, rm } = NodeFSP;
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
  // Flows are verified through their triggers, which rpc/http/mcp/cli already count.
  const totalled = rows.filter((r) => r.id !== "flows");
  const ported = totalled.reduce((n, r) => n + r.ported, 0);
  const units = totalled.reduce((n, r) => n + r.total, 0);
  return { rows, ported, units, overall: ported / units };
}

// Independent of model.js: published list prices, USD per 1M tokens. A model's tokens are only
// ever priced at that same model's rate; `pricing.rates` in progress.json overrides by model.
const LIST_RATES = [
  { model: "Qwen4-35B-A3B", input: 0.06, cacheRead: 0.003, output: 0.36 },
  { model: "Claude Opus 5.5", input: 4, cacheRead: 0.2, output: 20 },
  { model: "Claude Sonnet 5.5", input: 2, cacheRead: 0.1, output: 10 },
];
// Reasoning is not a term: pi reports it as a subset of output.
function priceAt(t, r) {
  const lines = {
    input: (t.inputTokens * r.input) / 1e6,
    cacheRead: (t.cacheReadTokens * r.cacheRead) / 1e6,
    output: (t.outputTokens * r.output) / 1e6,
  };
  return {
    model: r.model,
    rate: r,
    lines,
    usd: (lines.input + lines.cacheRead + lines.output).toFixed(2),
  };
}
function rateFor(data, model) {
  const rates = new Map(LIST_RATES.map((r) => [r.model, r]));
  for (const r of data.pricing?.rates ?? []) if (r?.model) rates.set(r.model, r);
  return rates.get(model) ?? null;
}
// The local workers' tokens, at the hosted rate for the same model.
function expectedCost(data) {
  const t = data.telemetry?.totals;
  const model = (data.workers ?? []).find((w) => w.local)?.model;
  const r = model ? rateFor(data, model) : null;
  return t && r ? priceAt(t, r) : null;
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
    return {
      wave,
      status: statusOf(r.status),
      waveStatus: w ? statusOf(w.status) : null,
      p0: r.p0Closed ?? 0,
      p1: r.p1Closed ?? 0,
      last: (r.closedIn ?? []).at(-1)?.slice(0, 10) ?? null,
    };
  });
}

const build = NodeChildProcess.spawnSync(
  process.execPath,
  [join(SITE, "build.mjs"), ...(args.source ? ["--source", args.source] : [])],
  { stdio: "inherit" },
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
// The live-sync checks swap what /progress.json answers with.
let progressOverride = null;
const server = NodeHttp.createServer(async (req, res) => {
  const path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname)).replace(
    /^(\.\.[/\\])+/,
    "",
  );
  if (path === "/progress.json" && progressOverride) {
    res.writeHead(progressOverride.status, { "content-type": TYPES[".json"] });
    res.end(progressOverride.body);
    return;
  }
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
const heights = {};
const check = (ok, label) => {
  report.push(`${ok ? "ok  " : "FAIL"} ${label}`);
  if (!ok) failures.push(label);
};

async function open(url, viewport, theme, opts = {}) {
  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: viewport.width < 500 ? 3 : 1,
    javaScriptEnabled: opts.js !== false,
  });
  if (theme) {
    await context.addInitScript((t) => {
      // Init scripts also run on about:blank, where storage is denied.
      if (location.protocol.startsWith("http")) localStorage.setItem("t3-rust-theme", t);
    }, theme);
  }
  const page = await context.newPage();
  if (opts.clock) await page.clock.install();
  const errors = [];
  const requests = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(msg.text());
  });
  page.on("pageerror", (err) => errors.push(String(err)));
  page.on("requestfailed", (req) => errors.push(`request failed: ${req.url()}`));
  page.on("request", (req) => requests.push(req));
  await page.goto(url, { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  if (opts.js !== false) {
    if (opts.clock) await page.clock.runFor(100);
    await page.waitForFunction(() => document.documentElement.classList.contains("is-ready"));
    // Let the one-shot rule fill transition and the first sync settle before measuring.
    if (opts.clock) await page.clock.runFor(1000);
    else {
      await page.evaluate(() =>
        Promise.race([
          Promise.all(document.getAnimations().map((animation) => animation.finished.catch(() => {}))),
          new Promise((resolve) => setTimeout(resolve, 2500)),
        ]),
      );
    }
  }
  return { context, page, errors, requests };
}

// Both page checks skip content outside an open disclosure's summary: Chrome keeps layout boxes
// inside a closed <details> (content-visibility: hidden), so they would otherwise count.
const overflow = (page) =>
  page.evaluate(() => {
    const hidden = (el) => {
      for (let d = el.parentElement?.closest("details"); d; d = d.parentElement?.closest("details"))
        if (!d.open && !d.querySelector(":scope > summary")?.contains(el)) return true;
      return false;
    };
    return {
      scroll: document.documentElement.scrollWidth,
      inner: window.innerWidth,
      offenders: Array.from(document.querySelectorAll("body *"))
        .filter((el) => {
          if (hidden(el)) return false;
          const r = el.getBoundingClientRect();
          return (
            r.width &&
            (r.right > window.innerWidth + 0.5 || r.left < -0.5) &&
            getComputedStyle(el).position !== "fixed"
          );
        })
        .slice(0, 5)
        .map((el) => `${el.tagName.toLowerCase()}.${[...el.classList].join(".")}`),
    };
  });

// No visible text block in <main> may run past 3 lines while every disclosure is closed.
const textWalls = (page) =>
  page.evaluate(() => {
    const hidden = (el) => {
      for (let d = el.parentElement?.closest("details"); d; d = d.parentElement?.closest("details"))
        if (!d.open && !d.querySelector(":scope > summary")?.contains(el)) return true;
      return false;
    };
    const out = [];
    for (const el of document.querySelectorAll("main *")) {
      if (el.closest("svg") || !el.getClientRects().length || hidden(el)) continue;
      if (![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
      const cs = getComputedStyle(el);
      const lh =
        cs.lineHeight === "normal" ? parseFloat(cs.fontSize) * 1.2 : parseFloat(cs.lineHeight);
      let lines;
      if (cs.display.startsWith("inline") && cs.display !== "inline-block") {
        lines = new Set([...el.getClientRects()].map((r) => Math.round(r.top))).size;
      } else {
        const h =
          el.getBoundingClientRect().height -
          parseFloat(cs.paddingTop) -
          parseFloat(cs.paddingBottom) -
          parseFloat(cs.borderTopWidth) -
          parseFloat(cs.borderBottomWidth);
        lines = Math.round(h / lh);
      }
      out.push({
        lines,
        what: `${el.tagName.toLowerCase()}.${[...el.classList].join(".")} "${el.textContent.trim().slice(0, 40)}"`,
      });
    }
    const max = out.reduce((m, x) => Math.max(m, x.lines), 0);
    return {
      max,
      walls: out.filter((x) => x.lines > 3).map((x) => `${x.what} (${x.lines} lines)`),
    };
  });

// Chrome repeats tiles in any single capture taller than ~8k device pixels, so tall regions are
// captured in strips and stitched on a canvas.
async function capture(page, path, box) {
  const CHUNK = 2000;
  const parts = [];
  for (let y = box.y; y < box.y + box.height - 0.5; y += CHUNK) {
    const height = Math.min(CHUNK, box.y + box.height - y);
    parts.push(
      (
        await page.screenshot({ clip: { x: box.x, y, width: box.width, height }, fullPage: true })
      ).toString("base64"),
    );
  }
  if (parts.length === 1) return writeFile(path, Buffer.from(parts[0], "base64"));
  const helper = await browser.newPage();
  const url = await helper.evaluate(async (list) => {
    const imgs = await Promise.all(
      list.map(
        (b64) =>
          new Promise((ok) => {
            const img = new Image();
            img.onload = () => ok(img);
            img.src = `data:image/png;base64,${b64}`;
          }),
      ),
    );
    const canvas = document.createElement("canvas");
    canvas.width = imgs[0].width;
    canvas.height = imgs.reduce((h, img) => h + img.height, 0);
    const ctx = canvas.getContext("2d");
    let y = 0;
    for (const img of imgs) {
      ctx.drawImage(img, 0, y);
      y += img.height;
    }
    return canvas.toDataURL("image/png");
  }, parts);
  await helper.close();
  await writeFile(path, Buffer.from(url.split(",")[1], "base64"));
}

async function fullShot(page, path) {
  const size = await page.evaluate(() => ({
    width: document.documentElement.clientWidth,
    height: document.documentElement.scrollHeight,
  }));
  await capture(page, path, { x: 0, y: 0, ...size });
}

async function sectionShots(page, name) {
  const shot = async (sel, file) => {
    const box = await page.evaluate((s) => {
      const el = document.querySelector(s);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.left + scrollX, y: r.top + scrollY, width: r.width, height: r.height };
    }, sel);
    if (box) await capture(page, join(args.out, `${name}-${file}.png`), box);
  };
  await shot("#progress", "1-hero");
  await shot("#activity", "2-activity");
  await shot("#surfaces", "3-surfaces");
  await shot("#upstream", "3b-upstream");
  await shot("#tokens", "4-tokens");
  await shot("#plan", "5-plan-roadmap");
  await page.click("#tab-crates");
  await shot("#plan", "6-plan-crates");
  await page.click("#tab-decisions");
  await shot("#plan", "7-plan-decisions");
  await page.click("#tab-roadmap");
  await page.click('details.ph[data-phase="F1"] > summary');
  await page.click('.ck-review[data-wave="1C"] .more > summary');
  await shot("#plan", "8-plan-f1-expanded");
  await page.click('.ck-review[data-wave="1C"] .more > summary');
  await page.click('details.ph[data-phase="F1"] > summary');
}

const DESKTOP = { width: 1440, height: 900 };
const MOBILE = { width: 390, height: 844 };
const runs = [
  { name: "desktop-dark", viewport: DESKTOP, theme: "dark" },
  { name: "desktop-light", viewport: DESKTOP, theme: "light" },
  { name: "mobile-dark", viewport: MOBILE, theme: "dark" },
  { name: "mobile-light", viewport: MOBILE, theme: "light" },
];

try {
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
  const fmtUsd = (n) =>
    `$${(Math.round(n * 100) / 100).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
  const zeroClaim = /\$0(?:\.00)?(?![\d.])|no cost|for free|\$0\s*\/\s*token/gi;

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
    const walls = await textWalls(page);
    check(
      walls.walls.length === 0,
      `${run.name}: no text block over 3 lines by default (max ${walls.max}${walls.walls.length ? `; ${walls.walls.slice(0, 4).join(" | ")}` : ""})`,
    );
    const anims = await page.evaluate(() =>
      document
        .getAnimations()
        .filter(
          (a) => a.playState === "running" || a.effect?.getComputedTiming().iterations === Infinity,
        )
        .map(
          (a) =>
            `${a.transitionProperty || a.animationName} on .${a.effect?.target?.classList?.[0] ?? "?"}`,
        ),
    );
    check(
      anims.length === 0,
      `${run.name}: nothing animates once settled (${anims.length} running${anims.length ? `: ${[...new Set(anims)].join(", ")}` : ""})`,
    );
    heights[run.name] = await page.evaluate(() => document.documentElement.scrollHeight);
    if (!args["skip-shots"]) {
      await page.screenshot({ path: join(args.out, `${run.name}-0-viewport.png`) });
      await fullShot(page, join(args.out, `${run.name}-full.png`));
      await sectionShots(page, run.name);
    }
    // Every disclosure open, on every tab: still no horizontal overflow.
    const wide = [];
    for (const tab of ["roadmap", "crates", "decisions"]) {
      await page.click(`#tab-${tab}`);
      await page.evaluate(() =>
        document.querySelectorAll("details").forEach((d) => (d.open = true)),
      );
      const x = await overflow(page);
      if (x.scroll > x.inner || x.offenders.length) wide.push(`${tab}: ${x.offenders.join(", ")}`);
    }
    check(
      wide.length === 0,
      `${run.name}: no overflow with every disclosure open${wide.length ? ` (${wide.join("; ")})` : ""}`,
    );
    check(
      errors.length === 0,
      `${run.name}: 0 console errors${errors.length ? ` (${errors.join(" | ")})` : ""}`,
    );
    await context.close();
  }

  // Numbers and interactions on desktop, no stored theme.
  {
    const { context, page, errors, requests } = await open(base, DESKTOP, null);
    const driftPath = join(REPO, "rust/status/upstream-drift.json");
    if (NodeFS.existsSync(driftPath)) {
      const drift = JSON.parse(await readFile(driftPath, "utf8"));
      const shown = await page.evaluate(() =>
        Object.fromEntries(
          [...document.querySelectorAll("#upstream .dr")].map((el) => [
            el.dataset.channel,
            el.textContent.replace(/\s+/g, " ").trim(),
          ]),
        ),
      );
      const expectDelta = (c) =>
        c.added || c.removed || c.changed ? `+${fmtInt(c.added)}−${fmtInt(c.removed)}` : "In sync";
      for (const channel of ["stable", "nightly"]) {
        const c = drift[channel];
        if (!c) continue;
        check(
          (shown[channel] ?? "").includes(expectDelta(c)) && shown[channel].includes(c.version),
          `upstream: ${channel} card shows ${c.version} ${expectDelta(c)} (${shown[channel]})`,
        );
      }
      const merged = drift.baseline.contentHash === drift.stable?.contentHash;
      check(
        merged
          ? shown.baseline === undefined &&
              (shown.stable ?? "").startsWith("Baseline · everdoc stable")
          : (shown.baseline ?? "").includes(drift.baseline.version),
        `upstream: baseline ${merged ? "shares the stable card" : `card shows ${drift.baseline.version}`}`,
      );
    }
    check(
      (await page.getAttribute('#upstream a[href$="/releases/tag/nightly-rust"]', "href")) ===
        "https://github.com/OmarAlex24/t3code/releases/tag/nightly-rust" &&
        (await page.textContent("#upstream .dr-ch")).includes("t3 update --check"),
      "upstream: links the nightly-rust release and shows t3 update --check",
    );
    check(
      (await page.evaluate(() => document.documentElement.dataset.theme)) === "dark",
      "default theme is dark with no stored preference",
    );
    const poll = requests.find((r) => r.url().endsWith("/progress.json"));
    const headers = poll ? await poll.allHeaders() : {};
    check(
      poll !== undefined &&
        /no-cache/.test(`${headers["cache-control"] ?? ""} ${headers.pragma ?? ""}`),
      `http: progress.json fetched with cache "no-store" (cache-control: ${headers["cache-control"] ?? "none"})`,
    );
    const syncText = (await page.textContent("#sync-text")).trim();
    check(
      (await page.getAttribute("#sync", "data-state")) === "live" &&
        /^Live · synced (just now|\d+s ago)$/.test(syncText),
      `topbar shows live sync (${syncText})`,
    );
    check(
      /^updated (just now|\d+[smhd] ago)$/.test((await page.textContent(".now-at time")).trim()),
      `hero shows relative "updated" time (${(await page.textContent(".now-at time")).trim()})`,
    );

    const total = await page.getAttribute(".tot-v", "data-total");
    check(
      expected !== null && total === fmt1(expected.overall),
      `hero total ${total} = Σ ported / Σ units${expected ? ` = ${expected.ported} / ${expected.units} = ${fmt1(expected.overall)}` : " (no parity data)"}`,
    );
    const totOf = (await page.textContent(".tot-of")).replace(/\s+/g, " ").trim();
    check(
      expected !== null &&
        totOf.startsWith(`${fmtInt(expected.ported)} / ${fmtInt(expected.units)}`) &&
        totOf.includes("everdoc units"),
      `hero reads "${totOf}"`,
    );
    const needleTag = await page.$(".needle-tag");
    check(
      (await page.getAttribute("[data-ledger-total]", "data-ledger-total")) === total &&
        (!needleTag || (await needleTag.textContent()).trim() === total),
      `ledger formula${needleTag ? " and loupe needle" : ""} match the hero`,
    );
    // The renderer zooms so the needle sits in the loupe's right half (render.js gauge()).
    const overall = expected ? expected.ported / expected.units : 1;
    const zoom = Math.round(1 / ([0.05, 0.1, 0.2, 0.5].find((r) => overall <= r * 0.75) || 1));
    check(
      !needleTag || (await page.textContent(".rule-k.is-loupe")).includes(`×${zoom}`),
      `loupe magnifies ×${zoom} (${needleTag ? (await page.textContent(".rule-k.is-loupe")).trim() : "no loupe"})`,
    );
    const shown = await page.$$eval("[data-surface].sc, [data-surface].chip", (els) =>
      els.map((e) => ({
        id: e.dataset.surface,
        n: e.querySelector(".sc-n, .chip-n").textContent.replace(/\s+/g, " ").trim(),
      })),
    );
    const wrongRows = (expected ? expected.rows : []).filter((r) => {
      const s = shown.find((x) => x.id === r.id);
      return !s || s.n !== `${fmtInt(r.ported)} / ${fmtInt(r.total)}`;
    });
    check(
      expected !== null && shown.length === expected.rows.length && wrongRows.length === 0,
      `surface cards match progress.json (${shown.map((s) => `${s.id} ${s.n}`).join(", ")}${wrongRows.length ? `; wrong: ${wrongRows.map((r) => r.id).join(", ")}` : ""})`,
    );
    const started = await page.$$eval(".sc[data-surface]", (els) =>
      els.map((e) => e.dataset.surface),
    );
    check(
      expected !== null &&
        started.length === expected.rows.filter((r) => r.ported > 0).length &&
        started.every((id) => expected.rows.find((r) => r.id === id).ported > 0),
      `surfaces with ported units get cards, the rest share one row (${started.join(", ")})`,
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
      "hero does not show the phase-weighted 25%",
    );

    const gates = await page.$$eval(".blk", (els) =>
      els.map((e) => e.textContent.replace(/\s+/g, " ").trim()),
    );
    const wantGates = (data.parity?.blocks ?? []).map((b) => `${b.gate.passed} / ${b.gate.total}`);
    check(
      gates.length === wantGates.length && wantGates.every((g, i) => gates[i].includes(g)),
      `big blocks show their gates (${wantGates.join(", ")})`,
    );

    // KPI tiles.
    const kpi = async (key) =>
      (await page.textContent(`.kpi[data-kpi="${key}"] .kpi-value`)).replace(/\s+/g, "").trim();
    const m = data.metrics ?? {};
    check(
      (await kpi("tests")) === `${fmtInt(m.rustTests.passed)}/${fmtInt(m.rustTests.total)}`,
      `KPI Rust tests ${await kpi("tests")}`,
    );
    check(
      (await kpi("golden")) === fmtInt(m.goldenVectors.passed),
      `KPI golden vectors ${await kpi("golden")}`,
    );
    check(
      (await kpi("e2e")) === `${m.e2eChecks.passed}/${m.e2eChecks.total}`,
      `KPI live E2E ${await kpi("e2e")}`,
    );
    const lines = data.totals ?? {};
    const share =
      typeof m.localShare === "number"
        ? m.localShare
        : lines.rustLinesByPiWorkers / (lines.rustLinesByPiWorkers + lines.rustLinesByCoordinator);
    // Same as render.js pctd: one decimal, a trailing ".0" dropped.
    const wantShare = `${(Math.round(share * 1000) / 10).toFixed(1).replace(/\.0$/, "")}%`;
    check(
      (await kpi("local")) === wantShare,
      `KPI local Rust ${await kpi("local")} = ${wantShare}`,
    );
    const attrShare = `${(Math.round((lines.rustLinesByPiWorkers / (lines.rustLinesByPiWorkers + lines.rustLinesByCoordinator)) * 1000) / 10).toFixed(1).replace(/\.0$/, "")}%`;
    check(
      (await page.textContent(".attr-legend")).includes(attrShare),
      `line attribution bar is workers / (workers + coordinator) = ${attrShare}`,
    );

    // Activity log.
    const feed = await page.$$eval(".feed > .ev", (els) =>
      els.map((e) => ({
        kind: e.dataset.kind,
        text: e.textContent.replace(/\s+/g, " ").trim(),
        at: !!e.querySelector("time"),
      })),
    );
    const visible = await page.$$eval("#activity > div > .feed > .ev", (els) => els.length);
    const cur = `${data.current?.phase}${data.current?.wave ? ` · Wave ${data.current.wave}` : ""}`;
    check(
      feed[0]?.kind === "now" && feed[0].text.includes(cur) && visible <= 5,
      `activity opens on the current step (${feed[0]?.text.slice(0, 60)}), ${visible} rows before "Earlier"`,
    );
    const reviewsWant = expectedReviews(data).filter((r) => r.status === "done");
    const reviewRows = feed.filter((f) => f.kind === "review");
    check(
      reviewsWant.every((r) =>
        reviewRows.some(
          (f) =>
            f.text.includes(`Review ${r.wave} sealed`) &&
            f.text.includes(`${r.p0} P0 + ${r.p1} P1 closed`) &&
            (!r.last || f.text.includes(r.last)),
        ),
      ),
      `activity lists every sealed review with its P0/P1 count and closing commit (${reviewsWant.map((r) => r.wave).join(", ")})`,
    );
    const timed = feed.filter((f) => f.at);
    const head = (data.repo?.commit ?? "").slice(0, 10);
    const dated =
      JSON.stringify(data.phases ?? []).includes('"closedAt"') ||
      JSON.stringify(data.reviews ?? []).includes('"closedAt"');
    check(
      dated || timed.every((f) => f.text.includes(head)),
      `activity times only what the data dates: the head-commit step via updatedAt (${timed.length} timed, head ${head})`,
    );

    // Models: frontier models say "Not metered in repo", no figure; Qwen4 tokens are from telemetry.
    for (const role of ["architect", "foreman"]) {
      const t = (await page.textContent(`.mdl[data-role="${role}"] .mdl-stats`)).replace(
        /\s+/g,
        " ",
      );
      check(
        t.includes("Subscription") && t.includes("Not metered in repo") && !/\$/.test(t),
        `${role} card reads "Subscription · Not metered in repo", no dollar figure`,
      );
    }
    const tt = data.telemetry?.totals ?? {};
    const volume = tt.inputTokens + tt.cacheReadTokens + tt.outputTokens;
    const neon = (await page.textContent('.mdl[data-role="architect"]')).replace(/\s+/g, " ");
    check(
      reviewsWant.every((r) =>
        neon.includes(`Review ${r.wave} · ${r.p0} P0 + ${r.p1} P1 closed`),
      ) && !(await page.$eval('.mdl[data-role="architect"] details', (d) => d.open)),
      "Gemini card summarizes each review on one line, evidence closed by default",
    );

    // API equivalent: same model only. Qwen4 tokens at the hosted Qwen4 rate, recomputed here.
    const want = expectedCost(data);
    check(
      tt.reasoningTokens === undefined || tt.reasoningTokens <= tt.outputTokens,
      `reasoning tokens (${fmtInt(tt.reasoningTokens ?? 0)}) fit inside output (${fmtInt(tt.outputTokens ?? 0)}), so pricing output alone does not drop them`,
    );
    check(
      (await page.getAttribute('.cc[data-cost="local"] .cc-v', "data-tokens")) === String(volume) &&
        (await page.textContent('.cc[data-cost="local"]')).includes(fmtInt(volume)),
      `cost: local Mac card shows ${fmtInt(volume)} tokens = input + cache read + output`,
    );
    const bodyText = await page.textContent("body");
    const zeroClaims = bodyText.match(zeroClaim);
    check(
      !zeroClaims,
      `page makes no "$0" cost claims${zeroClaims ? ` (${zeroClaims.join(", ")})` : ""}`,
    );
    const rate = (n) =>
      Number.isInteger(n)
        ? `$${n}`
        : `$${n.toFixed(Math.min(4, Math.max(2, (String(n).split(".")[1] ?? "").length)))}`;
    if (want) {
      const card = await page.getAttribute('.cc[data-cost="hosted"] .cc-v', "data-usd");
      const bd = `.bd[data-model="${want.model}"]`;
      const bdTotal = await page.getAttribute(`${bd} [data-total-usd]`, "data-total-usd");
      const rows = await page.$$eval(`${bd} .bd-row`, (els) =>
        Object.fromEntries(
          els.map((e) => [
            e.dataset.line,
            {
              v: e.querySelector(".bd-v").textContent.trim(),
              t: e.querySelector(".bd-t").textContent.trim(),
            },
          ]),
        ),
      );
      const keys = ["input", "cacheRead", "output"];
      const linesOk = keys.every((k) => rows[k]?.v === fmtUsd(want.lines[k]));
      const ratesOk = keys.every((k) => rows[k]?.t.endsWith(`× ${rate(want.rate[k])}`));
      check(
        card === want.usd && bdTotal === want.usd && linesOk && ratesOk,
        `cost: hosted ${want.model} $${card} = ${fmtInt(tt.inputTokens)} in × ${rate(want.rate.input)} + ${fmtInt(tt.cacheReadTokens)} cache × ${rate(want.rate.cacheRead)} + ${fmtInt(tt.outputTokens)} out × ${rate(want.rate.output)} = $${want.usd} (lines ${keys.map((k) => rows[k]?.v).join(" + ")})`,
      );
    }
    check(
      want !== null && (await page.$$(".cc-v[data-usd]")).length === 1,
      `cost: the only dollar card prices local tokens at their own model's hosted rate (${want?.model})`,
    );
    // Apples to apples: Claude rates never price Qwen4 tokens.
    const crossed = LIST_RATES.filter((r) => r.model !== want?.model)
      .map((r) => fmtUsd(Number(priceAt(tt, r).usd)))
      .filter((usd) => bodyText.includes(usd));
    check(
      crossed.length === 0 &&
        (await page.$('.cc[data-cost^="Claude"], .bd[data-model^="Claude"]')) === null,
      `cost: Qwen4 tokens are not priced at Claude rates${crossed.length ? ` (found ${crossed.join(", ")})` : ""}`,
    );
    const frontier = await page.$$eval(".fr-list li", (els) =>
      els.map((e) => ({ model: e.dataset.model, text: e.textContent.replace(/\s+/g, " ").trim() })),
    );
    const metered = new Map((data.telemetry?.frontier ?? []).map((f) => [f.model, f]));
    check(
      ["Gemini 4 Neon", "Claude Opus 5.5", "Claude Sonnet 5.5"].every((mm) =>
        frontier.some((f) => f.model === mm),
      ) &&
        frontier.every((f) => {
          if (!f.text.includes("Subscription (frontier)")) return false;
          const m = metered.get(f.model);
          const r = rateFor(data, f.model);
          if (!m) return f.text.includes("Not metered in repo") && !/\$/.test(f.text);
          return r ? f.text.includes(fmtUsd(Number(priceAt(m, r).usd))) : !/\$/.test(f.text);
        }),
      `cost: frontier strip reads "Subscription (frontier)", priced only from its own metered tokens (${frontier.map((f) => f.text).join(" | ")})`,
    );
    const note = (await page.textContent(".fr-note")).replace(/\s+/g, " ").trim();
    check(
      note.includes("Opus 5.5 $4 / $0.20 / $20") && note.includes("Sonnet 5.5 $2 / $0.10 / $10"),
      `cost: Claude rates are stated for frontier tokens only (${note})`,
    );
    check(
      (await page.$('.cost-src a[href="https://openrouter.ai/qwen/qwen4-35b-a3b"]')) !== null &&
        (await page.$(
          '.cost-src a[href^="https://platform.claude.com/docs/en/about-claude/pricing"]',
        )) !== null,
      "cost: links the hosted Qwen4 price (OpenRouter) and Anthropic's pricing page",
    );
    check(
      !(await page.$eval('details[data-key="cost-notes"]', (d) => d.open)) &&
        (await page.textContent('details[data-key="cost-notes"]')).includes(
          "reasoning tokens are already inside output",
        ),
      "cost: reasoning and cache-write notes sit in a closed disclosure",
    );

    // Roadmap: phases are disclosures, the current one open.
    const phases = await page.$$eval("details.ph", (els) =>
      els.map((d) => ({ id: d.dataset.phase, open: d.open })),
    );
    check(
      phases.length === 6 && phases.every((p) => p.open === (p.id === data.current.phase)),
      `roadmap lists F0–F5 with only ${data.current.phase} open (${phases.map((p) => `${p.id}${p.open ? "*" : ""}`).join(" ")})`,
    );
    for (const r of expectedReviews(data)) {
      const row = `.ck-review[data-wave="${r.wave}"]`;
      const reviewMark = await page.getAttribute(`${row} > .ck`, "data-status");
      const seal = (await page.textContent(`${row} .seal`)).trim();
      check(
        reviewMark === r.status && seal === (r.status === "done" ? "Sealed" : "Pending"),
        `checklist: review ${r.wave} is ${r.status} (${reviewMark}, ${seal})`,
      );
      if (r.waveStatus === null) continue;
      const waveMark = await page.getAttribute(
        `.ck-wave[data-wave="${r.wave}"] > .ck`,
        "data-status",
      );
      const want = r.waveStatus === "done" && r.status !== "done" ? "in_progress" : r.waveStatus;
      check(waveMark === want, `checklist: wave ${r.wave} is ${want} (${waveMark})`);
    }
    await page.click('details.ph[data-phase="F1"] > summary');
    check(
      await page.$eval('details.ph[data-phase="F1"]', (d) => d.open),
      "roadmap: F1 opens in one click",
    );
    const ev = '.ck-review[data-wave="1C"] .more';
    const evClosed = !(await page.$eval(ev, (d) => d.open));
    await page.click(`${ev} > summary`);
    check(
      evClosed && (await page.isVisible(`${ev} .evidence`)),
      'roadmap: review evidence opens from "Inspect details"',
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
    const counts = await page.$$eval('[data-action="filter-status"] .segctl-n', (els) =>
      els.map((e) => Number(e.textContent)),
    );
    const emptyFilter = ["in_progress", "pending"][[counts[2], counts[3]].indexOf(0)];
    if (emptyFilter) {
      await page.click(`[data-action="filter-status"][data-value="${emptyFilter}"]`);
      // An open phase with no open step stays listed as context, so no empty state renders.
      if (await page.isVisible(".plan .empty")) {
        check(true, `empty filter (${emptyFilter}) shows a way out`);
        await page.click('[data-action="clear-filters"]');
      } else {
        const matching = await page.$$eval(
          ".ck-list .ck-row:not(.is-context)",
          (els) => els.length,
        );
        check(
          matching === 0,
          `empty filter (${emptyFilter}) lists only context rows (${matching})`,
        );
        await page.click('[data-action="filter-status"][data-value="all"]');
      }
    } else {
      await page.click('[data-action="filter-status"][data-value="all"]');
    }
    const restored = await page.$$eval(".ck-list .ck-row", (els) => els.length);
    check(
      restored === allRows && restored >= 20,
      `clearing the filter restores the whole plan (${restored})`,
    );

    // Tabs.
    await page.click("#tab-crates");
    check(
      (await page.getAttribute("#tab-crates", "aria-selected")) === "true" &&
        (await page.isVisible("#crates")) &&
        !(await page.isVisible("#roadmap")),
      "tab: Crates & pipeline shows its panel only",
    );
    await page.focus("#tab-crates");
    await page.keyboard.press("ArrowRight");
    check(
      (await page.getAttribute("#tab-decisions", "aria-selected")) === "true" &&
        (await page.evaluate(() => document.activeElement.id)) === "tab-decisions",
      "tab: ArrowRight moves to Key decisions",
    );
    await page.keyboard.press("Home");
    check(
      (await page.getAttribute("#tab-roadmap", "aria-selected")) === "true",
      "tab: Home returns to Roadmap",
    );
    await page.click("#tab-crates");
    await page.click('.map-wide .cm-crate[data-phase="F4"] >> nth=0');
    check(
      (await page.getAttribute("#tab-roadmap", "aria-selected")) === "true" &&
        (await page.$eval('details.ph[data-phase="F4"]', (d) => d.open)),
      "crate block opens its phase in the roadmap",
    );
    await page.click("#tab-decisions");
    const decs = await page.$$eval(".dec", (els) => els.map((e) => e.dataset.decision));
    check(
      decs.join(",") === "rune,strangler,nightly" &&
        (await page.textContent(".decs")).includes("anomalyco/rune"),
      `decisions: Rune UI, strangler-fig drop-in, nightly drift (${decs.join(", ")})`,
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

  // Deep links reach panels inside tabs, including the pre-tabs #models anchor.
  for (const [hash, tab] of [
    ["decisions", "decisions"],
    ["models", "crates"],
  ]) {
    const { context, page } = await open(`${base}#${hash}`, MOBILE, null);
    check(
      (await page.getAttribute(`#tab-${tab}`, "aria-selected")) === "true" &&
        (await page.isVisible(`#${hash}`)),
      `#${hash} opens the ${tab} tab`,
    );
    await context.close();
  }

  // Live sync: a 30 s poll picks up a new deploy, failures keep the page and say so, then recover.
  {
    const realBody = JSON.stringify(data);
    const { context, page, errors } = await open(base, DESKTOP, null, { clock: true });
    const state = () => page.getAttribute("#sync", "data-state");
    const text = async () => (await page.textContent("#sync-text")).trim();
    const next = structuredClone(data);
    next.repo.commit = "abc1234def0";
    next.updatedAt = new Date().toISOString();
    const http = next.parity.surfaces.find((s) => s.id === "http");
    http.ported += 1;
    progressOverride = { status: 200, body: JSON.stringify(next) };
    await page.clock.runFor(31000);
    await page.waitForFunction(() => !document.getElementById("notice").hidden);
    const notice = (await page.textContent("#notice-text")).trim();
    check(
      notice.includes("abc1234def") && (await state()) === "live",
      `live: the 30 s poll picks up a new commit and says so (${notice})`,
    );
    check(
      (await page.textContent('.sc[data-surface="http"] .sc-n')).replace(/\s+/g, " ").trim() ===
        `${fmtInt(http.ported)} / ${fmtInt(data.upstreamBaseline.http)}`,
      "live: the page re-renders from the fresh progress.json",
    );
    await page.click("#notice-dismiss");
    check(await page.isHidden("#notice"), "live: the notice can be dismissed");

    progressOverride = { status: 500, body: "boom" };
    await page.click("#sync-refresh");
    await page.waitForFunction(() => document.getElementById("sync").dataset.state === "error");
    check(
      /^Offline · last synced/.test(await text()) &&
        (await page.textContent('.sc[data-surface="http"] .sc-n')).includes(fmtInt(http.ported)),
      `live: HTTP 500 keeps the last good data and reads "${await text()}"`,
    );
    progressOverride = { status: 200, body: "{ not json" };
    await page.click("#sync-refresh");
    await page.waitForFunction(() => document.getElementById("sync").dataset.state === "error");
    check((await state()) === "error", "live: malformed JSON is rejected, page unchanged");

    progressOverride = { status: 200, body: JSON.stringify({ schemaVersion: 1 }) };
    await page.click("#sync-refresh");
    await page.waitForFunction(() => document.getElementById("sync").dataset.state === "live");
    const sparse = await page.textContent("main");
    check(
      (await page.getAttribute(".tot-v", "data-total")) === "" &&
        !/undefined|NaN|\[object Object\]/.test(sparse) &&
        !zeroClaim.test(sparse),
      "live: an incomplete progress.json renders empty states, no NaN or $0",
    );
    zeroClaim.lastIndex = 0;

    progressOverride = { status: 200, body: realBody };
    await page.click("#sync-refresh");
    await page.waitForFunction(() => document.getElementById("sync").dataset.state === "live");
    await page.waitForFunction(
      (t) => document.querySelector(".tot-v")?.dataset.total === t,
      fmt1(expected.overall),
    );
    check(/^Live · synced just now$/.test(await text()), `live: recovers to "${await text()}"`);
    const unexpected = errors.filter((e) => !/status of 500/.test(e));
    check(
      unexpected.length === 0,
      `live: no errors beyond the staged 500${unexpected.length ? ` (${unexpected.join(" | ")})` : ""}`,
    );
    progressOverride = null;
    await context.close();
  }

  // Without JS the prerendered page is complete: every panel shows, disclosures work natively.
  {
    const { context, page } = await open(base, MOBILE, null, { js: false });
    check(
      (await page.isVisible("#roadmap")) &&
        (await page.isVisible("#crates")) &&
        (await page.isVisible("#decisions")) &&
        !(await page.isVisible(".tablist")) &&
        (await page.getAttribute(".tot-v", "data-total")) === fmt1(expected.overall),
      "no JS: all three panels render stacked with the same total",
    );
    await page.click('details.ph[data-phase="F0"] > summary');
    check(
      await page.$eval('details.ph[data-phase="F0"]', (d) => d.open),
      "no JS: disclosures open natively",
    );
    const o = await overflow(page);
    check(o.scroll <= o.inner, `no JS: no horizontal overflow (${o.scroll} / ${o.inner})`);
    await context.close();
  }

  // file:// must render the same page from the embedded snapshot and never fetch.
  {
    const url = NodeURL.pathToFileURL(join(DIST, "index.html")).href;
    const { context, page, errors, requests } = await open(url, DESKTOP, null);
    const total = await page.getAttribute(".tot-v", "data-total");
    check(
      expected !== null && total === fmt1(expected.overall),
      `file://: renders (total ${total})`,
    );
    check(
      /^Snapshot · updated/.test((await page.textContent("#sync-text")).trim()) &&
        (await page.isHidden("#sync-refresh")) &&
        !requests.some((r) => r.url().endsWith("progress.json")),
      `file://: reads "${(await page.textContent("#sync-text")).trim()}" and does not poll`,
    );
    await page.click("#tab-decisions");
    await page.click('.dec[data-decision="rune"] .more > summary');
    check(
      await page.isVisible('.dec[data-decision="rune"] .facts'),
      "file://: tabs and disclosures work",
    );
    check(
      await page.evaluate(() => [...document.fonts].some((f) => f.status === "loaded")),
      "file://: fonts load",
    );
    check(
      errors.length === 0,
      `file://: 0 console errors${errors.length ? ` (${errors.join(" | ")})` : ""}`,
    );
    await context.close();
  }

  // Malformed or incomplete data never throws and never prints undefined, NaN or "$0".
  {
    const sandbox = NodeVM.createContext({});
    for (const f of ["model.js", "render.js"])
      NodeVM.runInContext(await readFile(join(SITE, "src", f), "utf8"), sandbox);
    const render = (raw) => {
      const model = sandbox.T3RustModel.normalize(raw);
      return {
        model,
        out: sandbox.T3RustRender.regions(model, sandbox.T3RustRender.initialState(model), {}),
      };
    };
    const withoutParity = render(Object.assign({}, data, { parity: undefined }));
    check(
      withoutParity.model.parity.overall === null &&
        withoutParity.out.total.includes('data-total=""') &&
        !/\d%/.test(withoutParity.out.total),
      "no parity block: hero shows — and no percentage",
    );
    // Once a frontier model is metered it is priced at its own rate; Qwen4 stays at Qwen4's.
    const opusTokens = { inputTokens: 1e6, cacheReadTokens: 0, outputTokens: 1e6 };
    const metered = render(
      Object.assign({}, data, {
        telemetry: Object.assign({}, data.telemetry, {
          frontier: [Object.assign({ model: "Claude Opus 5.5" }, opusTokens)],
        }),
      }),
    ).out.cost;
    const opusRow = metered.match(/<li data-model="Claude Opus 5\.5">.*?<\/li>/s)?.[0] ?? "";
    const hosted = expectedCost(data);
    check(
      opusRow.includes(`$${priceAt(opusTokens, LIST_RATES[1]).usd}`) &&
        metered.includes(`data-usd="${hosted?.usd}"`),
      `metered frontier: Opus 5.5 tokens price at Opus rates ($${priceAt(opusTokens, LIST_RATES[1]).usd}), Qwen4 stays $${hosted?.usd}`,
    );
    // A non-zero amount too small to round to a cent never reads "$0.00".
    const tiny = render(
      Object.assign({}, data, {
        telemetry: Object.assign({}, data.telemetry, {
          totals: Object.assign({}, data.telemetry.totals, {
            inputTokens: 10,
            cacheReadTokens: 10,
            outputTokens: 10,
          }),
        }),
      }),
    ).out.cost;
    zeroClaim.lastIndex = 0;
    check(
      tiny.includes("&lt;$0.01") && !zeroClaim.test(tiny),
      'tiny token counts read "<$0.01", never "$0.00"',
    );
    zeroClaim.lastIndex = 0;
    const broken = [
      null,
      [],
      "x",
      {},
      { phases: "x", parity: { surfaces: [null, 1, { id: "rpc", ported: "abc" }] } },
      { metrics: { localShare: 7, e2eChecks: "x", rustTests: { passed: "9" } } },
      {
        telemetry: { totals: { inputTokens: -5 }, passes: { "wave-9z": null } },
        pricing: { rates: [null, { model: "X" }] },
      },
      {
        current: { phase: "F9", wave: 3 },
        reviews: [null, { id: "adversarial-9z", evidence: [null, 3] }],
      },
      {
        phases: [
          {
            id: "F1",
            status: "done",
            waves: [
              {
                id: "1A",
                status: "done",
                tickets: [null, "x", { id: 5, commits: "y" }],
                review: { status: "closed", closedIn: [null], closedAt: "nope" },
              },
            ],
          },
        ],
        repo: { commit: 42 },
        updatedAt: "not a date",
      },
    ];
    const bad = [];
    for (const raw of broken) {
      try {
        const { out } = render(raw);
        const html = Object.values(out).join("");
        if (/undefined|NaN|\[object Object\]/.test(html) || zeroClaim.test(html))
          bad.push(JSON.stringify(raw).slice(0, 60));
        zeroClaim.lastIndex = 0;
      } catch (error) {
        bad.push(`${JSON.stringify(raw).slice(0, 60)} threw ${error.message}`);
      }
    }
    const brokenDrift = [
      null,
      [],
      "x",
      {},
      { baseline: 3, stable: "x", nightly: [] },
      {
        baseline: { version: 1 },
        stable: { added: "9", byKind: { rpc: null, http: { added: -1 } } },
        nightly: {
          version: null,
          byKind: "x",
          sample: { added: [1, null, "rpc:a"], removed: "x" },
        },
      },
    ];
    for (const raw of brokenDrift) {
      try {
        const html = sandbox.T3RustRender.drift(raw);
        if (/undefined|NaN|\[object Object\]/.test(html) || zeroClaim.test(html))
          bad.push(`drift ${JSON.stringify(raw).slice(0, 60)}`);
        zeroClaim.lastIndex = 0;
      } catch (error) {
        bad.push(`drift ${JSON.stringify(raw).slice(0, 60)} threw ${error.message}`);
      }
    }
    check(
      bad.length === 0,
      `malformed data: ${broken.length + brokenDrift.length} shapes render cleanly${bad.length ? ` (${bad.join(" | ")})` : ""}`,
    );

    const dir = await mkdtemp(join(NodeOS.tmpdir(), "rust-site-bad-"));
    await writeFile(join(dir, "bad.json"), "{ not json");
    const failed = NodeChildProcess.spawnSync(
      process.execPath,
      [join(SITE, "build.mjs"), "--source", join(dir, "bad.json")],
      { encoding: "utf8" },
    );
    await rm(dir, { recursive: true, force: true });
    check(
      failed.status !== 0 && NodeFS.existsSync(join(DIST, "index.html")),
      "a corrupt progress.json fails the build and leaves dist/ in place",
    );
  }

  // Static guards: no continuous animation, no gradients.
  {
    const css = await readFile(join(DIST, "styles.css"), "utf8");
    check(!/@keyframes|infinite/.test(css), "styles.css has no keyframes or infinite animations");
    check(!/gradient\(/.test(css), "styles.css has no gradients");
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
console.log(
  `\npage height (CSS px): ${Object.entries(heights)
    .map(([k, v]) => `${k} ${v}`)
    .join(", ")}`,
);
if (!args["skip-shots"]) console.log(`screenshots in ${args.out}`);
if (failures.length) {
  console.error(`\n${failures.length} check(s) failed`);
  process.exit(1);
}
