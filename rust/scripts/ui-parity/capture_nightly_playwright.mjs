#!/usr/bin/env node
// Captures the UI parity snapshot schema (and PNGs) from a running Nightly web client, so the
// baselines can be re-measured and compare_parity.py --nightly-pngs can draw composites.
//
//   node rust/scripts/ui-parity/capture_nightly_playwright.mjs --url http://localhost:5733 \
//     --baselines rust/parity/nightly_baselines.json --out /tmp/nightly-parity \
//     --environment-id <env> --thread-id <thread> [--scenario settings-general ...]
//
// Each scenario's `nightly` block in the baselines names its route and the CSS selectors that
// stand for the Rust rect keys. The chat scenarios need a thread already in the matching state.

import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

const MARKERS = ["ref=image_", "t3-context://", "[Image: "];

function parseArgs(argv) {
  const args = { scenarios: [] };
  const flags = {
    "--url": "url",
    "--baselines": "baselines",
    "--out": "out",
    "--environment-id": "environmentId",
    "--thread-id": "threadId",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (flag === "--scenario" && value) {
      args.scenarios.push(value);
      index += 1;
    } else if (flags[flag] && value) {
      args[flags[flag]] = value;
      index += 1;
    } else {
      throw new Error(`unknown or incomplete argument: ${flag}`);
    }
  }
  for (const required of ["url", "baselines", "out"]) {
    if (!args[required]) throw new Error(`--${required} is required`);
  }
  return args;
}

function routeFor(template, args) {
  return template
    .replaceAll("{environmentId}", args.environmentId ?? "")
    .replaceAll("{threadId}", args.threadId ?? "");
}

// Runs in the page: rects for the selectors, visible texts, settings sections and leaks.
function measure({ selectors, markers }) {
  const rects = {};
  for (const [key, selector] of Object.entries(selectors)) {
    const element = document.querySelector(selector);
    if (!element) continue;
    const box = element.getBoundingClientRect();
    if (box.width > 0 && box.height > 0) rects[key] = [box.x, box.y, box.width, box.height];
  }
  const visible = (element) =>
    element && (element.checkVisibility ? element.checkVisibility() : element.offsetParent !== null);
  const texts = [];
  const seen = new Set();
  const leaks = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent.trim();
    if (!text || !visible(node.parentElement)) continue;
    if (!seen.has(text)) {
      seen.add(text);
      texts.push(text);
    }
    if (node.parentElement.closest("code, pre")) continue;
    for (const marker of markers) {
      const line = `${marker} in ${JSON.stringify(text.slice(0, 80))}`;
      if (text.includes(marker) && !leaks.includes(line)) leaks.push(line);
    }
  }
  const sections = [...document.querySelectorAll("[data-settings-section]")]
    .filter(visible)
    .map((element) => element.getAttribute("data-settings-section").replace(/^\/settings\//, ""));
  const timeline = rects.timeline;
  let overflow = 0;
  if (timeline) {
    for (const table of document.querySelectorAll("table")) {
      const box = table.getBoundingClientRect();
      overflow = Math.max(overflow, box.right - (timeline[0] + timeline[2]));
    }
  }
  return { rects, texts, sections, leaks, overflow };
}

async function capture(browser, args, scenario, spec, appearance) {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 2,
    colorScheme: appearance,
  });
  try {
    const page = await context.newPage();
    await page.goto(new URL(routeFor(spec.nightly.route, args), args.url).toString());
    if (spec.nightly.wait_for) await page.waitForSelector(spec.nightly.wait_for, { timeout: 15000 });
    await page.waitForTimeout(500);
    const found = await page.evaluate(measure, { selectors: spec.nightly.selectors ?? {}, markers: MARKERS });
    const { rects } = found;
    const stem = `${scenario}.${appearance}`;
    const snapshot = {
      scenario,
      appearance,
      viewport: [1440, 900],
      rects,
      visible_texts: found.texts,
      audit_problems: [],
      metrics: {
        modal_rect: rects.settings ?? null,
        nav_width: rects["settings/nav/scroll"]?.[2] ?? null,
        nav_row_height: rects["settings/nav/general"]?.[3] ?? null,
        nav_group_gap: null,
        nav_visible_sections: found.sections,
        header_height: (rects["settings/header"] ?? rects.header)?.[3] ?? null,
        details_card_width: rects["thread-details"]?.[2] ?? null,
        max_table_right_overflow_pt: Math.max(0, found.overflow),
        forbidden_leaks: found.leaks,
      },
    };
    const png = path.join(args.out, `${stem}.png`);
    const json = path.join(args.out, `${stem}.snapshot.json`);
    await page.screenshot({ path: png });
    await writeFile(json, `${JSON.stringify(snapshot, null, 2)}\n`);
    console.log(png);
    console.log(json);
  } finally {
    await context.close();
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  let playwright;
  try {
    playwright = await import("playwright");
  } catch {
    console.error("Playwright is not installed: npm i -D playwright && npx playwright install chromium");
    process.exit(2);
  }
  const baselines = JSON.parse(await readFile(args.baselines, "utf8"));
  const wanted = new Set(args.scenarios);
  await mkdir(args.out, { recursive: true });
  const browser = await playwright.chromium.launch();
  try {
    for (const [scenario, spec] of Object.entries(baselines.scenarios)) {
      if (!spec.nightly || (wanted.size && !wanted.has(scenario))) continue;
      for (const appearance of baselines.appearances ?? ["light", "dark"]) {
        await capture(browser, args, scenario, spec, appearance);
      }
    }
  } finally {
    await browser.close();
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
});
