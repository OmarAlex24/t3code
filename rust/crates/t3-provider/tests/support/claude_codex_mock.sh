#!/bin/sh
# Committed (never written at test time): exec-ing a freshly written script races ETXTBSY with
# parallel tests that fork while it is open.
exec node "$(dirname "$0")/claude_codex_mock.mjs" "$@"
