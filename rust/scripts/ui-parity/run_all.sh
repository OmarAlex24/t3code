#!/usr/bin/env bash
# The UI parity gate in one command: the harness's own tests, a fresh export of every scenario
# into a temporary directory, and the comparison against the Nightly baselines. Run it from
# anywhere; extra arguments go to compare_parity.py. Exits with the first failing step's code.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
out="$(mktemp -d "${TMPDIR:-/tmp}/ui-parity.XXXXXX")"
trap 'rm -rf "$out"' EXIT
trap 'exit 130' INT TERM

cd "$repo/rust"
cargo test -p t3-parity-harness
cargo run -p t3-ui-rune -- --ui-parity-export "$out"

cd "$repo"
python3 rust/scripts/ui-parity/compare_parity.py --rust-dir "$out" \
  --baselines rust/parity/nightly_baselines.json --xfail rust/parity/ui_parity_xfail.json "$@"
