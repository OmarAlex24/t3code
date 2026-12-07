# `progress.json` contract

The site at `https://t3-rust.omaralex.dev` renders one JSON file. The migration pipeline owns that file at `rust/status/progress.json`. Until it exists, the build falls back to the snapshot in [`data/progress.initial.json`](data/progress.initial.json).

```sh
node rust/site/build.mjs                    # rust/status/progress.json, else data/progress.initial.json
node rust/site/build.mjs --source file.json # any other file
node rust/site/verify.mjs                   # build + headless Chrome checks, PNGs in /tmp/rust-site-preview
                                            # (recomputes the total and the API cost equivalents from dist/progress.json)
```

`dist/` is self-contained static output: `index.html` (prerendered, with the source JSON embedded), `styles.css`, `app.js`, `progress.json`, `favicon.svg`, `fonts/`, `CNAME`. It works from `file://` (as a snapshot) and from any static host. Over HTTP the page polls `progress.json` with `no-store` every 30 seconds while the tab is visible (and on the topbar refresh button), re-renders when the deployed copy differs, and notes a new `repo.commit`. A failed or unreadable fetch keeps the data on screen and the topbar says "Offline". That means you can refresh the data by replacing only `dist/progress.json`, without rebuilding.

A file that is not valid JSON fails the build so stale numbers are never published. Anything else is tolerated: missing fields get defaults, unknown fields are ignored, and wrong types are treated as missing.

## Shape

Every field is optional. The values below are examples.

