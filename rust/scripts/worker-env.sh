#!/usr/bin/env bash
# Source from a worktree's rust/ dir: private target dir, capped jobs, shared sccache when installed.
# Usage: source rust/scripts/worker-env.sh <lane-name>
lane="${1:?lane name}"
export CARGO_TARGET_DIR="$HOME/.cache/t3-rust-target/$lane"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
[ -x "$HOME/.cargo/bin/sccache" ] && case ":$PATH:" in *":$HOME/.cargo/bin:"*) ;; *) export PATH="$HOME/.cargo/bin:$PATH" ;; esac
if command -v sccache >/dev/null 2>&1; then
  export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/sccache}"
  export RUSTC_WRAPPER="sccache"
fi
