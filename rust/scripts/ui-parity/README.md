# UI parity harness

Structural parity checks between the native Rune shell (`t3-ui-rune`) and the Nightly web
client, with a strict expected-failure manifest in the style of Ferrum's: every gap is either
fixed or tracked, and a tracked gap that closes must be removed.

## Scenarios

Twelve scenarios, each rendered in light and dark at 1440x900 from offline fixtures (no server):
`chat-rich-markdown`, `chat-active-turn`, `chat-composer-image-chips`, `settings-general`,
`settings-providers`, `settings-environments-map`, `issues-split`, `pull-requests-split`,
`chat-attachments-collage`, `sidebar-populated`, `command-palette`, `usage-modal`.

## Run

`rust/scripts/ui-parity/run_all.sh` runs the whole gate: `cargo test -p t3-parity-harness`, the
export into a temporary directory it removes on exit, then the comparison below. It exits with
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
