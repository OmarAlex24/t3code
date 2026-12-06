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
  function pad(n) {
    return n < 10 ? "0" + n : String(n);
  }
  function utc(iso) {
    if (!iso) return null;
    const d = new Date(iso);
    return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]} ${d.getUTCFullYear()}, ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())} UTC`;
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

  function st(status, label) {
    if (label === "")
      return `<span class="st" data-status="${attr(status)}" role="img" aria-label="${attr(STATUS_LABEL[status])}"></span>`;
    return `<span class="st" data-status="${attr(status)}">${esc(label || STATUS_LABEL[status])}</span>`;
  }
  // Checklist box: [x] closed, [~] open, [ ] not started. The label ships with it for screen readers.
  function mark(status) {
    return `<span class="ck" data-status="${attr(status)}" role="img" aria-label="${attr(MARK_LABEL[status])}"></span>`;
  }
  function meter(f) {
    return `<span class="meter" aria-hidden="true"><span style="width:${pos(clamp01(f || 0))}"></span></span>`;
  }

  function phaseById(model, id) {
    return model.phases.find((p) => p.id === id) || model.current.phase;
  }

  function statusPill(model) {
    const p = model.current.phase;
    const w = model.current.wave;
    const parts = [
      `<span class="pill-now">${st(p.status)}<span><b>${esc(p.id)}</b> ${esc(p.title)}${w ? ` · Wave ${esc(w.id)}` : ""}</span></span>`,
    ];
    if (model.repo.branch)
      parts.push(
        `<span><span class="pill-k">branch</span> <code>${esc(model.repo.branch)}</code></span>`,
      );
    if (model.repo.commit)
      parts.push(
        `<span><span class="pill-k">commit</span> <code>${esc(model.repo.commit)}</code></span>`,
      );
    const updated = utc(model.updatedAt);
    if (updated)
      parts.push(
        `<span><span class="pill-k">updated</span> <time datetime="${attr(model.updatedAt)}">${esc(updated)}</time></span>`,
      );
    return parts.join("");
  }

  // Hero: the one figure that answers "how much of t3code runs in Rust".
  function total(model) {
    const p = model.parity;
    const b = p.baseline;
    if (p.overall === null) {
      return `
        <p class="tot-k">Total ported and verified</p>
        <p class="tot-v is-empty" data-total="">—</p>
        <p class="tot-of">${p.present ? "The baseline counts from everdoc are missing, so there is no total to show." : "progress.json has no parity block yet, so there is no total to show."}</p>`;
    }
    const v = pct1(p.overall);
    return `
      <p class="tot-k">Total ported and verified</p>
      <p class="tot-v" data-total="${attr(v)}">${esc(v.replace("%", ""))}<span>%</span></p>
      <p class="tot-of"><b>${int(p.ported)}</b> of <b>${int(p.units)}</b> units in t3code</p>
      <p class="tot-fx"><code>Σ ported units ÷ Σ upstream units</code></p>
      <ul class="tot-parts">${totalParts(p)}</ul>
      <dl class="tot-facts">
        ${b ? `<div><dt>Baseline</dt><dd>everdoc ${esc(b.channel || "")} ${esc(b.ref || "")} · <code>${esc(b.commit || "")}</code>${b.stale ? " · stale" : ""}</dd></div>` : ""}
        <div><dt>Counts</dt><dd>Units Rust reproduces under golden tests, not effort</dd></div>
      </dl>
      <a class="tot-link" href="#ledger">See the ledger</a>`;
  }

  // Surfaces with something ported get their own line; the untouched ones are summed.
  function totalParts(p) {
    const started = p.surfaces.filter((s) => s.ported);
    const rest = p.surfaces.filter((s) => !s.ported);
    const line = (label, ported, of, status) =>
      `<li>${st(status, "")}<span class="tp-l">${esc(label)}</span><span class="tp-n"><b>${int(ported)}</b><span class="lg-of"> / ${int(of)}</span></span></li>`;
    return (
      started.map((s) => line(s.label, s.ported, s.total, s.status)).join("") +
      (rest.length
        ? line(
            `${rest.length} other surfaces`,
            0,
            rest.reduce((n, s) => n + (s.total || 0), 0),
            "pending",
          )
        : "")
    );
  }

  function ratioKpi(r, emptyNote) {
    if (!r) return { value: `<span class="kpi-empty">—</span>`, note: emptyNote };
    if (r.total === null) return { value: int(r.passed), note: "passing, total not reported" };
    return {
      value: int(r.passed),
      note: `of ${int(r.total)} · ${pct(r.total ? r.passed / r.total : 0)} passing`,
      meter: r.total ? r.passed / r.total : 0,
    };
  }

  function kpis(model) {
    const m = model.metrics;
    const lines = model.telemetry.lines;
    const open = model.reviews.filter((r) => r.status !== "done");
    const closed = model.reviews.filter((r) => r.status === "done");
    const items = [
      Object.assign(
        { label: "Rust tests passing" },
        ratioKpi(m.rustTests, "No test run reported yet"),
      ),
      Object.assign(
        { label: "Golden parity vectors" },
        ratioKpi(m.golden, "Fixtures captured in F0, not run yet"),
      ),
      lines.workerShare === null
        ? {
            label: "Qwen4 share of Rust lines",
            value: `<span class="kpi-empty">—</span>`,
            note: "No line attribution reported",
          }
        : {
            label: "Qwen4 share of Rust lines",
            value: pctd(lines.workerShare),
            note: `${int(lines.workers)} of ${int(lines.attributed)} attributed lines`,
            meter: lines.workerShare,
          },
      m.findingsClosed === null
        ? {
            label: "Review findings closed",
            value: `<span class="kpi-empty">—</span>`,
            note: "No review closed yet",
          }
        : {
            label: "Review findings closed",
            value: int(m.findingsClosed),
            note: [
              closed
                .map((r) => `${r.p0 || 0} P0 + ${r.p1 || 0} P1 in review ${r.wave || r.id}`)
                .join(", "),
              open.length ? `review ${open.map((r) => r.wave || r.id).join(", ")} pending` : "",
            ]
              .filter(Boolean)
              .join(" · "),
          },
    ];
    return items
      .map(
        (k) => `<div class="kpi">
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
      .map((s) => `${s.label} ${int(s.ported)} of ${int(s.total)}`)
      .join(", ");
    return `
      <div class="rule-top">
        <p class="rule-caption">t3code's full surface, <b>${int(p.units)} units</b> in ${p.surfaces.length} kinds. Each segment is sized by its unit count; oxide is ported and verified.</p>
        <ul class="legend" aria-label="Legend">
          <li>${st("done", "Ported")}</li><li>${st("pending", "Not ported")}</li><li><span class="lg-needle" aria-hidden="true"></span>Total</li>
        </ul>
      </div>
      <div class="gauge" role="img" aria-label="${attr(`${pct1(p.overall)} of t3code ported: ${int(p.ported)} of ${int(p.units)} units. ${summary}.`)}">
        ${track(p, 1, "main", range < 1 ? range : null)}
        ${
          range < 1
            ? `<svg class="loupe-link" viewBox="0 0 100 10" preserveAspectRatio="none" aria-hidden="true"><path d="M0 0 L0 10 M${range * 100} 0 L100 10"/></svg>
        <p class="loupe-k">×${Math.round(1 / range)} · the first ${Math.round(range * 100)}% of the scale</p>
        ${track(p, range, "loupe")}`
            : ""
        }
      </div>`;
  }

  function ledger(model) {
    const p = model.parity;
    const rows = p.surfaces
      .map(
        (s) => `<li class="lg-row" data-surface="${attr(s.id)}" data-status="${attr(s.status)}">
          <span class="lg-name">${st(s.status, "")}<span>${esc(s.label)}</span></span>
          <span class="lg-n"><b>${int(s.ported)}</b><span class="lg-of"> / ${int(s.total)}</span></span>
          <span class="lg-bar">${meter(s.fraction)}<span class="lg-pct">${esc(pct1(s.fraction))}</span></span>
          <span class="lg-crit">${esc(s.criterion)}${s.note ? `<span class="lg-note">${esc(s.note)}</span>` : ""}</span>
        </li>`,
      )
      .join("");
    const head = `<li class="lg-row lg-head" aria-hidden="true"><span>Surface</span><span>Ported</span><span>Share</span><span>Counts as ported when</span></li>`;
    const totalRow = `<li class="lg-row lg-total">
        <span class="lg-name"><span>Total</span></span>
        <span class="lg-n"><b>${int(p.ported)}</b><span class="lg-of"> / ${int(p.units)}</span></span>
        <span class="lg-bar">${meter(p.overall)}<span class="lg-pct" data-ledger-total="${attr(pct1(p.overall))}">${esc(pct1(p.overall))}</span></span>
        <span class="lg-crit">Every unit weighs the same: one migration counts like one RPC or one schema.</span>
      </li>`;
    const fx = p.complete
      ? `<p class="formula"><span class="fx-k">Total</span> = (${p.surfaces.map((s) => int(s.ported)).join(" + ")}) ÷ (${p.surfaces.map((s) => int(s.total)).join(" + ")}) = ${int(p.ported)} ÷ ${int(p.units)} = <b>${esc(pct1(p.overall))}</b></p>`
      : "";
    const ex = p.excluded.length
      ? `<p class="lg-aside"><b>Not counted yet.</b> ${esc(
          p.excluded
            .map((e) => `${int(e.count)} ${e.label}`)
            .join(", ")
            .replace(/, ([^,]*)$/, " and $1"),
        )}. everdoc lists them, but the synced baseline does not track them.${p.overall !== null ? ` Counting them would give ${int(p.ported)} ÷ ${int(p.units + p.excludedUnits)} = ${esc(pct1(p.ported / (p.units + p.excludedUnits)))}.` : ""}</p>`
      : "";
    const b = p.baseline;
    const base = b
      ? `<p class="lg-aside"><b>Baseline.</b> ${b.ref ? `${esc(b.ref)} ` : ""}${b.channel ? `(${esc(b.channel)}) ` : ""}at <code>${esc(b.commit || "")}</code>, synced ${esc(utc(b.fetchedAt) || "at an unknown time")}${b.stale ? ", marked stale" : ""}.${b.hashMatches === false ? " The parity counts were measured against an older baseline." : ""} Until Wave 1B this page showed the average of phase weights (25%), which measured the roadmap rather than the port.</p>`
      : "";
    return `<ul class="lg">${head}${rows}${totalRow}</ul>${fx}<div class="lg-asides">${ex}${base}</div>`;
  }

  function blocks(model) {
    const list = model.parity.blocks;
    if (!list.length) return "";
    return list
      .map(
        (b) => `<article class="blk" data-status="${attr(b.status)}">
          <p class="blk-top">${b.phase ? `<code>${esc(b.phase)}</code>` : ""}${st(b.status)}</p>
          <h4>${esc(b.title)}</h4>
          <p class="blk-body">${esc(b.body)}</p>
          ${
            b.gate
              ? `<div class="blk-gate">
            <p><b>${int(b.gate.passed)}</b><span class="lg-of"> / ${int(b.gate.total)}</span> <span>${esc(b.gate.label)}</span></p>
            ${meter(b.gate.total ? b.gate.passed / b.gate.total : 0)}
            ${b.gate.source ? `<p class="blk-src">${esc(b.gate.source)}</p>` : ""}
          </div>`
              : ""
          }
        </article>`,
      )
      .join("");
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
    return `${p.steps.done} of ${p.steps.total} closed${p.steps.active ? ` · ${p.steps.active} open` : ""}`;
  }

  function milestones(model, state) {
    const focus = phaseById(model, state.focus).id;
    return model.phases
      .map(
        (
          p,
        ) => `<li><button type="button" class="ms" data-action="focus" data-phase="${attr(p.id)}" data-status="${attr(p.status)}" aria-pressed="${p.id === focus}">
          <span class="ms-id">${esc(p.id)}</span>
          <span class="ms-title">${esc(p.title)}</span>
          <span class="ms-meta">${st(p.status)}</span>
          <span class="ms-steps">${pips(p)}<span class="ms-sub">${esc(stepsText(p))}</span></span>
        </button></li>`,
      )
      .join("");
  }

  function readout(model, state) {
    const p = phaseById(model, state.focus);
    const wave = p.waves.find((w) => w.display === "in_progress") || null;
    const facts = [
      ["Planning estimate", `${pct(p.share)} of effort`],
      ["Steps closed", p.steps.total ? `${p.steps.done} / ${p.steps.total}` : "—"],
      p.commit
        ? ["Commit", `<code>${esc(p.commit)}</code>`]
        : ["Open wave", wave ? esc(wave.id) : "—"],
    ];
    return `
      <div class="ro-head">
        <span class="ro-id">${esc(p.id)}</span>
        <div class="ro-titles">
          <p class="ro-title">${esc(p.title)}</p>
          ${st(p.status)}
        </div>
      </div>
      <p class="ro-summary">${esc(p.summary)}</p>
      <dl class="ro-facts">${facts.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${v}</dd></div>`).join("")}</dl>
      ${p.crates.length ? `<p class="ro-crates"><span>Crates</span>${p.crates.map((c) => `<code>${esc(c)}</code>`).join("")}</p>` : ""}`;
  }

  // The plan as a tree: phase → (deliverables | waves → tickets, reviews → fix tickets).
  function planTree(model) {
    const ticketNode = (t) => ({ kind: "ticket", status: t.status, t, children: [] });
    return model.phases.map((p) => {
      const children = p.deliverables.map((d) => ({
        kind: "deliv",
        status: d.status,
        d,
        p,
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

  function filters(model, state) {
    const c = counts(model);
    const phaseBtns = [["all", "All phases"]].concat(model.phases.map((p) => [p.id, p.id]));
    const statusBtns = [
      ["all", "All", c.all],
      ["done", "Closed", c.done],
      ["in_progress", "Open", c.in_progress],
      ["pending", "Not started", c.pending],
    ];
    return `
      <div class="segctl" role="group" aria-label="Filter by phase">${phaseBtns
        .map(
          ([v, l]) =>
            `<button type="button" data-action="filter-phase" data-value="${attr(v)}" aria-pressed="${state.phase === v}">${esc(l)}</button>`,
        )
        .join("")}</div>
      <div class="segctl" role="group" aria-label="Filter by status">${statusBtns
        .map(
          ([v, l, n]) =>
            `<button type="button" data-action="filter-status" data-value="${attr(v)}" aria-pressed="${state.status === v}">${v === "all" ? "" : `<span class="ck ck-sm" data-status="${attr(v)}"></span>`}${esc(l)}<span class="segctl-n">${n}</span></button>`,
        )
        .join("")}</div>`;
  }

  function ratioCell(r, empty, withMeter) {
    if (!r) return `<span class="ex-dim">${esc(empty)}</span>`;
    if (r.total === null) return `${int(r.passed)} <span class="ex-dim">passing</span>`;
    return `<span class="parity"><span class="parity-n">${int(r.passed)}<span class="ex-dim">/${int(r.total)}</span></span>${withMeter ? meter(r.total ? r.passed / r.total : 0) : ""}</span>`;
  }

  function row(n, level, model) {
    const ctx = n.context ? " is-context" : "";
    const lead = (id) =>
      `<span class="ck-lead" style="--lvl:${level}">${mark(n.status)}<span class="ck-id">${esc(id)}</span></span>`;
    if (n.kind === "deliv")
      return `<li class="ck-row${ctx}" data-kind="deliv" data-status="${attr(n.status)}">
        ${lead("")}
        <span class="ck-work"><span>${esc(n.d.title)}</span></span>
        <span class="ck-lane"></span>
        <span class="ck-golden"></span><span class="ck-tests"></span>
      </li>`;
    if (n.kind === "wave") {
      const w = n.w;
      const sub =
        w.display !== w.status && w.review
          ? `Tickets merged · awaiting review ${esc(w.id)}`
          : w.tickets.length
            ? `${w.tickets.length} ticket${w.tickets.length === 1 ? "" : "s"}`
            : "Tickets not cut yet";
      return `<li class="ck-row ck-step${ctx}" data-kind="wave" data-status="${attr(n.status)}">
        ${lead(`Wave ${w.id}`)}
        <span class="ck-work"><span class="ck-title">${esc(w.title || `Wave ${w.id}`)}</span><span class="ex-dim">${sub}</span></span>
        <span class="ck-lane"></span><span class="ck-golden"></span><span class="ck-tests"></span>
      </li>`;
    }
    if (n.kind === "review") {
      const r = n.r;
      const sub =
        r.status === "done"
          ? `${r.p0 || 0} P0 + ${r.p1 || 0} P1 found and closed${r.commits.length ? ` in ${r.commits.length} commits` : ""}`
          : `Runs against Wave ${esc(r.wave || "")} before it closes`;
      return `<li class="ck-row ck-step${ctx}" data-kind="review" data-status="${attr(n.status)}">
        ${lead(`Review ${r.wave || ""}`)}
        <span class="ck-work"><span class="ck-title">${r.adversarial ? "Adversarial review" : "Review"} ${esc(r.wave || r.id)}</span><span class="seal" data-status="${attr(r.status)}">${r.status === "done" ? "Sealed" : "Pending"}</span><span class="ex-dim">${sub}</span>${r.evidence.map((e) => `<span class="ex-dim">${esc(e)}</span>`).join("")}</span>
        <span class="ck-lane"></span><span class="ck-golden"></span><span class="ck-tests"></span>
      </li>`;
    }
    const t = n.t;
    const worker = t.worker ? model.workers.find((w) => w.id === t.worker) : null;
    return `<li class="ck-row${ctx}" data-kind="ticket" data-status="${attr(n.status)}">
      ${lead(t.id)}
      <span class="ck-work"><span>${esc(t.title || "Untitled ticket")}</span>${t.crate ? `<code class="ex-crate">${esc(t.crate)}</code>` : ""}</span>
      <span class="ck-lane">${t.worker ? `<code title="${attr(worker ? worker.model : "")}">${esc(t.worker)}</code>` : `<span class="ex-dim">—</span>`}</span>
      <span class="ck-golden">${ratioCell(t.golden, t.status === "done" ? "—" : "Not run", true)}</span>
      <span class="ck-tests">${ratioCell(t.tests, "—")}</span>
    </li>`;
  }

  function rows(nodes, level, model) {
    return nodes
      .map(
        (n) => row(n, level, model) + (n.children.length ? rows(n.children, level + 1, model) : ""),
      )
      .join("");
  }

  function checklist(model, state) {
    const groups = planTree(model)
      .filter((g) => state.phase === "all" || g.p.id === state.phase)
      .map((g) => prune(g, state.status))
      .filter(Boolean);
    if (!groups.length) {
      const phase = state.phase === "all" ? "any phase" : state.phase;
      const label = { done: "closed", in_progress: "open", pending: "not started" }[state.status];
      return `<div class="ex-empty"><p>Nothing in ${esc(phase)} is ${esc(label)}.</p><button type="button" class="btn" data-action="clear-filters">Show the whole plan</button></div>`;
    }
    const head = `<div class="ck-row ck-colhead" aria-hidden="true"><span class="ck-lead">Step</span><span>Work</span><span>Lane</span><span>Golden parity</span><span>Tests</span></div>`;
    return (
      head +
      groups
        .map((g) => {
          const p = g.p;
          return `<section class="ck-group${g.context ? " is-context" : ""}" data-phase="${attr(p.id)}" aria-label="${attr(`${p.id} ${p.title}`)}">
          <h3 class="ck-head">${mark(p.status)}<span class="ck-hid">${esc(p.id)}</span><span class="ck-htitle">${esc(p.title)}</span>${st(p.status)}<span class="ck-hn">${esc(stepsText(p))} · ${pct(p.share)} planning estimate${p.commit && p.status === "done" ? ` · <code>${esc(p.commit)}</code>` : ""}</span></h3>
          ${g.children.length ? `<ul class="ck-list">${rows(g.children, 1, model)}</ul>` : `<p class="ck-summary">${esc(p.summary)}</p>`}
        </section>`;
        })
        .join("")
    );
  }

  const MAP = {
    wide: {
      w: 960,
      label: 168,
      gap: 8,
      rowH: 66,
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
      rowH: 58,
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
    const focus = phaseById(model, state.focus).id;
    const cols = 3;
    const rows = model.layers.length;
    const gridW = m.w - m.label;
    const colW = (gridW - m.gap * (cols - 1)) / cols;
    const h = rows * m.rowH + (rows - 1) * m.gap;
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
      const label = `${c.label}, phase ${c.phase}, ${STATUS_LABEL[c.status]}${c.replaces ? ", replaces " + c.replaces : ""}`;
      const nameY = y + m.pad + m.font * 0.62;
      const subY = nameY + m.sub * 1.9;
      const markPos = m.markInline
        ? { x: x + m.pad, y: subY - 7 }
        : { x: x + w - m.pad - 7, y: y + m.pad - 1 };
      const subX = m.markInline ? x + m.pad + 12 : x + m.pad;
      out += `<g class="cm-crate" data-status="${attr(c.status)}" data-focus="${c.phase === focus}" data-action="focus" data-phase="${attr(c.phase)}" role="button" tabindex="0" aria-label="${attr(label)}">
        <rect x="${x + 0.5}" y="${y + 0.5}" width="${w - 1}" height="${bh - 1}" rx="3"/>
        <rect class="cm-mark" x="${markPos.x + 0.5}" y="${markPos.y + 0.5}" width="7" height="7" rx="1"/>
        <text class="cm-name" x="${x + m.pad}" y="${nameY}" font-size="${m.font}">${esc(c.label)}</text>
        <text class="cm-sub" x="${subX}" y="${subY}" font-size="${m.sub}">${esc(sub)}</text>
      </g>`;
    });
    return `<svg class="cm cm-${mode}" viewBox="0 0 ${m.w} ${h}" width="${m.w}" height="${h}" role="group" aria-label="Rust workspace crates by layer">${out}</svg>`;
  }

  function attribution(model) {
    const l = model.telemetry.lines;
    const byRole = {};
    model.pipeline.forEach((s) => {
      byRole[s.role] = s;
    });
    const worker = model.workers.find((w) => w.local) || model.workers[0];
    const qName = worker ? worker.model : byRole.workers ? byRole.workers.model : "Local workers";
    const oName = byRole.foreman ? byRole.foreman.model : "Foreman";
    const nName = byRole.architect ? byRole.architect.model : "Architect";
    if (l.attributed === null)
      return `<p class="ex-dim">progress.json does not attribute Rust lines to models yet.</p>`;
    const q = l.workers / l.attributed;
    return `
      <p class="attr-k">Rust lines attributed in the crates <b>${int(l.attributed)}</b></p>
      <div class="attr-bar" role="img" aria-label="${attr(`${qName}: ${int(l.workers)} lines, ${pctd(q)}. ${oName}: ${int(l.coordinator)} lines, ${pctd(1 - q)}. ${nName}: none attributed.`)}">
        <span class="attr-q" style="width:${pos(q)}"><span>${esc(pctd(q))}</span></span>
        <span class="attr-o" style="width:${pos(1 - q)}"></span>
      </div>
      <ul class="attr-legend">
        <li><span class="sw sw-q"></span>${esc(qName)} <b>${int(l.workers)}</b></li>
        <li><span class="sw sw-o"></span>${esc(oName)} <b>${int(l.coordinator)}</b></li>
        <li><span class="sw"></span>${esc(nName)} <span class="ex-dim">none attributed</span></li>
      </ul>
      ${l.generated !== null ? `<p class="attr-note">Not in the bar: ${int(l.generated)} lines a Qwen4 lane produced with a generator script (the SQLite migrations).${l.inCrates !== null ? ` The crates hold ${int(l.inCrates)} lines today.` : ""}</p>` : ""}`;
  }

  function models(model) {
    const t = model.telemetry;
    const l = t.lines;
    const workers = model.workers;
    const local = workers.filter((w) => w.local);
    const sample = local[0] || workers[0];
    const closed = model.reviews.filter((r) => r.status === "done");
    const open = model.reviews.filter((r) => r.status !== "done");
    const nm = `<span class="nm">${NOT_METERED}</span>`;
    const sub = `<b>Subscription (frontier)</b> <span class="ex-dim">not billed per token</span>`;
    const rows = {
      architect: {
        lines: `<span class="nm">None attributed</span>`,
        tokens: nm,
        cache: nm,
        cost: sub,
        run: `${model.phases.length} phases · ${model.phases.reduce((s, p) => s + p.waves.length, 0)} waves · ${model.tickets.length} tickets cut`,
        record:
          closed
            .map(
              (r) =>
                `Review ${esc(r.wave || r.id)} sealed: <b>${r.p0 || 0} P0 + ${r.p1 || 0} P1</b> closed${r.commits.length ? ` in ${r.commits.length} commits` : ""}.${r.evidence.length ? ` ${r.evidence.map(esc).join(". ")}.` : ""}`,
            )
            .concat(open.map((r) => `Review ${esc(r.wave || r.id)} pending.`))
            .join(" ") || "No review run yet.",
      },
      foreman: {
        lines:
          l.coordinator === null
            ? "—"
            : `<b>${int(l.coordinator)}</b> lines · ${esc(pctd(1 - l.workerShare))} <span class="ex-dim">skeletons and integration</span>`,
        tokens: nm,
        cache: nm,
        cost: sub,
        run: model.repo.commit
          ? `Last integration <code>${esc(model.repo.commit)}</code>`
          : "No integration reported yet",
        record: `${int(t.escalations)} escalation${t.escalations === 1 ? "" : "s"} took over ${int(t.escalationLines)} lines. Designed this site; owns the F4 Rune UI.`,
      },
      workers: {
        lines:
          l.workers === null
            ? "—"
            : `<b>${int(l.workers)}</b> lines · ${esc(pctd(l.workerShare))}${l.generated !== null ? ` <span class="ex-dim">+ ${int(l.generated)} generated</span>` : ""}`,
        tokens:
          t.input === null
            ? "—"
            : `<b>${int(t.input)}</b> in · <b>${int(t.output)}</b> out${t.reasoning !== null ? ` · <b>${int(t.reasoning)}</b> reasoning` : ""}`,
        cache:
          t.cacheRead === null ? "—" : `<b>${int(t.cacheRead)}</b> read · ${esc(pctd(t.hit))} hit`,
        cost:
          sample && sample.local
            ? `<b>Local inference (Mac)</b> <span class="ex-dim">not billed per token</span>`
            : "—",
        run:
          t.turns === null
            ? "—"
            : `${int(t.turns)} turns · ${int(t.toolCalls)} tool calls · ${esc(dur(t.laneSeconds))} lane time <span class="ex-dim">(${esc(dur(t.wallSeconds))} wall)</span>`,
        record:
          t.tickets === null
            ? "—"
            : `${
                t.attempts === t.tickets
                  ? `<b>${int(t.tickets)} of ${int(t.tickets)}</b> tickets passed on the first attempt`
                  : `<b>${int(t.tickets)}</b> tickets in <b>${int(t.attempts)}</b> attempts`
              } · <b>${int(t.breakerTrips)}</b> circuit-breaker trips`,
      },
    };
    const ROWS = [
      ["lines", "Rust lines"],
      ["tokens", "Tokens"],
      ["cache", "Prompt cache"],
      ["cost", "Cost"],
      ["run", "Run"],
      ["record", "Record"],
    ];
    return model.pipeline
      .map((s) => {
        const r = rows[s.role] || {};
        const isWorkers = s.role === "workers";
        const name = isWorkers && sample ? sample.model : s.model;
        const spec =
          isWorkers && sample
            ? [
                sample.runtime && `<code>${esc(sample.runtime)}</code>`,
                sample.accelerator && esc(sample.accelerator),
                workers.length ? `${workers.length} lanes` : null,
              ]
                .filter(Boolean)
                .join(" · ")
            : "";
        return `<li class="mdl" data-role="${attr(s.role)}">
          <p class="mdl-role">${esc(s.label)}</p>
          <p class="mdl-name">${isWorkers && workers.length ? `<span class="mdl-x">${workers.length}×</span>` : ""}${esc(name)}${spec ? `<span class="mdl-spec">${spec}</span>` : ""}</p>
          <p class="mdl-does">${esc(s.does)}</p>
          <dl class="mdl-dl">${ROWS.map(([k, label]) => `<div data-row="${k}"><dt>${esc(label)}</dt><dd>${r[k] || "—"}</dd></div>`).join("")}</dl>
        </li>`;
      })
      .join("");
  }

  function usd(n) {
    if (n === null || n === undefined) return "—";
    const [whole, cents] = (Math.round(n * 100) / 100).toFixed(2).split(".");
    return "$" + whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",") + "." + cents;
  }

  function cost(model) {
    const c = model.cost;
    const q = c.qwen;
    const phase = c.phases.length
      ? `Phase${c.phases.length > 1 ? "s" : ""} ${c.phases.join(", ")}`
      : null;
    const nmText = `${NOT_METERED}${phase ? ` (${phase})` : ""}`;
    const eqs = q.equivalents.filter(Boolean);
    const short = (m) => m.replace(/^Claude /, "");
    const rateLine = (r) =>
      `${usd(r.input)} in · ${usd(r.cacheRead)} cache read · ${usd(r.output)} out <span class="ex-dim">per 1M</span>`;
    const fig = (key, k, value, sub, cls) =>
      `<div class="cost-fig${cls ? ` ${cls}` : ""}" data-cost="${attr(key)}">
        <p class="cost-k">${k}</p>
        ${value}
        <p class="cost-s">${sub}</p>
      </div>`;
    const engine = [q.model && esc(q.model), q.runtime && `<code>${esc(q.runtime)}</code> + Splash`]
      .filter(Boolean)
      .join(" · ");
    const figs =
      fig(
        "local",
        "Local inference (Mac)",
        `<p class="cost-v" data-tokens="${attr(q.volume === null ? "" : q.volume)}">${int(q.volume)} <span class="cost-u">tokens</span></p>`,
        `${engine}${engine ? ". " : ""}Input + cache read + output. Electricity and hardware are not metered.`,
        "is-local",
      ) +
      eqs
        .map((e) =>
          fig(
            e.model,
            `${esc(e.model)} API equivalent`,
            `<p class="cost-v" data-usd="${attr((Math.round(e.total * 100) / 100).toFixed(2))}">${usd(e.total)}</p>`,
            rateLine(e.rate),
          ),
        )
        .join("");
    const LINES = [
      ["input", "Input"],
      ["cacheRead", "Cache read"],
      ["output", "Output"],
    ];
    const table = eqs.length
      ? `<table class="cost-tbl">
          <caption>${phase ? `${esc(phase)} ` : ""}Qwen4 workload from <code>telemetry.totals</code>, priced per line</caption>
          <thead><tr><th scope="col">Billed as</th><th scope="col">Tokens</th>${eqs.map((e) => `<th scope="col">${esc(short(e.model))} API</th>`).join("")}</tr></thead>
          <tbody>
            ${LINES.map(
              ([k, label]) =>
                `<tr data-line="${k}"><th scope="row">${label}</th><td data-k="Tokens">${int(q.tokens[k])}</td>${eqs
                  .map(
                    (e) =>
                      `<td data-k="${attr(short(e.model))}"><span class="cost-x">× ${usd(e.rate[k])}</span> ${usd(e.lines[k])}</td>`,
                  )
                  .join("")}</tr>`,
            ).join("")}
            <tr class="is-total"><th scope="row">Total</th><td data-k="Tokens"></td>${eqs.map((e) => `<td data-k="${attr(short(e.model))}">${usd(e.total)}</td>`).join("")}</tr>
          </tbody>
        </table>`
      : `<p class="ex-dim">progress.json has no Qwen4 token totals to price yet.</p>`;
    const frontier = c.frontier
      .map((f) => {
        let eq = `<span class="nm">${esc(nmText)}</span>`;
        if (f.equivalent) eq = `<b>${usd(f.equivalent.total)}</b>`;
        else if (f.tokens) eq = `<span class="nm">Metered, no API rate on file</span>`;
        return `<li data-model="${attr(f.model)}">
          <span class="cf-name">${esc(f.model)}</span>
          <span class="cf-plan">Subscription (frontier)</span>
          <span class="cf-eq"><span class="cf-k">API equivalent</span> ${eq}</span>
        </li>`;
      })
      .join("");
    return `
      <div class="cost-head">
        <h3 id="cost-title">Token volume &amp; API equivalent</h3>
        <p>Qwen4&rsquo;s metered tokens priced at Anthropic API list rates. A reference figure, not a bill.</p>
      </div>
      <div class="cost-figs">${figs}</div>
      ${table}
      <div class="cost-front">
        <p class="cost-k">Frontier models · subscription, not billed per token</p>
        <ul class="cf-list">${frontier}</ul>
        <p class="cost-note">Their ${phase ? `${esc(phase)} ` : ""}tokens were not recorded in this repo, so no API equivalent is shown. Boat sandbox runs are billed separately and are not counted here.</p>
      </div>
      <p class="cost-note">Rates: <a href="${attr(c.url)}">${esc(c.source)}</a>, USD per 1M tokens${eqs.length ? ` (${eqs.map((e) => `${esc(e.model)} ${usd(e.rate.input)} input, ${usd(e.rate.cacheRead)} cache read, ${usd(e.rate.output)} output`).join("; ")})` : ""}. ${q.tokens.reasoning !== null ? `The ${int(q.tokens.reasoning)} reasoning tokens are already inside output (<code>pi</code> reports them as a subset), so they are not charged twice. ` : ""}Cache writes are not recorded in telemetry and are left out.</p>`;
  }

  function passes(model) {
    const t = model.telemetry;
    if (!t.passes.length) return "";
    const cols = [
      ["Pass", (p) => esc(p.label)],
      ["Tickets", (p) => int(p.tickets)],
      ["Turns", (p) => int(p.turns)],
      ["Input", (p) => int(p.input)],
      ["Output", (p) => int(p.output)],
      ["Reasoning", (p) => int(p.reasoning)],
      ["Cache read", (p) => int(p.cacheRead)],
      ["Hit", (p) => esc(pctd(p.hit))],
      ["Wall", (p) => esc(dur(p.wallSeconds))],
    ];
    const totalRow = {
      label: "Total",
      tickets: t.tickets,
      turns: t.turns,
      input: t.input,
      output: t.output,
      reasoning: t.reasoning,
      cacheRead: t.cacheRead,
      hit: t.hit,
      wallSeconds: t.wallSeconds,
    };
    const tr = (p, cls) =>
      `<tr${cls ? ` class="${cls}"` : ""}>${cols.map(([k, f], i) => (i === 0 ? `<th scope="row">${f(p)}</th>` : `<td data-k="${attr(k)}">${f(p)}</td>`)).join("")}</tr>`;
    return `<table class="passes">
      <caption>Qwen4 tokens by pass, from <code>telemetry.passes</code></caption>
      <thead><tr>${cols.map(([k]) => `<th scope="col">${esc(k)}</th>`).join("")}</tr></thead>
      <tbody>${t.passes.map((p) => tr(p)).join("")}${tr(totalRow, "is-total")}</tbody>
    </table>`;
  }

  function decisions(model) {
    const c = model.cadence;
    const b = model.parity.baseline;
    const ui = model.phases.find((p) => p.id === "F4");
    const drift =
      c.upstreamBehind === null ? "Not measured yet" : `${int(c.upstreamBehind)} commits behind`;
    const facts = (list) =>
      `<dl>${list.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${v}</dd></div>`).join("")}</dl>`;
    return `
      <article class="dec dec-lead">
        <div class="dec-copy">
          <p class="dec-k">Native UI · F4 · ${esc(STATUS_LABEL[ui ? ui.status : "pending"].toLowerCase())}</p>
          <h3>Why anomalyco/rune</h3>
          <p>The client UI moves to <a href="https://github.com/anomalyco/rune">anomalyco/rune</a>, an MIT-licensed Rust UI framework with its own GPU renderer on wgpu, Taffy layout for Flexbox and Grid, and the rune-kit components. One codebase reaches macOS, Windows, Linux, iOS, Android and the web.</p>
          <p>What decided it is the headless mode. Any Rune app can render a frame to PNG, dump its element tree and take scripted input without a display, so Opus can compare each screen against <code>apps/web</code> image to image and tree to tree before calling it done.</p>
          <p>The UI mounts on <code>t3-client-runtime</code>, the Rust port of <code>packages/client-runtime</code>, so connection and domain state stay shared and the UI stays thin. If Rune blocks on terminal (PTY) rendering or IME input, GPUI is the fallback.</p>
        </div>
        ${facts([
          ["License", "MIT"],
          ["Renderer", "wgpu, GPU"],
          ["Layout", "Taffy (Flexbox, Grid)"],
          ["Components", "<code>rune-kit</code>"],
          ["Targets", "Desktop, mobile, web"],
          ["Parity check", "Headless PNG + element tree"],
          ["Mounted on", "<code>t3-client-runtime</code>"],
          ["Fallback", "GPUI"],
        ])}
      </article>
      <article class="dec">
        <p class="dec-k">Strangler fig · drop-in</p>
        <h3>The Rust server ships before the UI</h3>
        <p><code>apps/desktop</code> already launches its backend either as a Node entry or as a native executable (<code>runtime: { kind: "executable" }</code>). The bootstrap token arrives on fd3 or stdin and readiness is proven with an HMAC-SHA256 challenge. A Rust <code>t3</code> binary that keeps that contract runs behind the real <code>apps/web</code>, desktop and mobile clients long before any screen is ported.</p>
        ${facts([
          ["Runner", '<code>kind: "executable"</code>'],
          ["Bootstrap", "fd3 or stdin"],
          ["Readiness", "HMAC-SHA256 proof"],
          ["First live slice", "Wave 1C"],
        ])}
      </article>
      <article class="dec">
        <p class="dec-k">Nightly · upstream drift</p>
        <h3>Every ${esc(c.nightlyEveryHours)} hours, without LLM tokens</h3>
        <p>A scheduled run builds the workspace, runs the Rust tests and golden vectors, and re-reads everdoc's stable and nightly <code>snapshot.json</code> for t3code. Upstream drift shows up as changed denominators in the ledger, counted by a script, not a model.</p>
        ${facts([
          [
            "Baseline",
            b ? `${esc(b.ref || "")} · <code>${esc(b.commit || "")}</code>` : "Not synced",
          ],
          ["Synced", b && b.fetchedAt ? esc(utc(b.fetchedAt)) : "Not yet"],
          ["Last nightly", c.lastNightlyAt ? esc(utc(c.lastNightlyAt)) : "Not run yet"],
          ["Upstream drift", esc(drift)],
        ])}
      </article>`;
  }

  function sourceNote(model, meta) {
    const updated = utc(model.updatedAt);
    const path = meta && meta.sourcePath ? meta.sourcePath : "progress.json";
    return `Data from <code>${esc(path)}</code>${updated ? ` · updated ${esc(updated)}` : ""} · <a href="progress.json">progress.json</a>`;
  }

  function regions(model, state, meta) {
    return {
      pill: statusPill(model),
      total: total(model),
      kpis: kpis(model),
      gauge: gauge(model),
      ledger: ledger(model),
      blocks: blocks(model),
      milestones: milestones(model, state),
      readout: readout(model, state),
      filters: filters(model, state),
      checklist: checklist(model, state),
      "map-wide": crateMap(model, state, "wide"),
      "map-narrow": crateMap(model, state, "narrow"),
      attribution: attribution(model),
      models: models(model),
      cost: cost(model),
      passes: passes(model),
      decisions: decisions(model),
      source: sourceNote(model, meta),
    };
  }

  function initialState(model) {
    return { focus: model.current.phase.id, phase: "all", status: "all" };
  }

  root.T3RustRender = { regions, initialState, esc, pct, pct1, pctd };
})(typeof globalThis !== "undefined" ? globalThis : this);
