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

  // Interactions on desktop dark.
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

    await page.click('.ms[data-phase="F2"]');
    const ro = await page.textContent(".ro-title");
    check(ro.trim() === "Orchestrator", `milestone F2 updates readout (${ro.trim()})`);
    check(
      await page.isVisible('.seg[data-phase="F2"][data-focus="true"]'),
      "milestone F2 highlights its rule segment",
    );
    check(
      (await page.getAttribute('.ms[data-phase="F2"]', "aria-pressed")) === "true",
      "milestone F2 is aria-pressed",
    );

    await page.click('.map-wide .cm-crate[data-phase="F4"] >> nth=0');
    check(
      (await page.textContent(".ro-title")).trim() === "Rune Native UI",
      "crate block selects its phase",
    );

    await page.click('[data-action="filter-status"][data-value="done"]');
    const statuses = await page.$$eval(".ex-list .ex-status .st", (els) =>
      els.map((e) => e.dataset.status),
    );
    check(
      statuses.length > 0 && statuses.every((s) => s === "done"),
      `status filter done shows only done rows (${statuses.length})`,
    );
    await page.click('[data-action="filter-phase"][data-value="F2"]');
    check(await page.isVisible(".ex-empty"), "empty filter combination shows a way out");
    await page.click('[data-action="clear-filters"]');
    const all = await page.$$eval(".ex-list .ex-row", (els) => els.length);
    check(all >= 10, `clear filters restores all rows (${all})`);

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
    const kpi = await page.textContent(".kpi .kpi-value");
    const title = await page.textContent(".ro-title");
    check(
      kpi.trim().length > 0 && title.trim().length > 0,
      `file://: renders (overall ${kpi.trim()}, focus ${title.trim()})`,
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
