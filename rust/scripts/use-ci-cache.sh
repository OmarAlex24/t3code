#!/usr/bin/env bash
# Source before cargo commands in a cache-enabled sandbox:
#   source rust/scripts/use-ci-cache.sh
# This file never prints CI_CACHE_URL, CI_CACHE_SANDBOX_KEY, or session tokens.

_t3_ci_cache_fallback() {
  echo "ci-cache: unavailable; building without sccache" >&2
  export RUSTC_WRAPPER=""
  return 0
}

_t3_ci_cache_setup() {
  [ -f "$HOME/.ci-cache/ci-cache-env.sh" ] || return 1
  [ -n "${CI_CACHE_SANDBOX_KEY:-}" ] || return 1

  if ! command -v sccache >/dev/null 2>&1; then
    [ -f "$HOME/.ci-cache/install-sccache.sh" ] || return 1
    bash "$HOME/.ci-cache/install-sccache.sh" >/dev/null 2>&1 || return 1
  fi

  if ! command -v sccache >/dev/null 2>&1; then
    for _t3_ci_cache_bin in ${CI_CACHE_BIN_DIR:+"$CI_CACHE_BIN_DIR"} "$HOME/.local/bin" "$HOME/.cargo/bin"; do
      if [ -n "$_t3_ci_cache_bin" ] && [ -x "$_t3_ci_cache_bin/sccache" ]; then
        PATH="$_t3_ci_cache_bin:$PATH"
        export PATH
        break
      fi
    done
  fi
  command -v sccache >/dev/null 2>&1 || return 1

  # rust-nightly-release.yml sets this for CI; CARGO_TERM_COLOR reaches rustc and is part
  # of sccache's keys, so the sandbox must use the same value to share compiled crates.
  export CARGO_TERM_COLOR=always
  bash "$HOME/.ci-cache/ci-cache-env.sh" >/dev/null 2>&1 || return 1
  [ -f "$HOME/.ci-cache.env" ] || return 1
  . "$HOME/.ci-cache.env" >/dev/null 2>&1 || return 1
  [ "${RUSTC_WRAPPER:-}" = "sccache" ] || return 1

  echo "ci-cache: active (sccache enabled)"
  return 0
}

if ! _t3_ci_cache_setup; then
  _t3_ci_cache_fallback
fi

unset _t3_ci_cache_bin
unset -f _t3_ci_cache_setup _t3_ci_cache_fallback 2>/dev/null || true
return 0 2>/dev/null || exit 0
