// Classic script (no modules) so dist/index.html also works from file://.
// build.mjs evaluates this same file in a node:vm context to prerender the page.
(function (root) {
  "use strict";

  var PHASES = [
    {
      id: "F0",
      title: "Infra",
      weight: 5,
      summary:
        "Cargo workspace, build cache, golden fixtures and a migrated database to test against.",
    },
    {
      id: "F1",
      title: "Core/RPC/SQLite",
      weight: 30,
      summary: "Contracts, shared utilities, SQLite state and the WebSocket RPC layer.",
    },
    {
      id: "F2",
      title: "Orchestrator",
      weight: 20,
      summary: "Event-sourced orchestration: Orchestrator, EventSink and EffectWorker.",
    },
    {
      id: "F3",
      title: "Providers/CLI",
      weight: 20,
      summary: "Provider adapters plus the t3 server binary and CLI.",
    },
    {
      id: "F4",
      title: "Rune Native UI",
      weight: 20,
      summary: "Native client UI on anomalyco/rune, checked with headless PNG renders.",
    },
    {
      id: "F5",
      title: "Nightly 3h",
      weight: 5,
      summary:
        "Builds, Rust tests and golden vectors every 3 hours, plus the upstream drift tracker.",
    },
  ];

  // Section drawing of the workspace: col/row/span place each crate on a 3x5 grid.
  var CRATES = [
    {
      id: "t3-ui",
      label: "t3-ui (Rune)",
      phase: "F4",
      replaces: "apps/web",
      col: 0,
      row: 0,
      colSpan: 3,
      rowSpan: 1,
    },
    {
      id: "t3-server",
      label: "t3-server/cli",
      phase: "F3",
      replaces: "apps/server",
      col: 0,
      row: 1,
      colSpan: 2,
      rowSpan: 1,
    },
    {
      id: "t3-client-runtime",
      label: "t3-client-runtime",
      phase: "F4",
      replaces: "packages/client-runtime",
      col: 2,
      row: 1,
      colSpan: 1,
      rowSpan: 1,
    },
    {
      id: "t3-orchestrator",
      label: "t3-orchestrator",
      phase: "F2",
      replaces: "orchestration-v2",
      col: 0,
      row: 2,
      colSpan: 1,
      rowSpan: 1,
    },
    {
      id: "t3-providers",
      label: "t3-providers",
      phase: "F3",
      replaces: "packages/provider-*",
      col: 1,
      row: 2,
      colSpan: 1,
      rowSpan: 2,
    },
    {
      id: "t3-rpc",
      label: "t3-rpc",
      phase: "F1",
      replaces: "server/ws.ts",
      col: 2,
      row: 2,
      colSpan: 1,
      rowSpan: 2,
    },
    {
      id: "t3-sqlite",
      label: "t3-sqlite",
      phase: "F1",
      replaces: "server/persistence",
      col: 0,
      row: 3,
      colSpan: 1,
      rowSpan: 1,
    },
    {
      id: "t3-contracts",
      label: "t3-contracts",
      phase: "F1",
      replaces: "packages/contracts",
      col: 0,
      row: 4,
      colSpan: 2,
      rowSpan: 1,
    },
    {
      id: "t3-shared",
      label: "t3-shared",
      phase: "F1",
      replaces: "packages/shared",
      col: 2,
      row: 4,
      colSpan: 1,
      rowSpan: 1,
    },
  ];

  var LAYERS = ["Interface", "Runtimes", "Domain + transport", "Storage", "Foundation"];

  var PIPELINE = [
    {
      role: "architect",
      label: "Architect",
      model: "Gemini 4 Neon",
      does: "Plans phases, cuts waves into tickets and sets acceptance criteria.",
    },
    {
      role: "foreman",
      label: "Foreman + UI",
      model: "Claude Opus 5.5",
      does: "Reviews and integrates worker output, and builds the UI itself.",
    },
    {
      role: "workers",
      label: "Local workers",
      model: "Qwen4-35B-A3B",
      does: "Write the Rust for each ticket until it matches the golden fixtures.",
    },
  ];

  var STATUS_ALIASES = {
    done: "done",
    complete: "done",
    completed: "done",
    merged: "done",
    passed: "done",
    in_progress: "in_progress",
    "in-progress": "in_progress",
    inprogress: "in_progress",
    active: "in_progress",
    running: "in_progress",
    wip: "in_progress",
    started: "in_progress",
    review: "in_progress",
  };

  function isObj(v) {
    return v !== null && typeof v === "object" && !Array.isArray(v);
  }
  function arr(v) {
    return Array.isArray(v) ? v : [];
  }
  function str(v, fallback) {
    if (typeof v === "string" && v.trim() !== "") return v.trim();
    if (typeof v === "number" && isFinite(v)) return String(v);
    return fallback === undefined ? null : fallback;
  }
  function num(v) {
    if (typeof v === "number" && isFinite(v)) return v;
    if (typeof v === "string" && v.trim() !== "" && isFinite(Number(v))) return Number(v);
    return null;
  }
  function clamp01(v) {
    return Math.max(0, Math.min(1, v));
  }
  // Accepts 0..1 or 0..100.
  function fraction(v) {
    var n = num(v);
    if (n === null || n < 0) return null;
    return clamp01(n > 1 ? n / 100 : n);
  }
  function status(v) {
    var key = typeof v === "string" ? v.trim().toLowerCase().replace(/\s+/g, "_") : "";
    return STATUS_ALIASES[key] || "pending";
  }
  function ratio(v) {
    if (isObj(v)) {
      var passed = num(v.passed);
      var total = num(v.total);
      if (passed === null && total === null) return null;
      if (passed === null) passed = 0;
      if (total === null || total < passed) total = passed;
      return { passed: Math.max(0, passed), total: Math.max(0, total) };
    }
    var n = num(v);
    return n === null ? null : { passed: n, total: null };
  }
  function addRatio(a, b) {
    if (!b) return a;
    if (!a) return { passed: b.passed, total: b.total };
    return {
      passed: a.passed + b.passed,
      total: a.total === null || b.total === null ? null : a.total + b.total,
    };
  }
  function date(v) {
    var s = str(v);
    if (!s) return null;
    var d = new Date(s);
    return isNaN(d.getTime()) ? null : d.toISOString();
  }
  function shortSha(v) {
    var s = str(v);
    return s ? s.slice(0, 10) : null;
  }

  function normalizeTicket(t, i, waveId) {
    if (typeof t === "string") t = { id: t };
    if (!isObj(t)) t = {};
    return {
      id: str(t.id, (waveId || "T") + "-" + (i + 1)),
      title: str(t.title),
      status: status(t.status),
      worker: str(t.worker),
      crate: str(t.crate),
      golden: ratio(t.golden),
      tests: ratio(t.tests),
    };
  }

  function normalizeWave(w, i, phaseId) {
    if (typeof w === "string") w = { id: w };
    if (!isObj(w)) w = {};
    var id = str(w.id, phaseId + "." + (i + 1));
    var tickets = arr(w.tickets).map(function (t, j) {
      return normalizeTicket(t, j, id);
    });
    var st = str(w.status) ? status(w.status) : deriveStatus(tickets);
    var done = tickets.filter(function (t) {
      return t.status === "done";
    }).length;
    return {
      id: id,
      title: str(w.title),
      status: st,
      tickets: tickets,
      progress: st === "done" ? 1 : tickets.length ? done / tickets.length : 0,
    };
  }

  function deriveStatus(items) {
    if (!items.length) return "pending";
    if (
      items.every(function (t) {
        return t.status === "done";
      })
    )
      return "done";
    if (
      items.some(function (t) {
        return t.status !== "pending";
      })
    )
      return "in_progress";
    return "pending";
  }

  function normalizePhase(p, defaults) {
    var id = str(p.id, defaults.id);
    var waves = arr(p.waves).map(function (w, i) {
      return normalizeWave(w, i, id);
    });
    var deliverables = arr(p.deliverables)
      .map(function (d) {
        if (typeof d === "string") d = { title: d };
        if (!isObj(d)) d = {};
        return {
          title: str(d.title, "Untitled deliverable"),
          status: status(d.status || p.status),
        };
      })
      .filter(function (d) {
        return d.title;
      });
    var st = status(p.status);
    var weight = num(p.weight);
    if (weight === null || weight <= 0) weight = defaults.weight || 1;

    var progress = fraction(p.progress);
    if (progress === null) {
      if (st === "done") progress = 1;
      else if (st === "pending") progress = 0;
      else if (waves.length)
        progress =
          waves.reduce(function (s, w) {
            return s + w.progress;
          }, 0) / waves.length;
      else if (deliverables.length)
        progress =
          deliverables.filter(function (d) {
            return d.status === "done";
          }).length / deliverables.length;
      else progress = 0;
    }

    return {
      id: id,
      title: str(p.title, defaults.title || id),
      status: st,
      weight: weight,
      progress: progress,
      commit: shortSha(p.commit),
      summary: str(p.summary, defaults.summary || ""),
      deliverables: deliverables,
      waves: waves,
    };
  }

  function normalizeCrate(c, defaults) {
    var col = num(c.col),
      row = num(c.row);
    return {
      id: str(c.id, defaults.id),
      label: str(c.label, defaults.label || str(c.id, defaults.id)),
      phase: str(c.phase, defaults.phase || "F1"),
      replaces: str(c.replaces, defaults.replaces || ""),
      statusOverride: str(c.status) ? status(c.status) : null,
      col: col === null ? defaults.col : col,
      row: row === null ? defaults.row : row,
      colSpan: num(c.colSpan) || defaults.colSpan || 1,
      rowSpan: num(c.rowSpan) || defaults.rowSpan || 1,
    };
  }

  // Merge entries by id onto a canonical list, keeping canonical order and appending extras.
  function mergeById(canonical, input, normalizeFn) {
    var byId = {};
    var extras = [];
    arr(input).forEach(function (item) {
      if (!isObj(item)) return;
      var id = str(item.id);
      if (!id) return;
      if (
        canonical.some(function (c) {
          return c.id === id;
        })
      )
        byId[id] = item;
      else extras.push(item);
    });
    return canonical
      .map(function (c) {
        return normalizeFn(byId[c.id] || {}, c);
      })
      .concat(
        extras.map(function (e) {
          return normalizeFn(e, { id: str(e.id) });
        }),
      );
  }

  function normalize(raw) {
    var src = isObj(raw) ? raw : {};
    var repo = isObj(src.repo) ? src.repo : {};
    var current = isObj(src.current) ? src.current : {};
    var metrics = isObj(src.metrics) ? src.metrics : {};
    var cadence = isObj(src.cadence) ? src.cadence : {};

    var phases = mergeById(PHASES, src.phases, normalizePhase);
    var phaseById = {};
    phases.forEach(function (p) {
      phaseById[p.id] = p;
    });

    var crates = mergeById(CRATES, src.crates, normalizeCrate)
      .filter(function (c) {
        return typeof c.col === "number" && typeof c.row === "number";
      })
      .map(function (c) {
        var phase = phaseById[c.phase];
        c.status = c.statusOverride || (phase ? phase.status : "pending");
        return c;
      });

    var workers = arr(src.workers)
      .filter(isObj)
      .map(function (w, i) {
        var cost = num(w.costPerToken);
        return {
          id: str(w.id, "worker-" + (i + 1)),
          model: str(w.model, "Unknown model"),
          runtime: str(w.runtime),
          accelerator: str(w.accelerator),
          local: w.local === true,
          costPerToken: cost,
        };
      });

    var pipeline = mergeById(
      PIPELINE.map(function (p) {
        return { id: p.role, label: p.label, model: p.model, does: p.does };
      }),
      arr(src.pipeline)
        .filter(isObj)
        .map(function (p) {
          return Object.assign({}, p, { id: p.role || p.id });
        }),
      function (p, d) {
        return {
          role: str(p.id, d.id),
          label: str(p.label, d.label || str(p.id, d.id)),
          model: str(p.model, d.model || ""),
          does: str(p.does, d.does || ""),
        };
      },
    );

    var tickets = [];
    phases.forEach(function (p) {
      p.waves.forEach(function (w) {
        w.tickets.forEach(function (t) {
          tickets.push({ ticket: t, wave: w, phase: p });
        });
      });
    });

    var totalWeight =
      phases.reduce(function (s, p) {
        return s + p.weight;
      }, 0) || 1;
    var overall = fraction(metrics.overallProgress);
    if (overall === null)
      overall =
        phases.reduce(function (s, p) {
          return s + p.weight * p.progress;
        }, 0) / totalWeight;

    var rustTests = ratio(metrics.rustTests);
    var golden = ratio(metrics.goldenVectors);
    if (!rustTests)
      tickets.forEach(function (x) {
        rustTests = addRatio(rustTests, x.ticket.tests);
      });
    if (!golden)
      tickets.forEach(function (x) {
        golden = addRatio(golden, x.ticket.golden);
      });

    var workerById = {};
    workers.forEach(function (w) {
      workerById[w.id] = w;
    });
    var assigned = tickets.filter(function (x) {
      return x.ticket.worker;
    });
    var localAssigned = assigned.filter(function (x) {
      var w = workerById[x.ticket.worker];
      return w && w.local;
    });
    var localShare = fraction(metrics.localShare);
    var localShareDerived = false;
    if (localShare === null && assigned.length) {
      localShare = localAssigned.length / assigned.length;
      localShareDerived = true;
    }

    var currentPhase =
      phaseById[str(current.phase)] ||
      phases.filter(function (p) {
        return p.status === "in_progress";
      })[0] ||
      phases.filter(function (p) {
        return p.status === "pending";
      })[0] ||
      phases[phases.length - 1];
    var currentWave = null;
    var wantedWave = str(current.wave);
    currentPhase.waves.forEach(function (w) {
      if (w.id === wantedWave) currentWave = w;
    });
    if (!currentWave)
      currentWave =
        currentPhase.waves.filter(function (w) {
          return w.status === "in_progress";
        })[0] || null;

    var start = 0;
    phases.forEach(function (p) {
      p.share = p.weight / totalWeight;
      p.start = start;
      start += p.share;
      p.crates = crates
        .filter(function (c) {
          return c.phase === p.id;
        })
        .map(function (c) {
          return c.label;
        });
    });

    return {
      schemaVersion: num(src.schemaVersion) || 1,
      source: str(src.source, "unknown"),
      updatedAt: date(src.updatedAt),
      repo: {
        upstream: str(repo.upstream, "pingdotgg/t3code"),
        branch: str(repo.branch),
        commit: shortSha(repo.commit),
        url: str(repo.url),
      },
      current: { phase: currentPhase, wave: currentWave },
      phases: phases,
      crates: crates,
      layers: LAYERS,
      workers: workers,
      pipeline: pipeline,
      tickets: tickets,
      metrics: {
        overall: overall,
        overallFromInput: fraction(metrics.overallProgress) !== null,
        rustTests: rustTests,
        golden: golden,
        localShare: localShare,
        localShareDerived: localShareDerived,
        localAssigned: localAssigned.length,
        assigned: assigned.length,
      },
      cadence: {
        nightlyEveryHours: num(cadence.nightlyEveryHours) || 3,
        driftEveryHours: num(cadence.driftEveryHours) || num(cadence.nightlyEveryHours) || 3,
        lastNightlyAt: date(cadence.lastNightlyAt),
        lastDriftCheckAt: date(cadence.lastDriftCheckAt),
        upstreamBehind: num(cadence.upstreamBehind),
      },
    };
  }

  root.T3RustModel = { normalize: normalize, PHASES: PHASES, CRATES: CRATES };
})(typeof globalThis !== "undefined" ? globalThis : this);
