# `progress.json` contract

The site at `https://t3-rust.omaralex.dev` renders one JSON file. The migration pipeline owns that file at `rust/status/progress.json`. Until it exists, the build falls back to the snapshot in [`data/progress.initial.json`](data/progress.initial.json).

```sh
node rust/site/build.mjs                    # rust/status/progress.json, else data/progress.initial.json
node rust/site/build.mjs --source file.json # any other file
node rust/site/verify.mjs                   # build + headless Chrome checks, PNGs in /tmp/rust-site-preview
```

`dist/` is self-contained static output: `index.html` (prerendered, with the source JSON embedded), `styles.css`, `app.js`, `progress.json`, `favicon.svg`, `fonts/`, `CNAME`. It works from `file://` and from any static host. Over HTTP the page also fetches `progress.json` with `no-store` and re-renders if the deployed copy differs from the embedded one. That means you can refresh the data by replacing only `dist/progress.json`, without rebuilding.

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
      "weight": 30, // relative effort, any positive number
      "progress": 0.4, // 0..1 or 0..100. Overrides the derived value.
      "commit": "f8c8b4c5a3",
      "summary": "One sentence shown in the phase readout.",
      "deliverables": [{ "title": "sccache build cache", "status": "done" }],
      "waves": [
        {
          "id": "1A",
          "status": "in_progress", // default: derived from its tickets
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
    "overallProgress": 0.12, // overrides the weighted value
    "rustTests": { "passed": 1204, "total": 1250 },
    "goldenVectors": { "passed": 412, "total": 430 },
    "localShare": 0.87, // share of generated code from local workers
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

- **Status** is `done`, `in_progress` or `pending`. Aliases are accepted (`complete`, `merged`, `active`, `running`, `wip`, `review`, `in-progress`…). Anything unknown counts as `pending`.
- **Phases** `F0`–`F5` are always shown in order, even if absent, with default titles and weights (5 / 30 / 20 / 20 / 20 / 5). Phases are merged by `id`. Extra ids are appended after `F5`.
- **Phase progress** comes from `progress` when given. Otherwise `done` is 1 and `pending` is 0. An `in_progress` phase takes the mean of its waves, where each wave counts done tickets over total tickets. With no waves it uses its deliverables, and with nothing to count it is 0.
- **Overall progress** comes from `metrics.overallProgress`, else Σ(weight × progress) / Σ weight.
- **Rust tests** and **golden vectors** come from `metrics`, else the sum of the ticket-level `tests` and `golden` values. With neither, the KPI shows "—" and says no run has been reported.
- **Local share** comes from `metrics.localShare`, else the share of assigned tickets whose worker has `local: true`. The KPI note says which of the two it is.
- **Crates** inherit their status from their phase unless they set `status`. Crate `col`/`row`/`colSpan`/`rowSpan` place a block on the 3-column, 5-row section drawing. An extra crate without a position is skipped.
- Every string is HTML-escaped before rendering, and the embedded copy escapes `<`.