```jsonc
{
  "schemaVersion": 1,
  "updatedAt": "2026-12-05T23:53:00Z", // ISO 8601. Shown in UTC.
  "repo": {
    "upstream": "pingdotgg/t3code", // default
    "branch": "rust/wave-1a", // shown in the status pill when present
    "commit": "f8c8b4c5a3", // trimmed to 10 chars
  },
  "current": { "phase": "F1", "wave": "1A" }, // default: first in_progress phase and its first in_progress wave

  "phases": [
    {
      "id": "F1", // F0..F5 are canonical, see below
      "title": "Core/RPC/SQLite",
      "status": "in_progress",
      "weight": 30, // planning estimate of relative effort, any positive number
      "commit": "f8c8b4c5a3",
      "summary": "One sentence shown in the phase readout.",
      "deliverables": [{ "title": "sccache build cache", "status": "done" }],
      "waves": [
        {
          "id": "1A",
          "status": "in_progress", // default: derived from its tickets
          "closedAt": "2026-12-05T16:02:00Z", // optional; dates the wave in the activity log
          // optional; or top-level `review` / `review.previous` / `reviews[]` matched by id suffix (adversarial-1a → 1A)
          "review": {
            "id": "adversarial-1a",
            "status": "closed",
            "p0Closed": 2,
            "p1Closed": 8,
            "closedIn": ["770e461988"],
            "closedAt": "2026-12-05T18:20:00Z", // optional; dates the review in the activity log
            "evidence": ["..."],
          },
          "tickets": [
            {
              "id": "F1-01",
              "title": "Contract codecs", // optional. Rows fall back to "Wave 1A".
              "status": "in_progress",
              "worker": "pi-1", // matches workers[].id
              "crate": "t3-contracts",
              "golden": { "passed": 38, "total": 40 },
              "tests": { "passed": 120, "total": 124 },
            },
          ],
        },
      ],
    },
  ],

  "workers": [
    {
      "id": "pi-1",
      "model": "Qwen4-35B-A3B",
      "runtime": "pi",
      "accelerator": "Splash DFlash2",
      "local": true,
      "costPerToken": 0,
    },
  ],

  "pipeline": [
    // default: Gemini 4 Neon → Claude Opus 5.5 → local workers
    { "role": "architect", "label": "Architect", "model": "Gemini 4 Neon", "does": "..." },
  ],

  "crates": [
    // default: the nine-crate workspace map
    { "id": "t3-rpc", "phase": "F1", "status": "done", "replaces": "server/ws.ts" },
  ],

  "metrics": {
    "rustTests": { "passed": 1204, "total": 1250 },
    "goldenVectors": { "passed": 412, "total": 430 },
    "e2eChecks": { "passed": 29, "total": 29 }, // live TS client vs Rust server
    "localShare": 0.912, // optional; default: the Qwen4 share of Rust lines below
  },

  // Denominators: written by rust/scripts/sync-everdoc-counts.mjs, which replaces this key wholesale.
  "upstreamBaseline": {
    "schemas": 4202,
    "rpc": 299,
    "http": 117,
    "cli": 151,
    "mcp": 99,
    "processes": 72,
    "env": 370,
    "flows": 767,
    "commit": "c0eed7328d…",
    "ref": "v0.1.14",
    "channel": "stable",
    "fetchedAt": "…",
    "stale": false,
    "contentHash": "…",
  },

  // Numerators. A separate key so the baseline sync never overwrites it.
  "parity": {
    "baselineContentHash": "…", // the upstreamBaseline these counts were measured against
    "surfaces": [
      // ids: migrations, schemas, rpc, http, mcp, cli, flows, processes, env
      { "id": "migrations", "ported": 131, "total": 131, "criterion": "…", "note": "…" }, // only migrations carries `total`
      { "id": "schemas", "ported": 78, "criterion": "…" },
    ],
    "excluded": [{ "kind": "ipc-channel", "label": "desktop IPC channels", "count": 163 }], // listed, not counted
    "blocks": [
      {
        "id": "orchestration-v2",
        "title": "Orchestration V2",
        "phase": "F2",
        "status": "pending",
        "body": "…",
        "gate": {
          "label": "NDJSON transcripts replayed",
          "passed": 0,
          "total": 161,
          "source": "…",
        },
      },
    ],
  },

  "totals": {
    "rustLinesByPiWorkers": 16170,
    "rustLinesByCoordinator": 809,
    "rustLinesGeneratedByPiTools": 6088,
    "rustLinesInCrates": 22849,
  },
  "telemetry": {
    "totals": {
      "tickets": 11,
      "attempts": 11,
      "turns": 982,
      "toolCalls": 1056,
      "inputTokens": 0,
      "outputTokens": 0,
      "reasoningTokens": 0,
      "cacheReadTokens": 0,
      "workerWallSecondsSum": 0,
      "waveWallSeconds": 0,
      "circuitBreakerTrips": 0,
    },
    "passes": { "wave-1a": { "…": "same fields as totals" } },
    "escalations": [{ "ticket": "F1-03", "lines": 13, "reason": "…" }],
    // Subscription models, once their usage is measured. Absent = "Not metered in repo".
    "frontier": [
      { "model": "Claude Opus 5.5", "inputTokens": 0, "cacheReadTokens": 0, "outputTokens": 0 },
    ],
  },

  // Optional. Defaults: the published list prices below, USD per 1M tokens. Entries override by `model`.
  "pricing": {
    "rates": [
      {
        "model": "Qwen4-35B-A3B", // matches workers[].model
        "input": 0.06,
        "cacheRead": 0.003,
        "output": 0.36,
        "source": "OpenRouter list price for qwen/qwen4-35b-a3b",
        "url": "https://openrouter.ai/qwen/qwen4-35b-a3b",
      },
      {
        "model": "Claude Opus 5.5",
        "input": 4,
        "cacheRead": 0.2,
        "output": 20,
        "source": "…",
        "url": "…",
      },
      {
        "model": "Claude Sonnet 5.5",
        "input": 2,
        "cacheRead": 0.1,
        "output": 10,
        "source": "…",
        "url": "…",
      },
    ],
    "subscriptions": ["Gemini 4 Neon", "Claude Opus 5.5", "Claude Sonnet 5.5"],
  },

  "cadence": {
    "nightlyEveryHours": 3,
    "driftEveryHours": 3,
    "lastNightlyAt": "2026-12-06T03:00:00Z",
    "lastDriftCheckAt": "2026-12-06T03:00:00Z",
    "upstreamBehind": 17, // commits behind upstream main
  },
}
```

