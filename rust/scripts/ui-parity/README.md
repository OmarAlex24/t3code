# UI parity harness

Structural parity checks between the native Rune shell (`t3-ui-rune`) and the Nightly web
client, with a strict expected-failure manifest in the style of Ferrum's: every gap is either
fixed or tracked, and a tracked gap that closes must be removed.

## Scenarios

Twenty scenarios, each rendered in light and dark at 1440x900 from offline fixtures (no server):
`chat-rich-markdown`, `chat-active-turn`, `chat-composer-image-chips`, `settings-general`,
`settings-providers`, `settings-environments-map`, `settings-secrets`, `issues-split`,
`pull-requests-split`, `chat-attachments-collage`, `sidebar-populated`, `command-palette`,
`usage-modal`, and seven from dogfooding against Nightly on the Horizon fixture (28 linked pull
requests, three previous agents): `sidebar-hover-preview`, `surface-picker-split`,
`surface-files`, `surface-side-chat`, `chat-details-linked-prs`, `project-script-modal`,
`composer-multi-attachments`. `tests/nightly_behavior_parity.rs` in `t3-ui-rune` drives the same
fixture through the workflows (per-thread drafts and split panes, the hover card's glide, the
Files and Side chat surfaces, Settings → Secrets, the project script dialog, pasting).

## Run

`rust/scripts/ui-parity/run_all.sh` runs the whole gate: `cargo test -p t3-parity-harness`, the
export into a temporary directory it removes on exit, the comparison below, then the Nightly source
audit (when the checkout has `apps/web/src`). It exits with
`compare_parity.py`'s code (`0` clean, `1` an unlisted failure, `2` unreadable input), a failing
step's own exit code, `130` on SIGINT or `143` on SIGTERM — either signal kills the running
step's whole process tree within about two seconds.

Step by step, from the repository root:

```sh
(cd rust && cargo run -p t3-ui-rune -- --ui-parity-export /tmp/ui-parity)
python3 rust/scripts/ui-parity/compare_parity.py --rust-dir /tmp/ui-parity \
  --baselines rust/parity/nightly_baselines.json --xfail rust/parity/ui_parity_xfail.json
```

The export writes `<scenario>.<appearance>.png` and `<scenario>.<appearance>.snapshot.json`
(`UiParitySnapshot` in `t3-parity-harness`: keyed rects, visible texts, audit problems and
metrics). The export pins the clock to one instant, so labels counted from it — a live turn's
"Working for", a snoozed thread's wake — render the same on every run.

## Checks

Each scenario in `rust/parity/nightly_baselines.json` declares its checks. Check ids:

- `snapshot`: the file exists and names the expected scenario, appearance and viewport.
- `rect:<key>` / `absent:<key>`: a keyed element is on screen / is not.
- `rect:<key>.<x|y|w|h>`: a rect field within its tolerance.
- `metric:<name>`: a metric matches `expect`±`tol`, stays under `max`, is `empty`, or
  `includes`/`excludes` items.
- `text:<value>`: a visible text equals the value. `substring:<value>`: one contains it.
- `forbidden:<value>`: no visible text contains it.
- `audit`: at most `max_audit_problems` geometry audit problems.

## Nightly source audit

`audit_nightly_surface_parity.py` reads Nightly's TypeScript (`apps/web/src`, `packages/*/src`)
and fails, naming what is missing, when the Rust shell lacks a structure Nightly ships: the split
pane's surfaces and their keys, every Settings navigation page and its label, the details card's
sections and the sidebar's primitives. It also fails when a surface or dialog falls back to the
stub it replaced (`STUB_CHECKS`), or the split pane's state stops being kept per thread.
Beyond enum names, `DEEP_MARKER_CHECKS` and the trademark check enforce content-level parity —
notice auto-dismiss, the linked thread pane, global tooltips, centered Scroll to end, sidebar
draft indicators, global type scaling and font families, the New thread project picker, inline
`html_render`, Settings → Projects/Providers/Scheduled tasks parity, Usage → Limits pooled
accounts and price overrides — and R3 branding hygiene (no `T3 Code` bundle, wordmark or asset
reuse). `--self-test` plants each kind of drift in a scratch copy and proves it fails. Audit a newer Nightly than this checkout carries with
`NIGHTLY_ROOT=/path/to/t3code ./rust/scripts/ui-parity/run_all.sh`. Its `EXPECTED_GAPS` are strict
like the xfail manifest: a gap that closes must be removed.

## Expected failures

`rust/parity/ui_parity_xfail.json`:

```json
{ "version": 1, "xfails": { "settings-general.dark": { "metric:nav_width": "tracking link" } } }
```

Keys are `<scenario>.<appearance>` or `<scenario>.*` (both appearances). List only genuine,
tracked gaps. A listed check that passes (XPASS) or never runs (STALE) fails the run.

Exit codes: `0` clean, `1` an unlisted failure or a stale entry, `2` unreadable input.

## Nightly captures and composites (optional)

With a Nightly web client running and Playwright installed:

```sh
node rust/scripts/ui-parity/capture_nightly_playwright.mjs --url http://localhost:5733 \
  --baselines rust/parity/nightly_baselines.json --out /tmp/nightly-parity \
  --environment-id <env> --thread-id <thread>
```

It writes the same snapshot schema from the DOM (`getBoundingClientRect()` for each scenario's
`nightly.selectors`) plus PNGs. Running `compare_parity.py --rust-dir /tmp/nightly-parity`
re-checks the baselines against Nightly itself. Adding `--nightly-pngs /tmp/nightly-parity
--composites-out /tmp/composites` to a Rust comparison adds an SSIM column (informational) and
writes `[Nightly | Rust | Diff]` composites; both need Pillow and are skipped without it.
