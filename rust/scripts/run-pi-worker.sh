#!/usr/bin/env bash
# Runs one Qwen4 `pi` worker on a ticket inside a worktree and records its JSON event stream.
# Usage: rust/scripts/run-pi-worker.sh <ticket-id> <worktree> <ticket.md> <log-dir> [attempt]
set -uo pipefail
ticket="$1" worktree="$2" ticket_file="$3" log_dir="$4" attempt="${5:-1}"
mkdir -p "$log_dir"
log="$log_dir/$ticket.attempt$attempt.jsonl"
cd "$worktree/rust" || exit 2
source scripts/worker-env.sh "$ticket"
prompt="$(cat QWEN_PREFIX.md "$ticket_file")"
start=$(date +%s)
pi -p --no-session --no-context-files --thinking low --mode json "$prompt" >"$log" 2>"$log_dir/$ticket.attempt$attempt.stderr"
status=$?
echo "{\"type\":\"t3_worker_exit\",\"ticket\":\"$ticket\",\"attempt\":$attempt,\"exitCode\":$status,\"wallSeconds\":$(( $(date +%s) - start ))}" >>"$log"
exit $status
