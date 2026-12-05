#!/usr/bin/env bash
# Source from a worktree's rust/ dir: shared sccache, private target dir, capped jobs.
# Usage: source rust/scripts/worker-env.sh <lane-name>
lane="${1:?lane name}"
export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/sccache}"
export CARGO_TARGET_DIR="$HOME/.cache/t3-rust-target/$lane"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export RUSTC_WRAPPER="$(command -v sccache || true)"
