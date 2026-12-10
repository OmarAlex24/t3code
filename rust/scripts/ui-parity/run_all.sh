#!/usr/bin/env bash
# The UI parity gate in one command: the harness's own tests, a fresh export of every scenario
# into a temporary directory, and the comparison against the Nightly baselines. Run it from
# anywhere; extra arguments go to compare_parity.py. Exits with the first failing step's code,
# or 130 on SIGINT / 143 on SIGTERM after killing that step's whole process tree.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
out="$(mktemp -d "${TMPDIR:-/tmp}/ui-parity.XXXXXX")"
trap 'rm -rf "$out"' EXIT

# Each step runs as its own process group (`set -m` at spawn), and a signal reaches the
# foreground `wait` right away: hand the signal to the step's group, wait for it to die, then
# leave with the conventional code instead of waiting out cargo's build.
child=""
on_signal() {
    local signal=$1 code=$2
    trap - "$signal"
    if [[ -n "$child" ]]; then
        kill -"$signal" "-$child" 2>/dev/null || true
        wait "$child" 2>/dev/null || true
    fi
    exit "$code"
}
trap 'on_signal INT 130' INT
trap 'on_signal TERM 143' TERM

# Job status notices ("[1]+ Done") would pollute the output, so monitoring stays off except
# for the fork that places the step in its own process group.
run_step() {
    set -m
    "$@" & child=$!
    set +m
    wait "$child"
}

cd "$repo/rust"
run_step cargo test -p t3-parity-harness
run_step cargo run -p t3-ui-rune -- --ui-parity-export "$out"

cd "$repo"
run_step python3 rust/scripts/ui-parity/compare_parity.py --rust-dir "$out" \
  --baselines rust/parity/nightly_baselines.json --xfail rust/parity/ui_parity_xfail.json "$@"