## Rules the page applies

- **Status** is `done`, `in_progress` or `pending`. Aliases are accepted (`complete`, `merged`, `closed`, `sealed`, `active`, `running`, `wip`, `review`, `open`, `in-progress`…). Anything unknown counts as `pending`.
- **Total** (the hero figure) is Σ `parity.surfaces[].ported` ÷ Σ totals, where each total is the matching `upstreamBaseline` count and migrations use their own `total`. Every unit weighs the same. A `ported` above its total is clamped. If `parity` is missing, or any surface lacks a number, the hero shows "—"; nothing falls back to phase weights. There is no override field.
- **Schemas ported** is measured with `node rust/site/count-schemas.mjs [--snapshot <file>]`: an everdoc schema entity counts when a golden fixture entry in `rust/golden/contracts/` or `rust/golden/wire/rpc_v4.json` has the same name and source file. Unions are left out while most of their variants stay opaque JSON. Record the result with the snapshot's `contentHash` as `parity.baselineContentHash`; when it differs from `upstreamBaseline.contentHash`, the ledger says the counts are from an older baseline.
- **Phases** `F0`–`F5` are always shown in order, even if absent, with default titles and weights (5 / 30 / 20 / 20 / 20 / 5). Phases are merged by `id`. Extra ids are appended after `F5`. Weights only appear as a "planning estimate".
- **Steps** (roadmap milestones) are a phase's waves plus each wave's review, or its deliverables when it has no waves. A wave whose status is `done` but whose review is not shows as open (`[~]`). Review-fix tickets whose id starts with `R` + the wave id (`R1A-A`) are listed under that review.
- **Rust tests** and **golden vectors** come from `metrics`, else the sum of the ticket-level `tests` and `golden` values. With neither, the KPI shows "—" and says no run has been reported.
- **Qwen4 share** is `totals.rustLinesByPiWorkers` ÷ (`rustLinesByPiWorkers` + `rustLinesByCoordinator`). Generated lines are shown apart. The "Local Rust" KPI shows `metrics.localShare` when set, else this share.
- **Activity** lists the current wave, then every closed wave, review and wave-less phase, newest first, each with its closing commit. A step shows a time only from its own `closedAt`, or `updatedAt` for the step whose commits include `repo.commit`; nothing else is dated.
- **Tokens** come only from `telemetry`. Prompt cache hit is `cacheReadTokens` ÷ (`cacheReadTokens` + `inputTokens`), the same definition as the per-ticket `promptCacheHitRatio`. Models without telemetry show "Not metered in repo", never an estimate.
- **Token volume & API equivalent** prices tokens only at their own model's rate, never another model's. `telemetry.totals` is the local workers' usage, so it is priced at the `pricing.rates` entry whose `model` equals the local `workers[].model` (by default the hosted Qwen4-35B-A3B list price: $0.06 input, $0.003 cache read, $0.36 output per 1M; Phase 1's 91,444,450 tokens come to $0.82). The bill is (`inputTokens` × input + `cacheReadTokens` × cacheRead + `outputTokens` × output) ÷ 1M. With no rate for that model, no dollar figure is shown. `reasoningTokens` is not a term: `pi` reports it as a subset of `outputTokens`, so adding it would charge it twice. Cache writes are not recorded and are left out; electricity and hardware are not metered. Each `pricing.subscriptions` model is labelled "Subscription (frontier)" and priced at its own Claude rate only from a matching `telemetry.frontier` entry; until then it reads "Not metered in repo". Amounts under half a cent read "<$0.01", so the page never shows "$0".
- **Crates** inherit their status from their phase unless they set `status`. Crate `col`/`row`/`colSpan`/`rowSpan` place a block on the 3-column, 5-row section drawing. An extra crate without a position is skipped.
- Every string is HTML-escaped before rendering, and the embedded copy escapes `<`.
