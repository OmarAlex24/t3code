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
      title: "Orchestrator + NDJSON replay",
      weight: 20,
      summary:
        "Event-sourced Orchestrator, EventSink and EffectWorker, accepted when Rust replays the TypeScript testkit's NDJSON transcripts.",
    },
    {
      id: "F3",
      title: "Pure providers + CLI drop-in",
      weight: 20,
      summary:
        "Provider adapters in pure Rust and a t3 binary that apps/desktop launches in place of Node.",
    },
    {
      id: "F4",
      title: "Native UI on Rune",
      weight: 20,
      summary:
        "Client UI on anomalyco/rune over t3-client-runtime, checked against apps/web by headless PNG.",
    },
    {
      id: "F5",
      title: "Nightly 3h + upstream tracker",
      weight: 5,
      summary:
        "Build, Rust tests and golden vectors every 3 hours, plus drift against everdoc snapshots.",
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

  // The surfaces the total is measured on. `baseline` names the upstreamBaseline count used as
  // the denominator; migrations have no everdoc entity, so their total comes from `parity`.
  var SURFACES = [
    {
      id: "migrations",
      chip: "SQLite",
      label: "SQLite migrations",
      short: "SQL",
      baseline: null,
      criterion: "Migration runs in t3-sqlite and the schema matches the TypeScript reference.",
    },
    {
      id: "schemas",
      chip: "Schemas",
      label: "Schemas",
      short: "Schemas",
      baseline: "schemas",
      criterion: "Rust re-encodes the schema's golden samples byte for byte.",
    },
    {
      id: "rpc",
      chip: "RPC",
      label: "RPC methods",
      short: "RPC",
      baseline: "rpc",
      criterion: "Method is served live over WebSocket by the Rust server.",
    },
    {
      id: "http",
      chip: "HTTP",
      label: "HTTP routes",
      short: "HTTP",
      baseline: "http",
      criterion: "Route is served by the Rust server with the same responses.",
    },
    {
      id: "mcp",
      chip: "MCP tools",
      label: "MCP tools",
      short: "MCP",
      baseline: "mcp",
      criterion: "Tool is exposed by the Rust MCP server with the same schema.",
    },
    {
      id: "cli",
      chip: "CLI commands",
      label: "CLI commands",
      short: "CLI",
      baseline: "cli",
      criterion: "Command runs from the Rust t3 binary with the same flags.",
    },
    {
      id: "flows",
      chip: "Flows",
      label: "Traced flows",
      short: "Flows",
      baseline: "flows",
      // A flow is verified through its trigger, which the RPC/HTTP/MCP/CLI surfaces already count.
      inTotal: false,
      criterion: "End-to-end flow from everdoc whose trigger passes against the Rust server.",
    },
    {
      id: "processes",
      chip: "Processes",
      label: "External processes",
      short: "Proc",
      baseline: "processes",
      criterion: "Spawned by Rust with the same arguments and environment.",
    },
    {
      id: "env",
      chip: "Env vars",
      label: "Environment variables",
      short: "Env",
      baseline: "env",
      criterion: "Read and honored by the Rust server.",
    },
  ];

  var PIPELINE = [
    {
      role: "architect",
      label: "Architect + adversarial review",
      model: "Gemini 4 Neon",
      does: "Plans phases, cuts waves into tickets, then attacks each wave from another provider before it closes.",
    },
    {
      role: "foreman",
      label: "Foreman + UI",
      model: "Claude Opus 5.5",
      does: "Writes lane skeletons, integrates and escalates worker output, designs this site and owns the Rune UI.",
    },
    {
      role: "workers",
      label: "Local workers",
      model: "Qwen4-35B-A3B",
      does: "Write the Rust for each ticket until it matches the golden fixtures.",
    },
  ];

  // Published API list prices, USD per 1M tokens. Tokens are only ever priced at their own
  // model's rate: Qwen4 at hosted Qwen4, Claude at Claude. `pricing.rates` overrides by model.
  var ANTHROPIC = {
    source: "Anthropic API list prices",
    url: "https://platform.claude.com/docs/en/about-claude/pricing",
  };
  var PRICING = {
    rates: [
      {
        model: "Qwen4-35B-A3B",
        input: 0.06,
        cacheRead: 0.003,
        output: 0.36,
        source: "OpenRouter list price for qwen/qwen4-35b-a3b",
        url: "https://openrouter.ai/qwen/qwen4-35b-a3b",
      },
      Object.assign({ model: "Claude Opus 5.5", input: 4, cacheRead: 0.2, output: 20 }, ANTHROPIC),
      Object.assign(
        { model: "Claude Sonnet 5.5", input: 2, cacheRead: 0.1, output: 10 },
        ANTHROPIC,
      ),
    ],
    subscriptions: ["Gemini 4 Neon", "Claude Opus 5.5", "Claude Sonnet 5.5"],
  };

  var STATUS_ALIASES = {
    done: "done",
    complete: "done",
    completed: "done",
    merged: "done",
    passed: "done",
    closed: "done",
    sealed: "done",
    in_progress: "in_progress",
    "in-progress": "in_progress",
    inprogress: "in_progress",
    active: "in_progress",
    running: "in_progress",
    wip: "in_progress",
    started: "in_progress",
    review: "in_progress",
    open: "in_progress",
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
  function count(v) {
    var n = num(v);
    return n === null || n < 0 ? null : n;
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
  function sum(list, key) {
    return list.reduce(function (s, x) {
      return s + (x[key] || 0);
    }, 0);
  }
  // cacheRead / (cacheRead + input): the same definition as the per-ticket promptCacheHitRatio.
  function cacheHit(cacheRead, input) {
    return cacheRead === null || input === null || cacheRead + input === 0
      ? null
      : cacheRead / (cacheRead + input);
  }

  function normalizeReview(r, waveHint) {
    if (!isObj(r)) return null;
    var id = str(r.id, "review");
    var m = id.match(/(\d+[a-z])$/i);
    var p0 = count(r.p0Closed);
    var p1 = count(r.p1Closed);
    return {
      id: id,
      wave: str(r.wave) || waveHint || (m ? m[1].toUpperCase() : null),
      status: status(r.status),
      adversarial: /adversarial/i.test(id) || r.adversarial === true,
      p0: p0,
      p1: p1,
      closed: p0 === null && p1 === null ? null : (p0 || 0) + (p1 || 0),
      commits: arr(r.closedIn).map(shortSha).filter(Boolean),
      closedAt: date(r.closedAt),
      evidence: arr(r.evidence)
        .map(function (e) {
          return str(e);
        })
        .filter(Boolean),
      fixes: [],
    };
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
      commit: shortSha(t.commit),
      commits: arr(t.commits).map(shortSha).filter(Boolean),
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
      review: normalizeReview(w.review, id),
      closedAt: date(w.closedAt),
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
    var weight = num(p.weight);
    if (weight === null || weight <= 0) weight = defaults.weight || 1;

    return {
      id: id,
      title: str(p.title, defaults.title || id),
      status: status(p.status),
      weight: weight,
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

  // Reviews live on a wave (`waves[].review`) or at the top level as `review` with an optional
  // `previous`. Review-fix tickets (ids like R1A-A) are moved under the review they answer.
  function attachReviews(phases, src) {
    var loose = [];
    if (isObj(src.review)) {
      loose.push(normalizeReview(src.review.previous));
      loose.push(normalizeReview(src.review));
    }
    arr(src.reviews).forEach(function (r) {
      loose.push(normalizeReview(r));
    });
    phases.forEach(function (p) {
      p.waves.forEach(function (w) {
        if (!w.review)
          w.review =
            loose.filter(function (r) {
              return r && r.wave === w.id;
            })[0] || null;
        if (!w.review) return;
        var fixPrefix = new RegExp("^R" + w.id.replace(/[^A-Za-z0-9]/g, "") + "\\b", "i");
        w.review.fixes = w.tickets.filter(function (t) {
          return fixPrefix.test(t.id);
        });
        w.tickets = w.tickets.filter(function (t) {
          return !fixPrefix.test(t.id);
        });
      });
    });
  }

  // A wave whose tickets are merged but whose review is still open shows as in progress.
  function stepsOf(p) {
    if (!p.waves.length)
      return p.deliverables.map(function (d) {
        return { status: d.status };
      });
    var steps = [];
    p.waves.forEach(function (w) {
      w.display =
        w.status === "done" && w.review && w.review.status !== "done" ? "in_progress" : w.status;
      steps.push({ status: w.display });
      if (w.review) steps.push({ status: w.review.status });
    });
    return steps;
  }

  function normalizeParity(src) {
    var parity = isObj(src.parity) ? src.parity : null;
    var baseline = isObj(src.upstreamBaseline) ? src.upstreamBaseline : null;
    var byId = {};
    arr(parity && parity.surfaces).forEach(function (s) {
      if (isObj(s) && str(s.id)) byId[str(s.id)] = s;
    });
    var surfaces = SURFACES.map(function (d) {
      var s = byId[d.id] || {};
      var total = d.baseline ? (baseline ? count(baseline[d.baseline]) : null) : count(s.total);
      var ported = parity ? count(s.ported) : null;
      if (ported !== null && total !== null) ported = Math.min(ported, total);
      var f = ported !== null && total ? ported / total : null;
      return {
        id: d.id,
        label: d.label,
        chip: d.chip,
        short: d.short,
        total: total,
        ported: ported,
        fraction: f,
        status: f === null ? "pending" : f >= 1 ? "done" : f > 0 ? "in_progress" : "pending",
        criterion: str(s.criterion, d.criterion),
        note: str(s.note),
        inTotal: d.inTotal !== false,
        share: 0,
        start: 0,
      };
    });
    var totalled = surfaces.filter(function (s) {
      return s.inTotal;
    });
    var complete = totalled.every(function (s) {
      return s.total !== null && s.ported !== null;
    });
    var units = sum(totalled, "total");
    var ported = sum(totalled, "ported");
    var start = 0;
    totalled.forEach(function (s) {
      s.share = units ? (s.total || 0) / units : 0;
      s.start = start;
      start += s.share;
    });
    var excluded = arr(parity && parity.excluded)
      .filter(isObj)
      .map(function (e) {
        return { label: str(e.label, str(e.kind, "other")), count: count(e.count) };
      })
      .filter(function (e) {
        return e.count !== null;
      });
    var blocks = arr(parity && parity.blocks)
      .filter(isObj)
      .map(function (b, i) {
        var g = isObj(b.gate) ? b.gate : {};
        var gate = ratio(g);
        return {
          id: str(b.id, "block-" + (i + 1)),
          title: str(b.title, "Untitled block"),
          phase: str(b.phase),
          status: status(b.status),
          body: str(b.body, ""),
          gate: gate
            ? {
                passed: gate.passed,
                total: gate.total,
                label: str(g.label, ""),
                source: str(g.source),
              }
            : null,
        };
      });
    return {
      present: !!parity,
      complete: complete && units > 0,
      overall: complete && units > 0 ? ported / units : null,
      ported: ported,
      units: units,
      surfaces: surfaces,
      excluded: excluded,
      excludedUnits: sum(excluded, "count"),
      blocks: blocks,
      rule: str(parity && parity.rule),
      measuredAt: date(parity && parity.measuredAt),
      commit: shortSha(parity && parity.commit),
      baseline: baseline
        ? {
            channel: str(baseline.channel),
            ref: str(baseline.ref),
            commit: shortSha(baseline.commit),
            fetchedAt: date(baseline.fetchedAt),
            stale: baseline.stale === true,
            hash: str(baseline.contentHash),
            hashMatches:
              !parity || !str(parity.baselineContentHash)
                ? null
                : str(parity.baselineContentHash) === str(baseline.contentHash),
          }
        : null,
    };
  }

  function normalizeTelemetry(src) {
    var tel = isObj(src.telemetry) ? src.telemetry : {};
    var t = isObj(tel.totals) ? tel.totals : {};
    var lines = isObj(src.totals) ? src.totals : {};
    var passes = isObj(tel.passes)
      ? Object.keys(tel.passes).map(function (id) {
          var p = isObj(tel.passes[id]) ? tel.passes[id] : {};
          var m = id.match(/^([a-z]+)-(.+)$/i);
          return {
            id: id,
            label: m ? m[1].charAt(0).toUpperCase() + m[1].slice(1) + " " + m[2].toUpperCase() : id,
            tickets: count(p.tickets),
            turns: count(p.turns),
            toolCalls: count(p.toolCalls),
            input: count(p.inputTokens),
            output: count(p.outputTokens),
            reasoning: count(p.reasoningTokens),
            cacheRead: count(p.cacheReadTokens),
            hit: cacheHit(count(p.cacheReadTokens), count(p.inputTokens)),
            wallSeconds: count(p.waveWallSeconds),
          };
        })
      : [];
    var escalations = arr(tel.escalations).filter(isObj);
    var byWorkers = count(lines.rustLinesByPiWorkers);
    var byCoordinator = count(lines.rustLinesByCoordinator);
    var attributed =
      byWorkers !== null && byCoordinator !== null ? byWorkers + byCoordinator : null;
    return {
      tickets: count(t.tickets),
      attempts: count(t.attempts),
      turns: count(t.turns),
      toolCalls: count(t.toolCalls),
      input: count(t.inputTokens),
      output: count(t.outputTokens),
      reasoning: count(t.reasoningTokens),
      cacheRead: count(t.cacheReadTokens),
      hit: cacheHit(count(t.cacheReadTokens), count(t.inputTokens)),
      laneSeconds: count(t.workerWallSecondsSum),
      wallSeconds: count(t.waveWallSeconds),
      breakerTrips: count(t.circuitBreakerTrips),
      passes: passes,
      escalations: escalations.length,
      escalationLines: escalations.reduce(function (s, e) {
        return s + (count(e.lines) || 0);
      }, 0),
      lines: {
        workers: byWorkers,
        coordinator: byCoordinator,
        attributed: attributed,
        workerShare: attributed ? byWorkers / attributed : null,
        generated: count(lines.rustLinesGeneratedByPiTools),
        inCrates: count(lines.rustLinesInCrates),
      },
    };
  }

  function normalizeRate(r) {
    if (!isObj(r) || !str(r.model)) return null;
    var rate = {
      model: str(r.model),
      input: count(r.input),
      cacheRead: count(r.cacheRead),
      output: count(r.output),
      source: str(r.source),
      url: str(r.url),
    };
    return rate.input === null || rate.cacheRead === null || rate.output === null ? null : rate;
  }

  // USD for a token bill at per-1M rates. Reasoning is not a term: pi reports it inside `output`.
  function bill(tokens, rate) {
    if (!rate || tokens.input === null || tokens.cacheRead === null || tokens.output === null)
      return null;
    var lines = {
      input: (tokens.input * rate.input) / 1e6,
      cacheRead: (tokens.cacheRead * rate.cacheRead) / 1e6,
      output: (tokens.output * rate.output) / 1e6,
    };
    return {
      model: rate.model,
      rate: rate,
      lines: lines,
      total: lines.input + lines.cacheRead + lines.output,
    };
  }

  function normalizeCost(src, telemetry, workers) {
    var p = isObj(src.pricing) ? src.pricing : {};
    var tel = isObj(src.telemetry) ? src.telemetry : {};
    var byModel = {};
    PRICING.rates.concat(arr(p.rates)).forEach(function (r) {
      var rate = normalizeRate(r);
      if (rate) byModel[rate.model] = rate;
    });
    var rateFor = function (model) {
      return (model && byModel[model]) || null;
    };
    var phases = [];
    telemetry.passes.forEach(function (x) {
      var m = x.id.match(/-(\d+)[a-z]*$/i);
      if (m && phases.indexOf(m[1]) < 0) phases.push(m[1]);
    });
    var local = workers.filter(function (w) {
      return w.local;
    });
    var qwen = {
      model: local[0] ? local[0].model : null,
      runtime: local[0] ? local[0].runtime : null,
      accelerator: local[0] ? local[0].accelerator : null,
      tokens: {
        input: telemetry.input,
        cacheRead: telemetry.cacheRead,
        output: telemetry.output,
        reasoning: telemetry.reasoning,
      },
      volume:
        telemetry.input === null || telemetry.cacheRead === null || telemetry.output === null
          ? null
          : telemetry.input + telemetry.cacheRead + telemetry.output,
    };
    qwen.equivalent = bill(qwen.tokens, rateFor(qwen.model));
    var metered = {};
    arr(tel.frontier)
      .filter(isObj)
      .forEach(function (f) {
        var model = str(f.model);
        if (model)
          metered[model] = {
            input: count(f.inputTokens),
            cacheRead: count(f.cacheReadTokens),
            output: count(f.outputTokens),
          };
      });
    var subs = arr(p.subscriptions).map(str).filter(Boolean);
    var frontier = (subs.length ? subs : PRICING.subscriptions).map(function (model) {
      var tokens = metered[model] || null;
      return {
        model: model,
        tokens: tokens,
        equivalent: tokens ? bill(tokens, rateFor(model)) : null,
        rated: rateFor(model) !== null,
      };
    });
    return {
      frontierRates: frontier
        .map(function (f) {
          return rateFor(f.model);
        })
        .filter(Boolean),
      phases: phases,
      qwen: qwen,
      frontier: frontier,
    };
  }

  function lastOf(list) {
    return list.length ? list[list.length - 1] : null;
  }

  // Newest first: the current wave, then every closed wave, review and wave-less phase. A time is
  // shown only when the data carries one: `closedAt`, or `updatedAt` for the step whose closing
  // commit is the record's head commit.
  function activityOf(phases, currentPhase, currentWave, headCommit, updatedAt) {
    var log = [];
    phases.forEach(function (p) {
      if (!p.waves.length && p.status === "done")
        log.push({
          kind: "phase",
          status: "done",
          phase: p,
          commits: p.commit ? [p.commit] : [],
          at: null,
        });
      p.waves.forEach(function (w) {
        var commits = [];
        w.tickets.forEach(function (t) {
          (t.commits.length ? t.commits : t.commit ? [t.commit] : []).forEach(function (c) {
            if (commits.indexOf(c) < 0) commits.push(c);
          });
        });
        var final = lastOf(
          w.tickets
            .map(function (t) {
              return t.commit;
            })
            .filter(Boolean),
        );
        if (w.status === "done")
          log.push({
            kind: "wave",
            status: "done",
            phase: p,
            wave: w,
            commits: commits,
            commit: final,
            at: w.closedAt,
          });
        if (w.review && w.review.status === "done")
          log.push({
            kind: "review",
            status: "done",
            phase: p,
            wave: w,
            review: w.review,
            commits: w.review.commits,
            at: w.review.closedAt,
          });
      });
    });
    log.reverse();
    log.forEach(function (e) {
      if (e.commit === undefined) e.commit = lastOf(e.commits);
      e.head = !!headCommit && e.commits.indexOf(headCommit) >= 0;
    });
    var head = log.filter(function (e) {
      return e.head;
    })[0];
    if (head && !head.at) head.at = updatedAt;
    var now = currentWave || currentPhase;
    // A done wave whose review is still open is the current step, as on the roadmap.
    var reviewOpen = !!(now && now.review && now.review.status !== "done");
    if (now && (now.status !== "done" || reviewOpen))
      log.unshift({
        kind: "now",
        status: reviewOpen ? "in_progress" : now.status,
        phase: currentPhase,
        wave: currentWave,
        commits: [],
        commit: null,
        at: null,
      });
    return log;
  }

  function normalize(raw) {
    var src = isObj(raw) ? raw : {};
    var repo = isObj(src.repo) ? src.repo : {};
    var current = isObj(src.current) ? src.current : {};
    var metrics = isObj(src.metrics) ? src.metrics : {};
    var cadence = isObj(src.cadence) ? src.cadence : {};

    var phases = mergeById(PHASES, src.phases, normalizePhase);
    attachReviews(phases, src);
    var phaseById = {};
    phases.forEach(function (p) {
      phaseById[p.id] = p;
      var steps = stepsOf(p);
      p.steps = {
        total: steps.length,
        done: steps.filter(function (s) {
          return s.status === "done";
        }).length,
        active: steps.filter(function (s) {
          return s.status === "in_progress";
        }).length,
      };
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
        return {
          id: str(w.id, "worker-" + (i + 1)),
          model: str(w.model, "Unknown model"),
          runtime: str(w.runtime),
          accelerator: str(w.accelerator),
          local: w.local === true,
          costPerToken: num(w.costPerToken),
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
    var reviews = [];
    phases.forEach(function (p) {
      p.waves.forEach(function (w) {
        w.tickets.concat(w.review ? w.review.fixes : []).forEach(function (t) {
          tickets.push({ ticket: t, wave: w, phase: p });
        });
        if (w.review) reviews.push(w.review);
      });
    });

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

    var totalWeight =
      phases.reduce(function (s, p) {
        return s + p.weight;
      }, 0) || 1;
    phases.forEach(function (p) {
      p.share = p.weight / totalWeight;
      p.crates = crates
        .filter(function (c) {
          return c.phase === p.id;
        })
        .map(function (c) {
          return c.label;
        });
    });

    var closedReviews = reviews.filter(function (r) {
      return r.status === "done";
    });
    var telemetry = normalizeTelemetry(src);
    var localShare = num(metrics.localShare);
    if (localShare === null || localShare < 0 || localShare > 1)
      localShare = telemetry.lines.workerShare;
    var updatedAt = date(src.updatedAt);
    var headCommit = shortSha(repo.commit);

    return {
      schemaVersion: num(src.schemaVersion) || 1,
      source: str(src.source, "unknown"),
      updatedAt: updatedAt,
      repo: {
        upstream: str(repo.upstream, "pingdotgg/t3code"),
        branch: str(repo.branch),
        commit: headCommit,
        url: str(repo.url),
      },
      current: { phase: currentPhase, wave: currentWave },
      phases: phases,
      crates: crates,
      layers: LAYERS,
      workers: workers,
      pipeline: pipeline,
      tickets: tickets,
      reviews: reviews,
      activity: activityOf(phases, currentPhase, currentWave, headCommit, updatedAt),
      parity: normalizeParity(src),
      telemetry: telemetry,
      cost: normalizeCost(src, telemetry, workers),
      metrics: {
        rustTests: rustTests,
        golden: golden,
        e2e: ratio(metrics.e2eChecks),
        localShare: localShare,
        findingsClosed: closedReviews.length
          ? closedReviews.reduce(function (s, r) {
              return s + (r.closed || 0);
            }, 0)
          : null,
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

  root.T3RustModel = {
    normalize: normalize,
    PHASES: PHASES,
    CRATES: CRATES,
    SURFACES: SURFACES,
  };
})(typeof globalThis !== "undefined" ? globalThis : this);
