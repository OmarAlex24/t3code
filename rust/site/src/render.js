// Pure string renderers shared by build.mjs (prerender) and app.js (re-render on state change).
(function (root) {
  "use strict";

  const STATUS_LABEL = { done: "Done", in_progress: "In progress", pending: "Pending" };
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
  function int(n) {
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
  function pos(v) {
    return Math.round(v * 10000) / 100 + "%";
  }

  function st(status, label) {
    if (label === "")
      return `<span class="st" data-status="${attr(status)}" role="img" aria-label="${attr(STATUS_LABEL[status])}"></span>`;
    return `<span class="st" data-status="${attr(status)}">${esc(label || STATUS_LABEL[status])}</span>`;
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

  function readoutList(model, phase) {
    if (phase.waves.length) {
      return `<ul class="ro-list">${phase.waves
        .map((w) => {
          const body = w.tickets.length
            ? `<span class="ro-tickets">${w.tickets
                .map(
                  (t) =>
                    `<span class="tk" data-status="${attr(t.status)}" title="${attr(`${t.id} · ${STATUS_LABEL[t.status]}${t.worker ? " · " + t.worker : ""}`)}">${esc(t.id)}${t.worker ? `<span class="tk-w">${esc(t.worker)}</span>` : ""}</span>`,
                )
                .join("")}</span>`
            : `<span class="ro-muted">Tickets not cut yet</span>`;
          return `<li><span class="ro-key">Wave ${esc(w.id)}</span>${st(w.status)}${body}</li>`;
        })
        .join("")}</ul>`;
    }
    if (phase.deliverables.length) {
      return `<ul class="ro-list">${phase.deliverables
        .map((d) => `<li class="ro-deliv">${st(d.status, "")}<span>${esc(d.title)}</span></li>`)
        .join("")}</ul>`;
    }
    return `<p class="ro-muted ro-empty">Waves not planned yet.</p>`;
  }

  function readout(model, state) {
    const p = phaseById(model, state.focus);
    const facts = [
      ["Effort share", pct(p.share)],
      ["Phase progress", pct(p.progress)],
      p.commit
        ? ["Commit", `<code>${esc(p.commit)}</code>`]
        : ["Tickets", esc(p.waves.reduce((s, w) => s + w.tickets.length, 0))],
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
      ${readoutList(model, p)}
      ${p.crates.length ? `<p class="ro-crates"><span>Crates</span>${p.crates.map((c) => `<code>${esc(c)}</code>`).join("")}</p>` : ""}`;
  }

  function ticks() {
    let lines = "";
    for (let i = 0; i <= 100; i++) {
      const h = i % 10 === 0 ? 12 : i % 5 === 0 ? 7 : 4;
      const cls = i % 10 === 0 ? "t-major" : i % 5 === 0 ? "t-mid" : "t-minor";
      const x = i === 0 ? 0.08 : i === 100 ? 99.92 : i;
      lines += `<line class="${cls}" x1="${x}" x2="${x}" y1="0" y2="${h}"/>`;
    }
    return `<svg class="rule-ticks" viewBox="0 0 100 12" preserveAspectRatio="none" aria-hidden="true">${lines}</svg>`;
  }

  function rule(model, state) {
    const focus = phaseById(model, state.focus).id;
    const overall = model.metrics.overall;
    const summary = model.phases
      .map((p) => `${p.id} ${STATUS_LABEL[p.status].toLowerCase()}`)
      .join(", ");
    const labels = model.phases
      .map(
        (p) =>
          `<span class="rule-label${p.share >= 0.15 ? " is-wide" : ""}" data-focus="${p.id === focus}" style="left:${pos(p.start)};width:${pos(p.share)}"><b>${esc(p.id)}</b><span>${esc(p.title)}</span></span>`,
      )
      .join("");
    const segs = model.phases
      .map(
        (p) =>
          `<span class="seg" data-phase="${attr(p.id)}" data-status="${attr(p.status)}" data-focus="${p.id === focus}" style="left:${pos(p.start)};width:${pos(p.share)}"><span class="seg-fill" style="width:${pos(p.progress)}"></span></span>`,
      )
      .join("");
    let nums = "";
    for (let i = 0; i <= 100; i += 10) nums += `<span style="left:${i}%">${i}</span>`;
    return `
      <div class="rule-top">
        <p class="rule-caption">Each segment is a phase, sized by its estimated share of the work. The needle marks overall progress: <b>${pct(overall)}</b>.</p>
        <ul class="legend" aria-label="Legend">
          <li>${st("done", "Ported")}</li><li>${st("in_progress", "In flight")}</li><li>${st("pending", "Not started")}</li>
        </ul>
      </div>
      <div class="rule-track">
        <div class="rule-labels" aria-hidden="true">${labels}</div>
        <div class="rule-bar" role="img" aria-label="${attr(`${pct(overall)} ported. ${summary}.`)}">${segs}</div>
        <span class="rule-needle" style="left:${pos(overall)}" aria-hidden="true"></span>
        ${ticks()}
        <div class="rule-nums" aria-hidden="true">${nums}</div>
      </div>`;
  }

  function milestoneMeta(model, p) {
    if (p.status === "done") return p.commit ? `<code>${esc(p.commit)}</code>` : "";
    if (p.status === "in_progress") {
      const wave =
        model.current.phase.id === p.id
          ? model.current.wave
          : p.waves.find((w) => w.status === "in_progress");
      return wave ? `Wave ${esc(wave.id)}` : pct(p.progress);
    }
    return `${pct(p.share)} of effort`;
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
          <span class="ms-meta">${st(p.status)}<span class="ms-sub">${milestoneMeta(model, p)}</span></span>
        </button></li>`,
      )
      .join("");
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
    const tests = ratioKpi(m.rustTests, "No test run reported yet");
    const golden = ratioKpi(m.golden, "Fixtures captured in F0, not run yet");
    const local =
      m.localShare === null
        ? { value: `<span class="kpi-empty">—</span>`, note: "No work assigned yet" }
        : {
            value: pct(m.localShare),
            note: m.localShareDerived
              ? `${m.localAssigned} of ${m.assigned} assigned tickets on local Qwen4`
              : "Of generated code, from local workers",
            meter: m.localShare,
          };
    const items = [
      {
        label: "Overall progress",
        value: pct(m.overall),
        note: m.overallFromInput ? "Reported by the pipeline" : "Weighted by phase effort",
        meter: m.overall,
      },
      Object.assign({ label: "Rust tests passing" }, tests),
      Object.assign({ label: "Golden parity vectors" }, golden),
      Object.assign({ label: "Qwen4 local share" }, local),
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
      const mark = m.markInline
        ? { x: x + m.pad, y: subY - 7 }
        : { x: x + w - m.pad - 7, y: y + m.pad - 1 };
      const subX = m.markInline ? x + m.pad + 12 : x + m.pad;
      out += `<g class="cm-crate" data-status="${attr(c.status)}" data-focus="${c.phase === focus}" data-action="focus" data-phase="${attr(c.phase)}" role="button" tabindex="0" aria-label="${attr(label)}">
        <rect x="${x + 0.5}" y="${y + 0.5}" width="${w - 1}" height="${bh - 1}" rx="3"/>
        <rect class="cm-mark" x="${mark.x + 0.5}" y="${mark.y + 0.5}" width="7" height="7" rx="1"/>
        <text class="cm-name" x="${x + m.pad}" y="${nameY}" font-size="${m.font}">${esc(c.label)}</text>
        <text class="cm-sub" x="${subX}" y="${subY}" font-size="${m.sub}">${esc(sub)}</text>
      </g>`;
    });
    return `<svg class="cm cm-${mode}" viewBox="0 0 ${m.w} ${h}" width="${m.w}" height="${h}" role="group" aria-label="Rust workspace crates by layer">${out}</svg>`;
  }

  function explorerItems(model, p) {
    const items = p.deliverables.map((d) => ({
      id: "",
      title: d.title,
      status: d.status,
      assigned: d.status === "done" && p.commit ? `<code>${esc(p.commit)}</code>` : "",
      parity: null,
      parityEmpty: "—",
    }));
    const workerById = {};
    model.workers.forEach((w) => {
      workerById[w.id] = w;
    });
    p.waves.forEach((w) => {
      if (!w.tickets.length) {
        items.push({
          id: w.id,
          title: w.title || `Wave ${w.id}`,
          sub: "Tickets not cut yet",
          status: w.status,
          assigned: "",
          parity: null,
          parityEmpty: "—",
        });
        return;
      }
      w.tickets.forEach((t) => {
        const worker = t.worker ? workerById[t.worker] : null;
        items.push({
          id: t.id,
          title: t.title || `Wave ${w.id}`,
          sub: t.title ? `Wave ${w.id}` : null,
          crate: t.crate,
          status: t.status,
          assigned: t.worker
            ? `<code>${esc(t.worker)}</code>${worker ? `<span class="ex-dim">${esc(worker.model)}</span>` : ""}`
            : "",
          parity: t.golden,
          parityEmpty: "Not run",
        });
      });
    });
    if (!items.length)
      items.push({
        id: "",
        title: p.summary || "No tickets yet",
        sub: p.summary ? "No tickets yet" : null,
        status: p.status,
        assigned: "",
        parity: null,
        parityEmpty: "—",
        muted: true,
      });
    return items;
  }

  function counts(model) {
    const c = { all: 0, done: 0, in_progress: 0, pending: 0 };
    model.phases.forEach((p) =>
      explorerItems(model, p).forEach((i) => {
        c.all++;
        c[i.status]++;
      }),
    );
    return c;
  }

  function filters(model, state) {
    const c = counts(model);
    const phaseBtns = [["all", "All phases"]].concat(model.phases.map((p) => [p.id, p.id]));
    const statusBtns = [
      ["all", "All", c.all],
      ["done", "Done", c.done],
      ["in_progress", "In progress", c.in_progress],
      ["pending", "Pending", c.pending],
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
            `<button type="button" data-action="filter-status" data-value="${attr(v)}" aria-pressed="${state.status === v}">${v === "all" ? "" : `<span class="st-dot" data-status="${attr(v)}"></span>`}${esc(l)}<span class="segctl-n">${n}</span></button>`,
        )
        .join("")}</div>`;
  }

  function parityCell(item) {
    const r = item.parity;
    if (!r) return `<span class="ex-dim">${esc(item.parityEmpty)}</span>`;
    if (r.total === null) return `${int(r.passed)} <span class="ex-dim">passing</span>`;
    const f = r.total ? r.passed / r.total : 0;
    return `<span class="parity"><span class="parity-n">${int(r.passed)}<span class="ex-dim">/${int(r.total)}</span></span><span class="parity-bar" aria-hidden="true"><span style="width:${pos(f)}"></span></span></span>`;
  }

  function explorer(model, state) {
    const groups = model.phases
      .filter((p) => state.phase === "all" || p.id === state.phase)
      .map((p) => ({
        p,
        items: explorerItems(model, p).filter(
          (i) => state.status === "all" || i.status === state.status,
        ),
      }))
      .filter((g) => g.items.length);
    if (!groups.length) {
      const phase = state.phase === "all" ? "any phase" : state.phase;
      return `<div class="ex-empty"><p>Nothing in ${esc(phase)} is ${esc(STATUS_LABEL[state.status].toLowerCase())}.</p><button type="button" class="btn" data-action="clear-filters">Show all work</button></div>`;
    }
    const head = `<div class="ex-row ex-colhead" aria-hidden="true"><span>ID</span><span>Work</span><span>Status</span><span>Assigned</span><span>Golden parity</span></div>`;
    return (
      head +
      groups
        .map(
          ({ p, items }) => `<section class="ex-group" aria-label="${attr(`${p.id} ${p.title}`)}">
          <h3 class="ex-head"><span class="ex-hid">${esc(p.id)}</span><span>${esc(p.title)}</span>${st(p.status)}<span class="ex-hn">${pct(p.progress)} done · ${pct(p.share)} of effort</span></h3>
          <ul class="ex-list">${items
            .map(
              (i) => `<li class="ex-row${i.muted ? " is-muted" : ""}">
              <span class="ex-id">${esc(i.id)}</span>
              <span class="ex-work"><span>${esc(i.title)}</span>${i.crate ? `<code class="ex-crate">${esc(i.crate)}</code>` : ""}${i.sub ? `<span class="ex-dim">${esc(i.sub)}</span>` : ""}</span>
              <span class="ex-status">${st(i.status)}</span>
              <span class="ex-assigned">${i.assigned || `<span class="ex-dim">—</span>`}</span>
              <span class="ex-parity">${parityCell(i)}</span>
            </li>`,
            )
            .join("")}</ul>
        </section>`,
        )
        .join("")
    );
  }

  function engine(model) {
    const waves = model.phases.reduce((s, p) => s + p.waves.length, 0);
    const stats = {
      architect: `${model.phases.length} phases · ${waves} waves · ${model.tickets.length} tickets cut`,
      foreman: model.repo.commit
        ? `Last integration <code>${esc(model.repo.commit)}</code>`
        : "No integration reported yet",
    };
    const workers = model.workers;
    const local = workers.filter((w) => w.local);
    const lanes = workers.length
      ? `<ul class="lanes">${workers
          .map((w) => {
            const mine = model.tickets.filter((x) => x.ticket.worker === w.id);
            const active = mine.find((x) => x.ticket.status === "in_progress") || mine[0];
            return `<li><code class="lane-id">${esc(w.id)}</code><span class="lane-track" aria-hidden="true"></span>${
              active
                ? `<code>${esc(active.ticket.id)}</code>${st(active.ticket.status)}`
                : `<span class="ex-dim">Idle</span>`
            }</li>`;
          })
          .join("")}</ul>`
      : `<p class="ex-dim">No workers registered.</p>`;
    const sample = local[0] || workers[0];
    const costs = workers.map((w) => w.costPerToken).filter((c) => c !== null);
    const free = costs.length && costs.every((c) => c === 0);
    const workerSpec = sample
      ? [
          sample.runtime && `<code>${esc(sample.runtime)}</code>`,
          sample.accelerator && esc(sample.accelerator),
          free ? "$0 / token" : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : "";

    return model.pipeline
      .map((s) => {
        if (s.role === "workers") {
          const count = workers.length;
          const modelName = sample ? sample.model : s.model;
          return `<li class="stage stage-workers">
            <p class="stage-role">${esc(s.label)}</p>
            <p class="stage-model">${count ? `<span class="stage-x">${count}×</span>` : ""}${esc(modelName)}</p>
            <p class="stage-does">${esc(s.does)}</p>
            <p class="stage-stat">${local.length === count && count ? "Local · " : ""}${workerSpec}</p>
            ${lanes}
          </li>`;
        }
        return `<li class="stage">
          <p class="stage-role">${esc(s.label)}</p>
          <p class="stage-model">${esc(s.model)}</p>
          <p class="stage-does">${esc(s.does)}</p>
          ${stats[s.role] ? `<p class="stage-stat">${stats[s.role]}</p>` : ""}
        </li>`;
      })
      .join("");
  }

  function pillars(model) {
    const ui = model.phases.find((p) => p.id === "F4");
    const c = model.cadence;
    const last = utc(c.lastNightlyAt);
    const drift =
      c.upstreamBehind === null ? "not measured yet" : `${int(c.upstreamBehind)} commits behind`;
    const items = [
      {
        title: "Strangler fig, not a rewrite",
        body: "Each crate takes over one TypeScript module behind the same WebSocket contract. The desktop app keeps shipping the TypeScript server until the Rust binary passes the same golden vectors, then swaps it in as a drop-in runner.",
        facts: [
          ["Target", "<code>apps/desktop</code> server runner"],
          ["Contract", "unchanged for web and mobile"],
        ],
      },
      {
        title: "Native UI on Rune",
        body: "The client UI moves to anomalyco/rune. Every screen renders headless to PNG, so visual changes are compared image to image without opening a window.",
        facts: [
          ["Library", "<code>anomalyco/rune</code>"],
          ["Phase", `F4 · ${esc(STATUS_LABEL[ui ? ui.status : "pending"].toLowerCase())}`],
        ],
      },
      {
        title: `Nightly every ${c.nightlyEveryHours} hours`,
        body: `A scheduled run builds the workspace, runs the Rust tests and golden vectors, and diffs against ${model.repo.upstream} every ${c.driftEveryHours} hours so upstream drift is caught while it is small.`,
        facts: [
          ["Last run", last ? esc(last) : "not yet"],
          ["Upstream drift", esc(drift)],
        ],
      },
    ];
    return items
      .map(
        (i) => `<article class="pillar">
          <h3>${esc(i.title)}</h3>
          <p>${esc(i.body)}</p>
          <dl>${i.facts.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${v}</dd></div>`).join("")}</dl>
        </article>`,
      )
      .join("");
  }

  function sourceNote(model, meta) {
    const updated = utc(model.updatedAt);
    const path = meta && meta.sourcePath ? meta.sourcePath : "progress.json";
    return `Data from <code>${esc(path)}</code>${updated ? ` · updated ${esc(updated)}` : ""} · <a href="progress.json">progress.json</a>`;
  }

  function regions(model, state, meta) {
    return {
      pill: statusPill(model),
      readout: readout(model, state),
      rule: rule(model, state),
      milestones: milestones(model, state),
      kpis: kpis(model),
      "map-wide": crateMap(model, state, "wide"),
      "map-narrow": crateMap(model, state, "narrow"),
      filters: filters(model, state),
      explorer: explorer(model, state),
      engine: engine(model),
      pillars: pillars(model),
      source: sourceNote(model, meta),
    };
  }

  function initialState(model) {
    return { focus: model.current.phase.id, phase: "all", status: "all" };
  }

  root.T3RustRender = { regions, initialState, esc, pct };
})(typeof globalThis !== "undefined" ? globalThis : this);
