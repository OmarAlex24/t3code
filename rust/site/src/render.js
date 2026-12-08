// Pure string renderers shared by build.mjs (prerender) and app.js (re-render on state change).
(function (root) {
  "use strict";

  const STATUS_LABEL = { done: "Done", in_progress: "In progress", pending: "Pending" };
  const MARK_LABEL = { done: "Closed", in_progress: "Open", pending: "Not started" };
  const MONTHS = [
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "May",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
  ];
  const NOT_METERED = "Not metered in repo";
  const FEED_VISIBLE = 5;

  function esc(v) {
    return String(v === null || v === undefined ? "" : v)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }
  const attr = esc;

  function pct(v) {
    if (v === null || v === undefined) return "—";
    if (v > 0 && v < 0.01) return "<1%";
    return Math.round(v * 100) + "%";
  }
  // One decimal below 10% so a small figure is not rounded into a bigger-looking one.
  function pct1(v) {
    if (v === null || v === undefined) return "—";
    if (v === 0) return "0%";
    if (v >= 1) return "100%";
    const n = v * 100;
    if (n < 0.1) return "<0.1%";
    return (n < 10 ? n.toFixed(1) : String(Math.round(n))) + "%";
  }
  // Always one decimal, for shares where the decimal is the information (95.2%, not 95%).
  function pctd(v) {
    if (v === null || v === undefined) return "—";
    return (Math.round(v * 1000) / 10).toFixed(1).replace(/\.0$/, "") + "%";
  }
  function int(n) {
    if (n === null || n === undefined) return "—";
    return Math.round(n)
      .toString()
      .replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  }
  // Compact token counts: 91.4M, 2.70M, 840K. Exact figures ride along in title/data attributes.
  function mtok(n) {
    if (n === null || n === undefined) return "—";
    if (n >= 1e6) return (n / 1e6).toFixed(n >= 1e8 ? 0 : n >= 1e7 ? 1 : 2) + "M";
    if (n >= 1e4) return Math.round(n / 1e3) + "K";
    return int(n);
  }
  function pad(n) {
    return n < 10 ? "0" + n : String(n);
  }
  function utc(iso) {
    if (!iso) return null;
    const d = new Date(iso);
    return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]} ${d.getUTCFullYear()}, ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())} UTC`;
  }
  function utcShort(iso) {
    if (!iso) return null;
    const d = new Date(iso);
    return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]}, ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())} UTC`;
  }
  // Prerendered as an absolute UTC time; app.js rewrites [data-rel] to "12m ago" in the browser.
  function when(iso, prefix) {
    if (!iso) return "";
    return `<time datetime="${attr(iso)}" title="${attr(utc(iso))}" data-rel="${attr(prefix || "")}">${esc((prefix || "") + utcShort(iso))}</time>`;
  }
  function dur(seconds) {
    if (seconds === null || seconds === undefined) return "—";
    const m = Math.round(seconds / 60);
    if (m < 60) return `${m} min`;
    return `${Math.floor(m / 60)} h ${pad(m % 60)} min`;
  }
  function pos(v) {
    return Math.round(v * 10000) / 100 + "%";
  }
  function clamp01(v) {
    return Math.max(0, Math.min(1, v));
  }
  // A non-zero amount under half a cent reads "<$0.01", never "$0.00".
  function usd(n) {
    if (n === null || n === undefined) return "—";
    if (n > 0 && n < 0.005) return "<$0.01";
    const [whole, cents] = (Math.round(n * 100) / 100).toFixed(2).split(".");
    return "$" + whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",") + "." + cents;
  }
  // Per-1M rates as list prices are written: $4, $0.20, $0.003.
  function rate(n) {
    if (Number.isInteger(n)) return "$" + int(n);
    const places = Math.min(4, Math.max(2, (String(n).split(".")[1] || "").length));
    return "$" + n.toFixed(places);
  }
  function plural(n, one, many) {
    return `${int(n)} ${n === 1 ? one : many || one + "s"}`;
  }

  function st(status, label) {
    if (label === "")
      return `<span class="st" data-status="${attr(status)}" role="img" aria-label="${attr(STATUS_LABEL[status])}"></span>`;
    return `<span class="st" data-status="${attr(status)}">${esc(label || STATUS_LABEL[status])}</span>`;
  }
  // Checklist box: [x] closed, [~] open, [ ] not started. The label ships with it for screen readers.
  function mark(status) {
    return `<span class="ck" data-status="${attr(status)}" role="img" aria-label="${attr(MARK_LABEL[status])}"></span>`;
  }
  function meter(f, status) {
    return `<span class="meter"${status ? ` data-status="${attr(status)}"` : ""} aria-hidden="true"><span style="width:${pos(clamp01(f || 0))}"></span></span>`;
  }
  function ratioText(r) {
    if (!r) return null;
    return r.total === null ? int(r.passed) : `${int(r.passed)}/${int(r.total)}`;
  }

  // Topbar sync label before app.js takes over.
  function sync(model) {
    return model.updatedAt ? `Snapshot · updated ${esc(utcShort(model.updatedAt))}` : "Snapshot";
  }

  function now(model) {
    const p = model.current.phase;
    const w = model.current.wave;
    return `<span class="now-k">Now</span>${st(p.status === "done" ? "done" : w ? w.status : p.status, "")}<b>${esc(p.id)}${w ? ` · Wave ${esc(w.id)}` : ""}</b><span class="now-t">${esc((w && w.title) || p.title)}</span>${model.updatedAt ? `<span class="now-at">${when(model.updatedAt, "updated ")}</span>` : ""}`;
  }

  // Hero: the one figure that answers "how much of t3code runs in Rust".
  function total(model) {
    const p = model.parity;
    if (p.overall === null) {
      return `
        <p class="tot-v is-empty" data-total="">—</p>
        <p class="tot-of">${p.present ? "The everdoc baseline counts are missing, so there is no total to show." : "progress.json has no parity block yet, so there is no total to show."}</p>`;
    }
    const v = pct1(p.overall);
    return `
      <p class="tot-v" data-total="${attr(v)}">${esc(v.replace("%", ""))}<span>%</span></p>
      <p class="tot-of"><span class="tot-n"><b>${int(p.ported)}</b> / ${int(p.units)}</span> everdoc units ported and verified</p>`;
  }

  function ratioKpi(r, label, emptyNote, allNote) {
    if (!r) return { label, value: `<span class="kpi-empty">—</span>`, note: emptyNote };
    if (r.total === null)
      return { label, value: int(r.passed), note: "Passing, total not reported" };
    const all = r.total > 0 && r.passed === r.total;
    return {
      label,
      value: `${int(r.passed)}<span class="kpi-of">/${int(r.total)}</span>`,
      note: all ? allNote : `${int(r.total - r.passed)} not passing`,
      meter: r.total ? r.passed / r.total : 0,
    };
  }

  function kpis(model) {
    const m = model.metrics;
    const golden = m.golden
      ? Object.assign(ratioKpi(m.golden, "Golden vectors", "", "All match the TS output"), {
          value: int(m.golden.passed),
        })
      : ratioKpi(null, "Golden vectors", "Fixtures captured, not run yet");
    if (m.golden && m.golden.total !== null && m.golden.total !== m.golden.passed)
      golden.value = `${int(m.golden.passed)}<span class="kpi-of">/${int(m.golden.total)}</span>`;
    const items = [
      Object.assign(ratioKpi(m.rustTests, "Rust tests", "No test run reported", "All passing"), {
        key: "tests",
      }),
      Object.assign(golden, { key: "golden" }),
      Object.assign(
        ratioKpi(m.e2e, "Live E2E", "No live run reported", "TS client vs Rust server"),
        { key: "e2e" },
      ),
      m.localShare === null
        ? {
            key: "local",
            label: "Local Rust",
            value: `<span class="kpi-empty">—</span>`,
            note: "No line attribution",
          }
        : {
            key: "local",
            label: "Local Rust",
            value: esc(pctd(m.localShare)),
            note: "Lines by Qwen4 on a Mac",
            meter: m.localShare,
          },
    ];
    return items
      .map(
        (k) => `<div class="kpi" data-kpi="${attr(k.key)}">
          <dt>${esc(k.label)}</dt>
          <dd class="kpi-value">${k.value}</dd>
          <dd class="kpi-note">${esc(k.note)}</dd>
          ${typeof k.meter === "number" ? `<dd class="kpi-meter" aria-hidden="true"><span style="width:${pos(k.meter)}"></span></dd>` : ""}
        </div>`,
      )
      .join("");
  }

  function ticks(range) {
    const majors = range >= 1 ? 10 : Math.round(range * 100);
    const n = majors * 10;
    let lines = "";
    for (let i = 0; i <= n; i++) {
      const h = i % 10 === 0 ? 12 : i % 5 === 0 ? 7 : 4;
      const cls = i % 10 === 0 ? "t-major" : i % 5 === 0 ? "t-mid" : "t-minor";
      const x = i === 0 ? 0.08 : i === n ? 99.92 : (i / n) * 100;
      lines += `<line class="${cls}" x1="${x}" x2="${x}" y1="0" y2="${h}"/>`;
    }
    let nums = "";
    for (let i = 0; i <= majors; i++) {
      const v = range >= 1 ? i * 10 : i;
      nums += `<span style="left:${pos(i / majors)}">${v}${i === majors ? "%" : ""}</span>`;
    }
    return {
      svg: `<svg class="rule-ticks" viewBox="0 0 100 12" preserveAspectRatio="none" aria-hidden="true">${lines}</svg>`,
      nums: `<div class="rule-nums" aria-hidden="true">${nums}</div>`,
    };
  }

  // One scale drawn over [0, range] of the surface: segments sized by unit count, oxide where ported.
  function track(p, range, kind, zoom) {
    const labels = [];
    const segs = [];
    p.surfaces.forEach((s) => {
      if (!s.share || s.start >= range) return;
      const a = s.start;
      const b = Math.min(s.start + s.share, range);
      const width = (b - a) / range;
      const fillEnd = s.start + s.share * (s.fraction || 0);
      const fill = clamp01((fillEnd - a) / (b - a));
      const size =
        width >= 0.3
          ? "is-xwide is-huge"
          : width >= 0.1
            ? "is-xwide"
            : width >= 0.03
              ? "is-wide"
              : width >= 0.015
                ? "is-narrow"
                : "is-tiny";
      const title = `${s.label}: ${int(s.ported)} of ${int(s.total)} ported`;
      labels.push(
        `<span class="rule-label ${size}" style="left:${pos(a / range)};width:${pos(width)}" title="${attr(title)}"><b>${esc(s.short)}</b><span>${int(s.ported)} / ${int(s.total)}</span></span>`,
      );
      segs.push(
        `<span class="seg" data-surface="${attr(s.id)}" data-status="${attr(s.status)}" style="left:${pos(a / range)};width:${pos(width)}" title="${attr(title)}"><span class="seg-fill" style="width:${pos(fill)}"></span></span>`,
      );
    });
    const t = ticks(range);
    const needle = clamp01(p.overall / range);
    return `<div class="rule-track is-${kind}">
        <div class="rule-labels" aria-hidden="true">${labels.join("")}</div>
        <div class="rule-bar">${segs.join("")}${zoom ? `<span class="rule-frame" style="width:${pos(zoom)}" aria-hidden="true"></span>` : ""}</div>
        <span class="rule-needle" style="left:${pos(needle)}" aria-hidden="true">${kind === "loupe" ? `<span class="needle-tag">${esc(pct1(p.overall))}</span>` : ""}</span>
        ${t.svg}
        ${t.nums}
      </div>`;
  }

  function gauge(model) {
    const p = model.parity;
    if (p.overall === null)
      return `<p class="gauge-empty">The surface scale appears once progress.json carries a parity block and the everdoc baseline.</p>`;
    // Zoom so the needle sits in the right half of the loupe.
    const range = [0.05, 0.1, 0.2, 0.5].find((r) => p.overall <= r * 0.75) || 1;
    const summary = p.surfaces
      .filter((s) => s.inTotal)
      .map((s) => `${s.label} ${int(s.ported)} of ${int(s.total)}`)
      .join(", ");
    return `
      <div class="gauge" role="img" aria-label="${attr(`${pct1(p.overall)} of t3code ported: ${int(p.ported)} of ${int(p.units)} units. ${summary}.`)}">
        <p class="rule-k"><span>All of t3code · ${int(p.units)} units in ${p.surfaces.filter((s) => s.inTotal).length} surfaces</span><span class="legend"><span class="lg-sw" data-status="done"></span>Ported<span class="lg-sw"></span>Not yet</span></p>
        ${track(p, 1, "main", range < 1 ? range : null)}
        ${
          range < 1
            ? `<svg class="loupe-link" viewBox="0 0 100 10" preserveAspectRatio="none" aria-hidden="true"><path d="M0 0 L0 10 M${range * 100} 0 L100 10"/></svg>
        <p class="rule-k is-loupe"><span><b>×${Math.round(1 / range)}</b> the first ${Math.round(range * 100)}% of the scale</span></p>
        ${track(p, range, "loupe")}`
            : ""
        }
      </div>`;
  }

  function evTitle(e) {
    if (e.kind === "now") {
      const p = e.phase;
      const w = e.wave;
      return `<b>${esc(p.id)}${w ? ` · Wave ${esc(w.id)}` : ""}</b> ${esc((w && w.title) || p.title)}`;
    }
    if (e.kind === "review")
      return `<b>Review ${esc(e.wave.id)} sealed</b> ${e.review.adversarial ? "adversarial review" : "review"}`;
    if (e.kind === "wave") return `<b>Wave ${esc(e.wave.id)} merged</b> ${esc(e.wave.title || "")}`;
    return `<b>${esc(e.phase.id)} sealed</b> ${esc(e.phase.title)}`;
  }

  function evMeta(e) {
    const sum = (list, key) =>
      list.reduce((a, t) => {
        const r = t[key];
        if (!r) return a;
        return {
          passed: (a ? a.passed : 0) + r.passed,
          total:
            a && a.total === null ? null : r.total === null ? null : (a ? a.total : 0) + r.total,
        };
      }, null);
    if (e.kind === "now") {
      const w = e.wave;
      if (!w) return `${STATUS_LABEL[e.phase.status]} · not cut into waves yet`;
      if (!w.tickets.length) return `${STATUS_LABEL[w.status]} · tickets not cut yet`;
      const next = w.tickets.find((t) => t.status !== "done");
      const done = w.tickets.filter((t) => t.status === "done").length;
      return [
        next ? `${esc(next.id)} ${esc(STATUS_LABEL[next.status].toLowerCase())}` : null,
        `${done} of ${plural(w.tickets.length, "ticket")} merged`,
      ]
        .filter(Boolean)
        .join(" · ");
    }
    if (e.kind === "review") {
      const r = e.review;
      return [
        r.closed === null ? null : `${r.p0 || 0} P0 + ${r.p1 || 0} P1 closed`,
        r.commits.length ? plural(r.commits.length, "commit") : null,
        r.fixes.length ? plural(r.fixes.length, "fix ticket") : null,
      ]
        .filter(Boolean)
        .join(" · ");
    }
    if (e.kind === "wave") {
      const tests = sum(e.wave.tickets, "tests");
      const golden = sum(e.wave.tickets, "golden");
      return [
        plural(e.wave.tickets.length, "ticket"),
        tests ? `${ratioText(tests)} tests` : null,
        golden ? `${ratioText(golden)} golden` : null,
      ]
        .filter(Boolean)
        .join(" · ");
    }
    return plural(e.phase.deliverables.length, "deliverable");
  }

  function evRow(e) {
    const side = [
      e.commit
        ? `<code class="sha${e.head ? " is-head" : ""}" title="${attr(e.head ? "Head commit of progress.json" : "Closing commit")}">${esc(e.commit)}</code>`
        : "",
      e.at ? when(e.at) : "",
    ].join("");
    return `<li class="ev" data-kind="${attr(e.kind)}" data-status="${attr(e.status)}">
        <span class="ev-mark" aria-hidden="true"></span>
        <div class="ev-main">
          <p class="ev-title">${e.kind === "now" ? `<span class="now-k">Now</span>` : ""}${evTitle(e)}</p>
          <p class="ev-meta">${evMeta(e)}</p>
        </div>
        ${side ? `<p class="ev-side">${side}</p>` : ""}
      </li>`;
  }

  function activity(model) {
    const log = model.activity;
    if (!log.length)
      return `<p class="empty">No wave has closed yet. The log fills in as progress.json records them.</p>`;
    const head = log.slice(0, FEED_VISIBLE);
    const rest = log.slice(FEED_VISIBLE);
    return `<ol class="feed">${head.map((e) => evRow(e)).join("")}</ol>${
      rest.length
        ? `<details class="more feed-more" data-key="feed-more"><summary>Earlier · ${rest.length} more</summary><ol class="feed">${rest.map((e) => evRow(e)).join("")}</ol></details>`
        : ""
    }`;
  }

  function ledger(model) {
    const p = model.parity;
    const started = p.surfaces.filter((s) => s.ported);
    const totalled = p.surfaces.filter((s) => s.inTotal);
    const beside = p.surfaces.filter((s) => !s.inTotal);
    const rest = p.surfaces.filter((s) => !s.ported);
    const card = (
      s,
    ) => `<li class="sc" data-surface="${attr(s.id)}" data-status="${attr(s.status)}">
        <p class="sc-k">${st(s.status, "")}${esc(s.chip || s.label)}</p>
        <p class="sc-n"><b>${int(s.ported)}</b><span class="of"> / ${int(s.total)}</span></p>
        <p class="sc-bar">${meter(s.fraction, s.status)}<span class="sc-pct">${esc(pct1(s.fraction))}</span></p>
      </li>`;
    const chip = (s) =>
      `<li class="chip" data-surface="${attr(s.id)}" data-status="${attr(s.status)}"><span>${esc(s.chip || s.label)}</span> <span class="chip-n"><b>${int(s.ported)}</b><span class="of"> / ${int(s.total)}</span></span></li>`;
    const fx = p.complete
      ? `<p class="formula"><span class="fx-k">Total</span> = (${totalled.map((s) => int(s.ported)).join(" + ")}) ÷ (${totalled.map((s) => int(s.total)).join(" + ")}) = ${int(p.ported)} ÷ ${int(p.units)} = <b data-ledger-total="${attr(pct1(p.overall))}">${esc(pct1(p.overall))}</b></p>${
          beside.length
            ? `<p class="formula-note dim">Shown beside the total, never added to it: ${beside.map((s) => `${esc(s.label.toLowerCase())} (${int(s.ported)} / ${int(s.total)})`).join(", ")}. Each is verified only through a surface the total already counts.</p>`
            : ""
        }`
      : `<p class="formula">The total needs every surface count; one or more is missing.</p>`;
    const criteria = `<ul class="crit">${p.surfaces
      .map(
        (s) =>
          `<li><b>${esc(s.label)}</b> ${esc(s.criterion)}${s.note ? ` <span class="dim">${esc(s.note)}</span>` : ""}</li>`,
      )
      .join("")}</ul>`;
    const ex = p.excluded.length
      ? `<p><b>Not counted yet.</b> ${esc(
          p.excluded
            .map((e) => `${int(e.count)} ${e.label}`)
            .join(", ")
            .replace(/, ([^,]*)$/, " and $1"),
        )}. everdoc lists them, but the synced baseline does not track them.${p.overall !== null ? ` Counting them would give ${int(p.ported)} ÷ ${int(p.units + p.excludedUnits)} = ${esc(pct1(p.ported / (p.units + p.excludedUnits)))}.` : ""}</p>`
      : "";
    const b = p.baseline;
    const base = b
      ? `<p><b>Baseline.</b> everdoc ${b.ref ? `${esc(b.ref)} ` : ""}${b.channel ? `(${esc(b.channel)}) ` : ""}at <code>${esc(b.commit || "")}</code>, synced ${esc(utc(b.fetchedAt) || "at an unknown time")}${b.stale ? ", marked stale" : ""}.${b.hashMatches === false ? " The parity counts were measured against an older baseline." : ""}</p>`
      : "";
    return `${started.length ? `<ul class="sc-grid">${started.map(card).join("")}</ul>` : `<p class="empty">No surface has a ported unit yet.</p>`}
      ${rest.length ? `<div class="rest"><p class="rest-k">${st("pending", "")}Not started · ${int(rest.reduce((n, s) => n + (s.total || 0), 0))} units</p><ul class="chips">${rest.map(chip).join("")}</ul></div>` : ""}
      <details class="more" data-key="ledger-how"><summary>How the total is counted</summary>
        <div class="more-body">
          ${fx}
          <p>Every unit weighs the same: one migration counts like one RPC or one schema. Types and codecs that nothing serves yet count as zero.</p>
          ${criteria}${ex}${base}
        </div>
      </details>`;
  }

  function blocks(model) {
    const list = model.parity.blocks;
    if (!list.length) return "";
    return list
      .map(
        (b) => `<li class="blk" data-status="${attr(b.status)}">
          <p class="blk-top">${b.phase ? `<code>${esc(b.phase)}</code>` : ""}<span class="blk-t">${esc(b.title)}</span></p>
          ${
            b.gate
              ? `<p class="blk-n"><b>${int(b.gate.passed)}</b><span class="of"> / ${int(b.gate.total)}</span></p>
          <p class="blk-g">${esc(b.gate.label)}</p>
          ${meter(b.gate.total ? b.gate.passed / b.gate.total : 0, b.status)}`
              : `<p class="blk-g">${st(b.status)}</p>`
          }
        </li>`,
      )
      .join("");
  }

  function cost(model) {
    const c = model.cost;
    const q = c.qwen;
    const e = q.equivalent;
    const phase = c.phases.length
      ? `Phase${c.phases.length > 1 ? "s" : ""} ${c.phases.join(", ")}`
      : null;
    const name = q.model ? q.model.replace(/-.*$/, "") : "Local";
    const fixed = (n) => (Math.round(n * 100) / 100).toFixed(2);
    const card = (key, value, label, sub) =>
      `<li class="cc" data-cost="${attr(key)}">
        ${value}
        <p class="cc-k">${label}</p>
        <p class="cc-s">${sub}</p>
      </li>`;
    const cards =
      card(
        "local",
        `<p class="cc-v" data-tokens="${attr(q.volume === null ? "" : q.volume)}" title="${attr(`${int(q.volume)} tokens`)}">${esc(mtok(q.volume))}<span class="cc-u"> tokens</span></p>`,
        `Local Mac · ${esc(name)}`,
        `${int(q.volume)} in + cache + out`,
      ) +
      (e
        ? card(
            "hosted",
            `<p class="cc-v" data-usd="${attr(fixed(e.total))}">${esc(usd(e.total))}</p>`,
            `Hosted ${esc(name)} API eq.`,
            `Same model, hosted list price`,
          )
        : card(
            "hosted",
            `<p class="cc-v is-empty">—</p>`,
            `Hosted ${esc(name)} API eq.`,
            "No hosted rate on file for this model",
          ));
    const LINES = [
      ["input", "Input"],
      ["cacheRead", "Cache read"],
      ["output", "Output"],
    ];
    const breakdown = e
      ? `<div class="bd" data-model="${attr(e.model)}">
          <p class="bd-k">${phase ? `${esc(phase)} · ` : ""}hosted ${esc(name)} rates, per 1M tokens</p>
          <ul class="bd-list">${LINES.map(
            ([k, label]) => `<li class="bd-row" data-line="${k}">
              <span class="bd-l">${label}</span>
              <span class="bd-t" title="${attr(`${int(q.tokens[k])} tokens`)}">${esc(mtok(q.tokens[k]))}<span class="bd-x"> × ${rate(e.rate[k])}</span></span>
              <span class="bd-bar">${meter(e.total ? e.lines[k] / e.total : 0)}</span>
              <span class="bd-v">${esc(usd(e.lines[k]))}</span>
            </li>`,
          ).join("")}</ul>
          <p class="bd-total"><span>Total at hosted ${esc(name)} rates</span><b data-total-usd="${attr(fixed(e.total))}">${esc(usd(e.total))}</b></p>
        </div>`
      : "";
    const frontier = c.frontier
      .map((f) => {
        let eq = `<span class="nm">${NOT_METERED}</span>`;
        if (f.equivalent)
          eq = `<b>${esc(usd(f.equivalent.total))}</b> <span class="nm">at ${esc(f.model)} rates</span>`;
        else if (f.tokens) eq = `<span class="nm">Metered, no API rate on file</span>`;
        return `<li data-model="${attr(f.model)}"><span class="fr-name">${esc(f.model)}</span><span class="badge">Subscription (frontier)</span><span class="fr-eq">${eq}</span></li>`;
      })
      .join("");
    const claude = c.frontierRates.map(
      (r) =>
        `${esc(r.model.replace(/^Claude /, ""))} ${rate(r.input)} / ${rate(r.cacheRead)} / ${rate(r.output)}`,
    );
    const links = [e && e.rate, c.frontierRates[0]]
      .filter((r) => r && r.url)
      .map((r) => `<a href="${attr(r.url)}" rel="noopener">${esc(r.source || r.model)}</a>`);
    const passes = model.telemetry.passes;
    const passTable = passes.length
      ? `<div class="tbl-scroll"><table class="passes">
          <thead><tr><th scope="col">Pass</th><th scope="col">Tickets</th><th scope="col">Tokens</th><th scope="col">Cache hit</th><th scope="col">Wall</th></tr></thead>
          <tbody>${passes
            .map((p) => {
              const vol =
                p.input === null || p.cacheRead === null || p.output === null
                  ? null
                  : p.input + p.cacheRead + p.output;
              return `<tr><th scope="row">${esc(p.label)}</th><td>${int(p.tickets)}</td><td title="${attr(int(vol))}">${esc(mtok(vol))}</td><td>${esc(pctd(p.hit))}</td><td>${esc(dur(p.wallSeconds))}</td></tr>`;
            })
            .join("")}</tbody>
        </table></div>`
      : "";
    if (q.volume === null && !c.frontier.some((f) => f.tokens))
      return `<p class="empty">progress.json has no token totals to price yet.</p>`;
    return `
      <div class="cost-top">
        <ul class="cc-grid">${cards}</ul>
        ${breakdown}
      </div>
      <div class="fr">
        <ul class="fr-list">${frontier}</ul>
        <p class="fr-note">${claude.length ? `${claude.join(" and ")} per 1M apply once their tokens are metered. ` : ""}Boat runs are billed separately.</p>
      </div>
      ${links.length ? `<p class="cost-src">Rates: ${links.join(" · ")}. USD, a reference figure, not a bill.</p>` : ""}
      <div class="more-row">
        <details class="more" data-key="cost-notes"><summary>Reasoning &amp; cache writes</summary>
          <div class="more-body">
            ${q.tokens.reasoning !== null ? `<p>The ${int(q.tokens.reasoning)} reasoning tokens are already inside output (<code>pi</code> reports them as a subset), so they are not charged twice.</p>` : ""}
            <p>Cache writes are not recorded in telemetry and are left out. Electricity and hardware for local inference are not metered.</p>
          </div>
        </details>
        ${passTable ? `<details class="more" data-key="cost-passes"><summary>Tokens by pass</summary><div class="more-body">${passTable}</div></details>` : ""}
      </div>`;
  }

  // The plan as a tree: phase → (deliverables | waves → tickets, reviews → fix tickets).
  function planTree(model) {
    const ticketNode = (t) => ({ kind: "ticket", status: t.status, t, children: [] });
    return model.phases.map((p) => {
      const children = p.deliverables.map((d) => ({
        kind: "deliv",
        status: d.status,
        d,
        children: [],
      }));
      p.waves.forEach((w) => {
        children.push({ kind: "wave", status: w.display, w, children: w.tickets.map(ticketNode) });
        if (w.review)
          children.push({
            kind: "review",
            status: w.review.status,
            r: w.review,
            w,
            children: w.review.fixes.map(ticketNode),
          });
      });
      return { kind: "phase", status: p.status, p, children };
    });
  }

  function prune(node, status) {
    const kids = node.children.map((c) => prune(c, status)).filter(Boolean);
    const self = status === "all" || node.status === status;
    if (!self && !kids.length) return null;
    return Object.assign({}, node, { children: kids, context: !self });
  }

  function walk(nodes, fn) {
    nodes.forEach((n) => {
      fn(n);
      walk(n.children, fn);
    });
  }

  function counts(model) {
    const c = { all: 0, done: 0, in_progress: 0, pending: 0 };
    walk(planTree(model), (n) => {
      if (n.kind === "phase" && n.children.length) return;
      c.all++;
      c[n.status]++;
    });
    return c;
  }

  function pips(p) {
    if (!p.steps.total) return "";
    const marks = [];
    for (let i = 0; i < p.steps.total; i++) {
      const s =
        i < p.steps.done ? "done" : i < p.steps.done + p.steps.active ? "in_progress" : "pending";
      marks.push(`<span class="pip" data-status="${s}"></span>`);
    }
    return `<span class="pips" aria-hidden="true">${marks.join("")}</span>`;
  }

  function stepsText(p) {
    if (!p.steps.total) return "Not cut into steps yet";
    return `${p.steps.done} of ${plural(p.steps.total, "step")} closed${p.steps.active ? ` · ${p.steps.active} open` : ""}`;
  }

  function reviewEvidence(r) {
    if (!r.evidence.length && !r.commits.length) return "";
    return `<details class="more is-inline" data-key="${attr(`evidence-${r.id}`)}"><summary>Inspect details</summary>
        <div class="more-body">
          ${r.evidence.length ? `<ul class="evidence">${r.evidence.map((e) => `<li>${esc(e)}</li>`).join("")}</ul>` : ""}
          ${r.commits.length ? `<p class="commits">${r.commits.map((c) => `<code>${esc(c)}</code>`).join("")}</p>` : ""}
        </div>
      </details>`;
  }

  function reviewLine(r) {
    return r.status === "done"
      ? `${r.p0 || 0} P0 + ${r.p1 || 0} P1 closed${r.commits.length ? ` · ${plural(r.commits.length, "commit")}` : ""}`
      : `Runs against Wave ${r.wave || ""} before it closes`;
  }

  function row(n, model) {
    const ctx = n.context ? " is-context" : "";
    if (n.kind === "deliv")
      return `<li class="ck-row${ctx}" data-kind="deliv" data-status="${attr(n.status)}">${mark(n.status)}<span class="ck-t">${esc(n.d.title)}</span></li>`;
    if (n.kind === "wave") {
      const w = n.w;
      const sub =
        w.display !== w.status && w.review
          ? `merged · awaiting review ${w.id}`
          : w.tickets.length
            ? plural(w.tickets.length, "ticket")
            : "tickets not cut yet";
      return `<li class="ck-row ck-wave${ctx}" data-kind="wave" data-wave="${attr(w.id)}" data-status="${attr(n.status)}">${mark(n.status)}<span class="ck-id">Wave ${esc(w.id)}</span><span class="ck-t">${esc(w.title || "")}</span><span class="ck-r">${esc(sub)}</span></li>`;
    }
    if (n.kind === "review") {
      const r = n.r;
      return `<li class="ck-row ck-review${ctx}" data-kind="review" data-wave="${attr(r.wave || "")}" data-status="${attr(n.status)}">${mark(n.status)}<span class="ck-id">Review ${esc(r.wave || "")}</span><span class="ck-t"><span class="seal" data-status="${attr(r.status)}">${r.status === "done" ? "Sealed" : "Pending"}</span>${esc(reviewLine(r))}</span>${reviewEvidence(r)}</li>`;
    }
    const t = n.t;
    const worker = t.worker ? model.workers.find((w) => w.id === t.worker) : null;
    const result = ratioText(t.golden) || ratioText(t.tests);
    const facts = [
      t.crate ? ["Crate", `<code>${esc(t.crate)}</code>`] : null,
      t.worker
        ? [
            "Lane",
            `<code>${esc(t.worker)}</code>${worker ? ` <span class="dim">${esc(worker.model)}</span>` : ""}`,
          ]
        : null,
      t.golden ? ["Golden", esc(ratioText(t.golden))] : null,
      t.tests ? ["Tests", esc(ratioText(t.tests))] : null,
      t.commit ? ["Commit", `<code>${esc(t.commit)}</code>`] : null,
    ].filter(Boolean);
    const head = `${mark(n.status)}<span class="ck-id">${esc(t.id)}</span><span class="ck-t">${esc(t.title || "Untitled ticket")}</span>${result ? `<span class="ck-r" title="${t.golden ? "Golden vectors" : "Tests"}">${esc(result)}</span>` : ""}`;
    if (!facts.length)
      return `<li class="ck-row ck-ticket${ctx}" data-kind="ticket" data-status="${attr(n.status)}">${head}</li>`;
    return `<li class="ck-row ck-ticket${ctx}" data-kind="ticket" data-status="${attr(n.status)}"><details data-key="${attr(`ticket-${t.id}`)}"><summary>${head}</summary><dl class="ck-facts">${facts.map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join("")}</dl></details></li>`;
  }

  function rows(nodes, model) {
    return nodes
      .map((n) => row(n, model) + (n.children.length ? rows(n.children, model) : ""))
      .join("");
  }

  function plan(model, state) {
    const c = counts(model);
    const statusBtns = [
      ["all", "All", c.all],
      ["done", "Closed", c.done],
      ["in_progress", "Open", c.in_progress],
      ["pending", "Not started", c.pending],
    ];
    const filters = `<div class="segctl" role="group" aria-label="Filter steps by status">${statusBtns
      .map(
        ([v, l, n]) =>
          `<button type="button" data-action="filter-status" data-value="${attr(v)}" aria-pressed="${state.status === v}">${esc(l)}<span class="segctl-n">${n}</span></button>`,
      )
      .join("")}</div>`;
    const groups = planTree(model)
      .map((g) => prune(g, state.status))
      .filter(Boolean);
    if (!groups.length) {
      const label = { done: "closed", in_progress: "open", pending: "not started" }[state.status];
      return `${filters}<div class="empty"><p>No step is ${esc(label)} right now.</p><button type="button" class="btn" data-action="clear-filters">Show the whole plan</button></div>`;
    }
    const focus = state.focus;
    return `${filters}<div class="phases">${groups
      .map((g) => {
        const p = g.p;
        const open = state.status === "all" ? p.id === focus : g.children.length > 0;
        const current = p.id === model.current.phase.id;
        return `<details class="ph${g.context ? " is-context" : ""}" data-phase="${attr(p.id)}" data-status="${attr(p.status)}" data-key="${attr(`phase-${p.id}`)}"${open ? " open" : ""}>
          <summary>
            ${mark(p.status)}<span class="ph-id">${esc(p.id)}</span><span class="ph-t">${esc(p.title)}</span>${current ? `<span class="badge is-now">Current</span>` : ""}
            <span class="ph-steps">${pips(p)}<span class="ph-n">${esc(stepsText(p))}</span></span>
          </summary>
          <div class="ph-body">
            <p class="ph-sum">${esc(p.summary)}</p>
            ${g.children.length ? `<ul class="ck-list">${rows(g.children, model)}</ul>` : ""}
            <p class="ph-foot">${pct(p.share)} planning estimate${p.crates.length ? ` · ${p.crates.map((x) => `<code>${esc(x)}</code>`).join(" ")}` : ""}${p.commit ? ` · <code>${esc(p.commit)}</code>` : ""}</p>
          </div>
        </details>`;
      })
      .join("")}</div>`;
  }

  const MAP = {
    wide: {
      w: 960,
      label: 168,
      gap: 8,
      rowH: 62,
      font: 13,
      sub: 10.5,
      pad: 16,
      showLayers: true,
      showReplaces: true,
    },
    narrow: {
      w: 350,
      label: 0,
      gap: 6,
      rowH: 54,
      font: 10,
      sub: 9.5,
      pad: 8,
      showLayers: false,
      showReplaces: false,
      markInline: true,
    },
  };

  function crateMap(model, state, mode) {
    const m = MAP[mode];
    const focus = model.current.phase.id;
    const cols = 3;
    const rowsN = model.layers.length;
    const gridW = m.w - m.label;
    const colW = (gridW - m.gap * (cols - 1)) / cols;
    const h = rowsN * m.rowH + (rowsN - 1) * m.gap;
    let out = "";
    if (m.showLayers) {
      model.layers.forEach((name, r) => {
        const y = r * (m.rowH + m.gap);
        out += `<g class="cm-layer"><line x1="0" x2="${m.label - 20}" y1="${y + 0.5}" y2="${y + 0.5}"/><text x="0" y="${y + 22}">${esc(name)}</text></g>`;
      });
    }
    model.crates.forEach((c) => {
      const x = m.label + c.col * (colW + m.gap);
      const y = c.row * (m.rowH + m.gap);
      const w = c.colSpan * colW + (c.colSpan - 1) * m.gap;
      const bh = c.rowSpan * m.rowH + (c.rowSpan - 1) * m.gap;
      const sub = m.showReplaces && c.replaces ? `${c.phase} · ${c.replaces}` : c.phase;
      const label = `${c.label}, phase ${c.phase}, ${STATUS_LABEL[c.status]}${c.replaces ? ", replaces " + c.replaces : ""}. Open ${c.phase} in the roadmap.`;
      const nameY = y + m.pad + m.font * 0.62;
      const subY = nameY + m.sub * 1.9;
      const markPos = m.markInline
        ? { x: x + m.pad, y: subY - 7 }
        : { x: x + w - m.pad - 7, y: y + m.pad - 1 };
      const subX = m.markInline ? x + m.pad + 12 : x + m.pad;
      out += `<g class="cm-crate" data-status="${attr(c.status)}" data-focus="${c.phase === focus}" data-action="focus" data-phase="${attr(c.phase)}" role="button" tabindex="0" aria-label="${attr(label)}">
        <rect x="${x + 0.5}" y="${y + 0.5}" width="${w - 1}" height="${bh - 1}" rx="4"/>
        <rect class="cm-mark" x="${markPos.x + 0.5}" y="${markPos.y + 0.5}" width="7" height="7" rx="1"/>
        <text class="cm-name" x="${x + m.pad}" y="${nameY}" font-size="${m.font}">${esc(c.label)}</text>
        <text class="cm-sub" x="${subX}" y="${subY}" font-size="${m.sub}">${esc(sub)}</text>
      </g>`;
    });
    return `<svg class="cm cm-${mode}" viewBox="0 0 ${m.w} ${h}" width="${m.w}" height="${h}" role="group" aria-label="Rust workspace crates by layer">${out}</svg>`;
  }

  function pipeline(model) {
    const t = model.telemetry;
    const l = t.lines;
    const workers = model.workers;
    const sample = workers.find((w) => w.local) || workers[0];
    const byRole = {};
    model.pipeline.forEach((s) => {
      byRole[s.role] = s;
    });
    const qName = sample ? sample.model : byRole.workers ? byRole.workers.model : "Local workers";
    const oName = byRole.foreman ? byRole.foreman.model : "Foreman";
    const nName = byRole.architect ? byRole.architect.model : "Architect";
    const bar =
      l.attributed === null
        ? `<p class="empty">progress.json does not attribute Rust lines to models yet.</p>`
        : `<div class="attr">
          <p class="attr-k"><span>Rust lines in the crates, by model</span><b>${int(l.attributed)}</b></p>
          <div class="attr-bar" role="img" aria-label="${attr(`${qName}: ${int(l.workers)} lines, ${pctd(l.workerShare)}. ${oName}: ${int(l.coordinator)} lines, ${pctd(1 - l.workerShare)}. ${nName}: none attributed.`)}">
            <span class="attr-q" style="width:${pos(l.workerShare)}"></span><span class="attr-o" style="width:${pos(1 - l.workerShare)}"></span>
          </div>
          <ul class="attr-legend">
            <li><span class="sw sw-q"></span>${esc(qName)} <b>${esc(pctd(l.workerShare))}</b></li>
            <li><span class="sw sw-o"></span>${esc(oName.replace(/^Claude /, ""))} <b>${esc(pctd(1 - l.workerShare))}</b></li>
            ${l.generated !== null ? `<li class="dim">+${int(l.generated)} generated (SQLite migrations), not in the bar</li>` : ""}
          </ul>
        </div>`;
    const closed = model.reviews.filter((r) => r.status === "done");
    const open = model.reviews.filter((r) => r.status !== "done");
    const subscription = `<span class="badge">Subscription</span><span class="nm">${NOT_METERED}</span>`;
    const card = (
      role,
      name,
      sub,
      does,
      stats,
      extra,
    ) => `<li class="mdl" data-role="${attr(role)}">
        <p class="mdl-role">${esc(sub)}</p>
        <p class="mdl-name">${name}</p>
        <p class="mdl-does">${esc(does)}</p>
        <ul class="mdl-stats">${stats.map((s) => `<li>${s}</li>`).join("")}</ul>
        ${extra || ""}
      </li>`;
    const arch = byRole.architect || {};
    const fore = byRole.foreman || {};
    const work = byRole.workers || {};
    const reviewBadges = closed
      .map(
        (r) =>
          `<li class="rv" data-review="${attr(r.wave || r.id)}"><span class="st" data-status="done" role="img" aria-label="Sealed"></span>Review ${esc(r.wave || r.id)} · ${r.p0 || 0} P0 + ${r.p1 || 0} P1 closed</li>`,
      )
      .concat(
        open.map(
          (r) =>
            `<li class="rv" data-review="${attr(r.wave || r.id)}"><span class="st" data-status="pending" role="img" aria-label="Pending"></span>Review ${esc(r.wave || r.id)} · pending</li>`,
        ),
      )
      .join("");
    const evidence = closed.filter((r) => r.evidence.length);
    const archExtra = `${reviewBadges ? `<ul class="rv-list">${reviewBadges}</ul>` : ""}${
      evidence.length
        ? `<details class="more is-inline" data-key="neon-evidence"><summary>Inspect details</summary><div class="more-body">${evidence
            .map(
              (r) =>
                `<p class="ev-k">Review ${esc(r.wave || r.id)}</p><ul class="evidence">${r.evidence.map((e) => `<li>${esc(e)}</li>`).join("")}</ul>`,
            )
            .join("")}</div></details>`
        : ""
    }`;
    const cards = [
      card(
        "architect",
        esc(arch.model || nName),
        arch.label || "Architect + adversarial review",
        "Plans phases, cuts waves into tickets, then attacks each wave before it closes.",
        [
          `${plural(model.phases.length, "phase")} · ${plural(model.tickets.length, "ticket")} cut`,
          subscription,
        ],
        archExtra,
      ),
      card(
        "foreman",
        esc(fore.model || oName),
        fore.label || "Foreman + UI",
        "Writes lane skeletons, integrates worker output, owns this site and the Rune UI.",
        [
          l.coordinator === null
            ? "No lines attributed"
            : `<b>${int(l.coordinator)}</b> lines · ${esc(pctd(1 - l.workerShare))}`,
          `<b>${int(t.escalations)}</b> ${t.escalations === 1 ? "escalation" : "escalations"} · ${int(t.escalationLines)} lines taken over`,
          subscription,
        ],
      ),
      card(
        "workers",
        `${workers.length ? `<span class="mdl-x">${workers.length}×</span>` : ""}${esc(qName)}`,
        work.label || "Local workers",
        `Write the Rust for each ticket until it matches the golden fixtures${sample && sample.accelerator ? ` · ${sample.accelerator}` : ""}.`,
        [
          l.workers === null
            ? "No lines attributed"
            : `<b>${int(l.workers)}</b> lines · ${esc(pctd(l.workerShare))}`,
          t.tickets === null
            ? "No ticket telemetry"
            : `<b>${int(t.tickets)}</b> tickets in <b>${int(t.attempts)}</b> attempts · ${int(t.breakerTrips)} breaker trips`,
          t.input === null
            ? "No token telemetry"
            : `<b>${esc(mtok((t.input || 0) + (t.cacheRead || 0) + (t.output || 0)))}</b> tokens · ${esc(pctd(t.hit))} cache hit`,
          `<span class="badge is-local">Local Mac</span><span class="nm">not billed per token</span>`,
        ],
      ),
    ];
    return `${bar}<ol class="mdls">${cards.join("")}</ol>`;
  }

  function decisions(model) {
    const c = model.cadence;
    const b = model.parity.baseline;
    const ui = model.phases.find((p) => p.id === "F4");
    const drift =
      c.upstreamBehind === null ? "Not measured yet" : `${int(c.upstreamBehind)} commits behind`;
    const facts = (list) =>
      `<dl class="facts">${list.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${v}</dd></div>`).join("")}</dl>`;
    const dec = (
      key,
      kicker,
      title,
      lede,
      body,
      list,
    ) => `<article class="dec" data-decision="${attr(key)}">
        <p class="dec-k">${kicker}</p>
        <h3>${title}</h3>
        <p class="dec-lede">${lede}</p>
        <details class="more is-inline" data-key="${attr(`decision-${key}`)}"><summary>Why this choice</summary>
          <div class="more-body">${body}${facts(list)}</div>
        </details>
      </article>`;
    return [
      dec(
        "rune",
        `Native UI · F4 · ${esc(STATUS_LABEL[ui ? ui.status : "pending"].toLowerCase())}`,
        "The UI moves to anomalyco/rune",
        "A Rust UI framework with a wgpu renderer that can render any screen headless to PNG for parity checks.",
        `<p><a href="https://github.com/anomalyco/rune" rel="noopener">anomalyco/rune</a> is MIT-licensed, lays out with Taffy (Flexbox and Grid) and ships rune-kit components. One codebase reaches macOS, Windows, Linux, iOS, Android and the web.</p>
         <p>Headless mode decided it: any Rune app can render a frame to PNG, dump its element tree and take scripted input without a display, so each screen is compared against <code>apps/web</code> image to image and tree to tree.</p>
         <p>It mounts on <code>t3-client-runtime</code>, so connection and domain state stay shared and the UI stays thin. GPUI is the fallback if Rune blocks on PTY rendering or IME input.</p>`,
        [
          ["License", "MIT"],
          ["Renderer", "wgpu, GPU"],
          ["Parity check", "Headless PNG + element tree"],
          ["Fallback", "GPUI"],
        ],
      ),
      dec(
        "strangler",
        "Strangler fig · fd3 drop-in",
        "The Rust server ships before the UI",
        "A Rust t3 binary keeps the desktop backend contract, so it runs behind the real clients long before any screen is ported.",
        `<p><code>apps/desktop</code> already launches its backend as a Node entry or a native executable (<code>runtime: { kind: "executable" }</code>). The bootstrap token arrives on fd3 or stdin and readiness is proven with an HMAC-SHA256 challenge.</p>`,
        [
          ["Runner", '<code>kind: "executable"</code>'],
          ["Bootstrap", "fd3 or stdin"],
          ["Readiness", "HMAC-SHA256 proof"],
          ["First live slice", "Wave 1C"],
        ],
      ),
      dec(
        "nightly",
        "Nightly · everdoc drift",
        `Every ${esc(c.nightlyEveryHours)} hours, without LLM tokens`,
        "A scheduled run builds, tests and replays golden vectors, then re-reads everdoc so upstream drift shows up in the ledger.",
        `<p>It re-reads everdoc&rsquo;s stable and nightly <code>snapshot.json</code> for t3code. Drift appears as changed denominators, counted by a script, not a model.</p>`,
        [
          [
            "Baseline",
            b ? `${esc(b.ref || "")} · <code>${esc(b.commit || "")}</code>` : "Not synced",
          ],
          ["Synced", b && b.fetchedAt ? esc(utc(b.fetchedAt)) : "Not yet"],
          ["Last nightly", c.lastNightlyAt ? esc(utc(c.lastNightlyAt)) : "Not run yet"],
          ["Upstream drift", esc(drift)],
        ],
      ),
    ].join("");
  }

  function sourceNote(model, meta) {
    const path = meta && meta.sourcePath ? meta.sourcePath : "progress.json";
    return `Data from <code>${esc(path)}</code>${model.repo.commit ? ` at <code>${esc(model.repo.commit)}</code>` : ""}${model.updatedAt ? ` · updated ${when(model.updatedAt)}` : ""} · <a href="progress.json">progress.json</a>`;
  }

  function regions(model, state, meta) {
    return {
      sync: sync(model),
      now: now(model),
      total: total(model),
      gauge: gauge(model),
      kpis: kpis(model),
      activity: activity(model),
      ledger: ledger(model),
      blocks: blocks(model),
      cost: cost(model),
      plan: plan(model, state),
      "map-wide": crateMap(model, state, "wide"),
      "map-narrow": crateMap(model, state, "narrow"),
      pipeline: pipeline(model),
      decisions: decisions(model),
      source: sourceNote(model, meta),
    };
  }

  function initialState(model) {
    return { focus: model.current.phase.id, status: "all" };
  }

  const NIGHTLY_RELEASE = "https://github.com/OmarAlex24/t3code/releases/tag/nightly-rust";
  const DRIFT_KINDS = [
    ["rpc", "RPCs"],
    ["http", "HTTP routes"],
    ["cli", "CLI commands"],
    ["mcp", "MCP tools"],
    ["ipc", "IPC channels"],
    ["routes", "Web routes"],
    ["processes", "Processes"],
    ["env", "Env vars"],
    ["migrations", "Migrations"],
    ["flows", "Flows"],
    ["schemas", "Schemas"],
  ];

  // Static at build time from rust/status/upstream-drift.json; the live poll never repaints it.
  function drift(report) {
    const r = report && typeof report === "object" && !Array.isArray(report) ? report : {};
    const count = (v) => (typeof v === "number" && Number.isFinite(v) ? v : null);
    const text = (v) => (typeof v === "string" && v ? v : null);
    const channel = (c) => (c && typeof c === "object" && !Array.isArray(c) ? c : null);
    const delta = (c) => {
      const add = count(c.added);
      const rem = count(c.removed);
      const chg = count(c.changed);
      if (add === null && rem === null) return `<p class="dr-n is-empty">—</p>`;
      if (!add && !rem && !chg) return `<p class="dr-n"><span class="dr-eq">In sync</span></p>`;
      return `<p class="dr-n"><b class="dr-add">+${int(add || 0)}</b><b class="dr-rem">−${int(rem || 0)}</b>${chg ? `<span class="dim">~${int(chg)}</span>` : ""}</p>`;
    };
    const card = (key, label, c, withDelta) => {
      const version = text(c && c.version);
      const commit = text(c && c.commit);
      return `<li class="dr" data-channel="${key}"${c && c.stale ? ' data-stale=""' : ""}>
        <p class="dr-k">${label}${c && c.stale ? ` <span class="dim">stale</span>` : ""}</p>
        ${withDelta ? delta(c || {}) : ""}
        <p class="dr-v">${version ? esc(version) : "—"}${commit ? ` <code>${esc(commit.slice(0, 7))}</code>` : ""}</p>
      </li>`;
    };
    const stable = channel(r.stable);
    const nightly = channel(r.nightly);
    const channels = [
      ["stable", stable],
      ["nightly", nightly],
    ].filter(([, c]) => c && c.byKind && typeof c.byKind === "object");
    const cell = (row) => {
      if (!row || typeof row !== "object") return `<td class="dim">—</td>`;
      const add = count(row.added) || 0;
      const rem = count(row.removed) || 0;
      if (!add && !rem) return `<td class="dim">0</td>`;
      return `<td>${add ? `<span class="dr-add">+${int(add)}</span>` : ""}${add && rem ? " " : ""}${rem ? `<span class="dr-rem">−${int(rem)}</span>` : ""}</td>`;
    };
    const kinds = channels.length
      ? `<details class="more" data-key="drift-kinds"><summary>By kind</summary><div class="more-body"><div class="tbl-scroll"><table class="passes dr-tbl">
          <thead><tr><th scope="col">Kind</th>${channels.map(([k]) => `<th scope="col">${k === "stable" ? "Stable" : "Nightly"}</th>`).join("")}</tr></thead>
          <tbody>${DRIFT_KINDS.map(
            ([k, label]) =>
              `<tr data-kind="${k}"><th scope="row">${label}</th>${channels.map(([, c]) => cell(c.byKind[k])).join("")}</tr>`,
          ).join("")}</tbody>
        </table></div></div></details>`
      : "";
    const sample =
      nightly && nightly.sample && typeof nightly.sample === "object" ? nightly.sample : {};
    const names = (list) =>
      Array.isArray(list) ? list.filter((n) => typeof n === "string").slice(0, 8) : [];
    const added = names(sample.added);
    const removed = names(sample.removed);
    const sampleList = (list, cls, sign) =>
      list
        .map((n) => `<li><span class="${cls}">${sign}</span><code>${esc(n)}</code></li>`)
        .join("");
    const samples =
      added.length || removed.length
        ? `<details class="more" data-key="drift-sample"><summary>Nightly sample</summary><div class="more-body"><ul class="dr-names">${sampleList(added, "dr-add", "+")}${sampleList(removed, "dr-rem", "−")}</ul></div></details>`
        : "";
    const baseline = channel(r.baseline);
    // Right after a baseline sync stable is the baseline; one card says so instead of two.
    const synced =
      baseline &&
      stable &&
      text(baseline.contentHash) &&
      baseline.contentHash === stable.contentHash;
    const grid = baseline
      ? `<ul class="dr-grid">${
          synced
            ? card("stable", "Baseline · everdoc stable", stable, true)
            : card("baseline", "Baseline", baseline, false) +
              card("stable", "everdoc stable", stable, true)
        }${card("nightly", "everdoc nightly", nightly, true)}</ul>`
      : `<p class="empty">No upstream drift report yet. It appears after the first scheduled everdoc check.</p>`;
    return `${grid}
      ${kinds || samples ? `<div class="more-row">${kinds}${samples}</div>` : ""}
      <p class="dr-ch">Nightly Rust builds every 3 hours on the <a href="${NIGHTLY_RELEASE}" rel="noopener">nightly-rust release</a>. Check yours with <code>t3 update --check</code>.</p>`;
  }

  root.T3RustRender = { regions, initialState, drift, esc, pct, pct1, pctd, utc };
})(typeof globalThis !== "undefined" ? globalThis : this);
