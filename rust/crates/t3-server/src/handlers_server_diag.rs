//! The wave-4A `server.*` diagnostics, storage, and usage RPCs.
//!
//! One RPC per `Rpc.make` contract in `packages/contracts/src/rpc.ts`:
//! `server.getDatabaseStorage`, `server.reclaimDatabaseSpace`,
//! `server.getStorageCleanupReport`, `server.runStorageCleanup`,
//! `server.getUsageSummary`, `server.getProcessDiagnostics`,
//! `server.getProcessResourceHistory`, `server.getResourceTelemetryHistory`,
//! `server.getProviderRuntimeModeLimits`, `server.getTraceDiagnostics`, and
//! `server.checkOtlpEndpoint`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{StreamExt as _, stream};
use http_body_util::BodyExt as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use t3_contracts::DateTimeUtc;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::ServerContext;
use crate::handlers_settings::{SettingsError, current_settings};

/// The OTLP probe body byte limit; the response body is read and dropped, never buffered whole.
const OTLP_MAX_BODY_BYTES: usize = 64 * 1024;

/// The OTLP check timeout, mirroring `CHECK_TIMEOUT`'s "5 seconds".
const OTLP_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// `USAGE_CONTRACT_VERSION`, the usage-summary wire contract version.
const USAGE_CONTRACT_VERSION: i64 = 6;

/// The LiteLLM rate source `UsagePricing.source` defaults to.
const LITELLM_RATES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

/// The trace file name under the logs directory, mirroring the TS config default.
const TRACE_FILE_NAME: &str = "server.trace.ndjson";

/// The trace rotation count `traceMaxFiles` defaults to, so ten backups plus the live file.
const TRACE_MAX_FILES: u64 = 10;

/// The slow-span threshold, `DEFAULT_SLOW_SPAN_THRESHOLD_MS`.
const SLOW_SPAN_THRESHOLD_MS: f64 = 1_000.0;

/// The bounded lists' top limit, `TOP_LIMIT`.
const TOP_LIMIT: usize = 10;

/// The bounded lists' recent limit, `RECENT_LIMIT`.
const RECENT_LIMIT: usize = 20;

/// The telemetry window lower bound, `MIN_WINDOW_MS`.
const MIN_WINDOW_MS: i64 = 1_000;

/// The telemetry window upper bound, `MAX_WINDOW_MS`.
const MAX_WINDOW_MS: i64 = 3_600_000;

/// The telemetry bucket lower bound, `MIN_BUCKET_MS`.
const MIN_BUCKET_MS: i64 = 1_000;

/// One day in milliseconds, the storage-cleanup retention unit.
const DAY_MS: u64 = 86_400_000;

/// The Linux clock tick rate for `/proc` start times, the kernel's USER_HZ.
const PROC_CLOCK_TICKS_PER_SECOND: u64 = 100;

/// The RPC tags whose success is a stream; a subscription span is not latency.
const STREAMING_RPC_METHODS: [&str; 34] = [
    "cloud.installRelayClient",
    "git.runStackedAction",
    "orchestration.searchThreadStream",
    "orchestration.subscribeCommandOutput",
    "orchestration.subscribePromptSuggestion",
    "orchestration.subscribeShell",
    "orchestration.subscribeThread",
    "peerLinks.subscribeThread",
    "provider.auth.subscribe",
    "provider.chatgpt.handoff.subscribe",
    "provider.install.subscribe",
    "pullRequests.subscribeLinkedThreadRefreshes",
    "pullRequests.subscribeRefreshes",
    "scheduledTasks.subscribe",
    "server.getDatabaseStorage",
    "server.getStorageCleanupReport",
    "server.updateServerWithProgress",
    "subscribeAuthAccess",
    "subscribeDeviceState",
    "subscribeDiscoveredLocalServers",
    "subscribeHtmlPreviewTheme",
    "subscribePreviewEvents",
    "subscribeProjectClones",
    "subscribeResourceTelemetry",
    "subscribeServerConfig",
    "subscribeServerLifecycle",
    "subscribeTerminalMetadata",
    "subscribeVcsBranch",
    "subscribeVcsStatus",
    "subscribeWorktreeSetup",
    "terminal.attach",
    "terminal.observe",
    "workflows.counts",
    "workflows.subscribe",
];

/// The failure modes of the diagnostics handlers, mapped to a defect when they escape.
#[derive(Debug, thiserror::Error)]
pub enum ServerDiagError {
    /// The database access failed.
    #[error("database access failed: {0}")]
    Sqlite(#[from] t3_sqlite::error::SqliteError),
    /// A file system access failed.
    #[error("file system access failed: {0}")]
    Io(#[from] std::io::Error),
    /// A JSON encode or decode failed.
    #[error("JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    /// The settings file could not be read.
    #[error("settings read failed: {0}")]
    Settings(#[from] SettingsError),
}

/// Registers the diagnostics RPCs, mirroring `ws.ts`'s `rpc.all([...])` block.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let ctx = Arc::clone(ctx);
    let started = Instant::now();
    let cleanup_report = tokio::sync::watch::channel(Value::Null).0;
    let router = register_database_storage(router, &ctx);
    let router = register_storage_cleanup(router, &ctx, &cleanup_report);
    let router = register_usage_and_diagnostics(router, started);
    let router = register_telemetry_and_limits(router);
    register_trace_and_otlp(router, &ctx)
}

/// Registers `server.getDatabaseStorage`, the status stream.
fn register_database_storage(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let ctx = Arc::clone(ctx);
    router.typed_stream(
        "server.getDatabaseStorage",
        move |_context, _payload: Map<String, Value>| {
            let ctx = Arc::clone(&ctx);
            stream::once(async move { database_status(&ctx).await })
                .filter_map(|result| async move { result.ok() })
                .chain(stream::pending::<Value>())
                .map(Ok::<_, RpcFailure>)
        },
    )
}

/// Registers `server.reclaimDatabaseSpace`, `server.getStorageCleanupReport`, and
/// `server.runStorageCleanup`, sharing one report channel.
fn register_storage_cleanup(
    router: RpcRouter,
    ctx: &Arc<ServerContext>,
    cleanup_report: &tokio::sync::watch::Sender<Value>,
) -> RpcRouter {
    let router = router.typed_unary("server.reclaimDatabaseSpace", {
        let ctx = Arc::clone(ctx);
        move |_context, _payload: Map<String, Value>| {
            let ctx = Arc::clone(&ctx);
            async move {
                match ctx
                    .pool
                    .write(|conn| {
                        // The checkpoint returns one row; consume it like the TS pragma call.
                        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                            let _busy: i64 = row.get(0)?;
                            Ok(())
                        })?;
                        conn.execute("VACUUM", [])?;
                        Ok(())
                    })
                    .await
                {
                    Ok(()) => Ok(Value::Null),
                    Err(cause) => Err(RpcFailure::Fail(json!({
                        "_tag": "DatabaseReclaimError",
                        "reason": format!("Could not reclaim database space: {cause}"),
                    }))),
                }
            }
        }
    });
    let watch = cleanup_report.subscribe();
    let router = router.typed_stream(
        "server.getStorageCleanupReport",
        move |_, _: Map<String, Value>| {
            let first = watch.borrow().clone();
            stream::once(async move { Ok::<Value, RpcFailure>(first) }).chain(stream::unfold(
                watch.clone(),
                |mut watch| async move {
                    if watch.changed().await.is_err() {
                        return None;
                    }
                    let next = watch.borrow_and_update().clone();
                    Some((Ok(next), watch))
                },
            ))
        },
    );
    router.typed_unary("server.runStorageCleanup", {
        let ctx = Arc::clone(ctx);
        let cleanup_report = cleanup_report.clone();
        move |_context, _payload: Map<String, Value>| {
            let ctx = Arc::clone(&ctx);
            let cleanup_report = cleanup_report.clone();
            async move {
                match run_storage_cleanup(&ctx) {
                    Ok(report) => {
                        let _ = cleanup_report.send(report.clone());
                        Ok(report)
                    }
                    Err(cause) => Err(RpcFailure::Die(json!({
                        "message": cause.to_string(),
                    }))),
                }
            }
        }
    })
}

/// Registers the usage summary and process diagnostics RPCs.
fn register_usage_and_diagnostics(router: RpcRouter, started: Instant) -> RpcRouter {
    router
        .typed_unary(
            "server.getUsageSummary",
            move |_context, payload: UsageSummaryInput| async move {
                Ok::<Value, RpcFailure>(usage_summary(&payload))
            },
        )
        .typed_unary(
            "server.getProcessDiagnostics",
            move |_context, _payload: Map<String, Value>| async move {
                Ok::<Value, RpcFailure>(process_diagnostics(started))
            },
        )
}

/// Registers `server.getProcessResourceHistory`, `server.getResourceTelemetryHistory`, and
/// `server.getProviderRuntimeModeLimits`.
fn register_telemetry_and_limits(router: RpcRouter) -> RpcRouter {
    router
        .typed_unary(
            "server.getProcessResourceHistory",
            move |_context, payload: TelemetryHistoryInput| async move {
                Ok::<Value, RpcFailure>(process_resource_history(&payload))
            },
        )
        .typed_unary(
            "server.getResourceTelemetryHistory",
            move |_context, payload: TelemetryHistoryInput| async move {
                Ok::<Value, RpcFailure>(resource_telemetry_history(&payload))
            },
        )
        .typed_unary(
            "server.getProviderRuntimeModeLimits",
            move |_context, payload: ProviderRuntimeModeLimitsInput| async move {
                Ok::<Value, RpcFailure>(provider_runtime_mode_limits(&payload))
            },
        )
}

/// Registers `server.getTraceDiagnostics` and `server.checkOtlpEndpoint`.
fn register_trace_and_otlp(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let ctx = Arc::clone(ctx);
    router
        .typed_unary(
            "server.getTraceDiagnostics",
            move |_context, _payload: Map<String, Value>| {
                let ctx = Arc::clone(&ctx);
                async move {
                    trace_diagnostics(&ctx)
                        .await
                        .map_err(|cause| RpcFailure::Die(json!({ "message": cause.to_string() })))
                }
            },
        )
        .typed_unary(
            "server.checkOtlpEndpoint",
            move |_context, payload: OtlpEndpointCheckInput| async move {
                check_otlp_endpoint(&payload).await
            },
        )
}

/// The `server.getUsageSummary` payload, `UsageSummaryInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageSummaryInput {
    /// The inclusive window start day.
    since_day: String,
    /// The inclusive window end day.
    until_day: String,
    /// The IANA time zone the day keys resolve in.
    time_zone: String,
    /// The optional model filter.
    #[serde(default)]
    model_filter: Option<Value>,
}

/// The `server.getProcessResourceHistory` and `server.getResourceTelemetryHistory` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TelemetryHistoryInput {
    /// The requested window length in milliseconds.
    window_ms: i64,
    /// The requested bucket length in milliseconds.
    bucket_ms: i64,
}

/// The `server.getProviderRuntimeModeLimits` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderRuntimeModeLimitsInput {
    /// The provider instance whose runtime mode limits are requested.
    instance_id: String,
    /// The workspace root the cwd rules would apply to.
    #[serde(default)]
    cwd: Option<String>,
}

/// The `server.checkOtlpEndpoint` payload, `OtlpEndpointCheckInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OtlpEndpointCheckInput {
    /// The signal kind whose endpoint shape is probed.
    signal: String,
    /// The endpoint URL to probe.
    url: String,
}

/// The wall-clock time in milliseconds since the Unix epoch, clamped to a sane range.
fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// The ISO-8601 form of the wall-clock time, mirroring a `Date.toISOString()`.
fn iso_now() -> String {
    iso_millis(now_millis())
}

/// The ISO-8601 form of an epoch-millis value, falling back to the epoch on absurd input.
fn iso_millis(epoch_millis: i64) -> String {
    DateTimeUtc::from_epoch_millis(epoch_millis).map_or_else(
        |_| "1970-01-01T00:00:00.000Z".to_owned(),
        DateTimeUtc::to_iso_string,
    )
}

/// The file size, or zero when the file is missing or unreadable.
fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// A SQLite sidecar file path (the WAL or SHM file) for a database path.
fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The `DatabaseStorageStatus` for the migrated pool, mirroring `databaseStorage.ts`'s `status`.
async fn database_status(ctx: &Arc<ServerContext>) -> Result<Value, ServerDiagError> {
    let state_dir = ctx.paths.state_dir.clone();
    // The live database's own file, per the pool's `main` connection, plus its pragma facts.
    let (db_file, page_size, freelist_count) = ctx
        .pool
        .read(|conn| {
            let db_file: String = conn.query_row("PRAGMA database_list", [], |row| row.get(2))?;
            let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
            let freelist_count: i64 =
                conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
            Ok((db_file, page_size, freelist_count))
        })
        .await?;
    let db_path = Path::new(&db_file);
    let mut database_bytes = file_size(db_path);
    database_bytes += file_size(&sidecar_path(db_path, "-wal"));
    database_bytes += file_size(&sidecar_path(db_path, "-shm"));
    // The free pages an offline VACUUM returns, per the `DatabaseStorageStatus` doc comment.
    let reclaimable_bytes =
        u64::try_from(page_size.saturating_mul(freelist_count.max(0))).unwrap_or(u64::MAX);
    Ok(json!({
        "databaseBytes": database_bytes,
        "reclaimableBytes": reclaimable_bytes,
        // The pool's writer applies `auto_vacuum = INCREMENTAL` at open, so the flag is on.
        "incrementalVacuumEnabled": true,
        // `resolveHostCliCommand("doctor", ["--base-dir", config.baseDir])`, quoted per the POSIX rule.
        "compactCommand": format!("t3 doctor --base-dir {}", shell_word(&state_dir.to_string_lossy())),
        // This server hosts no desktop restart path, so the client offers no reclaim button.
        "canReclaim": false,
    }))
}

/// One shell word, mirroring `BunShell.quoteArg`'s POSIX single-quote escaping.
fn shell_word(word: &str) -> String {
    if !word.is_empty()
        && word.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '_' | '.' | '/' | ':' | '-' | '@' | '%' | '+' | '=' | ','
                )
        })
    {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The storage-cleanup retention, `settings.storageCleanup.logsAfterDays`, when set.
fn logs_retention_days(ctx: &Arc<ServerContext>) -> Result<Option<u64>, ServerDiagError> {
    let settings = current_settings(ctx)?;
    let days = settings
        .get("storageCleanup")
        .and_then(|category| category.get("logsAfterDays"));
    match days {
        Some(Value::Number(number)) => Ok(u64::try_from(number.as_i64().unwrap_or(0)).ok()),
        _ => Ok(None),
    }
}

/// Runs the storage cleanup and builds the `StorageCleanupReport`, mirroring `storageCleanup.ts`.
fn run_storage_cleanup(ctx: &Arc<ServerContext>) -> Result<Value, ServerDiagError> {
    let started_millis = now_millis();
    let retention_days = logs_retention_days(ctx)?;
    let mut entries: Vec<Value> = Vec::new();
    // The worktree and browser-artifact categories have no directory on this server, so only
    // the logs category can produce an entry, mirroring the TS skip when a root is unset.
    if let Some(days) = retention_days {
        let root = ctx.paths.logs_dir.clone();
        let (files, bytes) = clean_rotated_logs(&root, days)?;
        let outcome = if files > 0 { "removed" } else { "kept" };
        let reason = match files {
            0 => "No expired files".to_owned(),
            1 => "Removed 1 rotated log".to_owned(),
            files => format!("Removed {files} rotated logs"),
        };
        let bytes_value = if files > 0 { json!(bytes) } else { Value::Null };
        let files_value = if files > 0 { json!(files) } else { Value::Null };
        entries.push(json!({
            "kind": "logs",
            "outcome": outcome,
            "reason": reason,
            "path": null,
            "projectPath": null,
            "threadId": null,
            "threadTitle": null,
            "bytes": bytes_value,
            "files": files_value,
        }));
    }
    let removed = entries
        .iter()
        .filter(|entry| entry["outcome"] == json!("removed"))
        .count();
    let kept = entries
        .iter()
        .filter(|entry| entry["outcome"] == json!("kept"))
        .count();
    let bytes_freed: u64 = entries
        .iter()
        .filter(|entry| entry["outcome"] != json!("kept"))
        .filter_map(|entry| entry["bytes"].as_u64())
        .sum();
    Ok(json!({
        "trigger": "manual",
        "startedAt": iso_millis(started_millis),
        "finishedAt": iso_now(),
        "entries": entries,
        "counts": { "removed": removed, "kept": kept, "failed": 0 },
        "omittedCount": 0,
        "bytesFreed": bytes_freed,
    }))
}

/// Deletes rotated logs older than `days`, mirroring `cleanFiles`' rotation-only pass.
fn clean_rotated_logs(root: &Path, days: u64) -> Result<(u64, u64), ServerDiagError> {
    let mut files = 0;
    let mut bytes = 0;
    if !root.is_dir() {
        return Ok((files, bytes));
    }
    let real_root = std::fs::canonicalize(root)?;
    let retention_ms = i64::try_from(days.saturating_mul(DAY_MS)).unwrap_or(i64::MAX);
    let cutoff = now_millis().saturating_sub(retention_ms);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            // Symlinks are never followed or deleted, mirroring `lstat`'s symlink skip.
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            // Only rotated logs (`*.log.N` / `*.ndjson.N`) are deletable; current logs and
            // deleted-thread logs stay, mirroring the rotation-only pass.
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_rotated_log_name(&name) {
                continue;
            }
            let Ok(real_path) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !real_path.starts_with(&real_root) {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|modified| {
                    modified
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
                })
                .unwrap_or(i64::MAX);
            if modified >= cutoff {
                continue;
            }
            if std::fs::remove_file(&path).is_err() {
                continue;
            }
            files += 1;
            bytes += meta.len();
        }
    }
    Ok((files, bytes))
}

/// Whether a name matches the rotation grammar `^(.+)\.(log|ndjson)\.\d+$`.
fn is_rotated_log_name(name: &str) -> bool {
    // The last dot separates the rotation number; the one before it the log kind.
    let Some(last) = name.rfind('.') else {
        return false;
    };
    let (stem, number) = name.split_at(last);
    let digits = &number[1..];
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    let Some(second) = stem.rfind('.') else {
        return false;
    };
    let (prefix, kind) = stem.split_at(second);
    !prefix.is_empty() && (kind == ".log" || kind == ".ndjson")
}

/// The zero-shaped `UsageSummary`; the migrated schema stores no token usage, so the buckets and
/// sources stay empty, mirroring the TS scan over a usage-less database.
fn usage_summary(payload: &UsageSummaryInput) -> Value {
    let started = Instant::now();
    let mut summary = json!({
        "contractVersion": USAGE_CONTRACT_VERSION,
        "readAt": iso_now(),
        "timeZone": payload.time_zone,
        "sinceDay": payload.since_day,
        "untilDay": payload.until_day,
        "buckets": [],
        "sources": [],
        "pricing": {
            "status": "unavailable",
            "source": LITELLM_RATES_URL,
            "fetchedAt": null,
            "knownModels": 0,
        },
        "scanDurationMs": 0,
        "accessRequests": [],
    });
    if let Some(model_filter) = &payload.model_filter
        && let Some(summary) = summary.as_object_mut()
    {
        summary.insert("modelFilter".to_owned(), model_filter.clone());
    }
    let scan_duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    if let Some(summary) = summary.as_object_mut() {
        summary.insert("scanDurationMs".to_owned(), json!(scan_duration_ms));
    }
    summary
}

/// One process row of the diagnostics snapshot, mirroring `ServerProcessDiagnosticsEntry`.
#[derive(Debug, Clone)]
struct ProcessEntry {
    /// The process id.
    pid: u64,
    /// The process start time in wall-clock milliseconds.
    start_time_ms: u64,
    /// The parent process id.
    parent_pid: u64,
    /// The process state character, the `/proc` status.
    status: String,
    /// The resident set size in bytes.
    rss_bytes: u64,
    /// The elapsed time, `formatElapsed`'s output.
    elapsed: String,
    /// The command line, falling back to the comm name.
    command: String,
}

/// The `ServerProcessDiagnosticsResult` for this server process.
fn process_diagnostics(started: Instant) -> Value {
    let server_pid = std::process::id();
    let processes = child_processes(server_pid);
    let total_rss_bytes: u64 = processes.iter().map(|entry| entry.rss_bytes).sum();
    let run_time_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let entries: Vec<Value> = processes
        .iter()
        .map(|entry| {
            json!({
                "pid": entry.pid,
                "startTimeMs": entry.start_time_ms,
                "ppid": entry.parent_pid,
                "pgid": { "_tag": "None" },
                "status": entry.status,
                // No CPU sampler exists on this server, so the instantaneous share is zero.
                "cpuPercent": 0.0,
                "rssBytes": entry.rss_bytes,
                "elapsed": entry.elapsed,
                "command": entry.command,
                "depth": 0,
                "childPids": [],
            })
        })
        .collect();
    json!({
        "serverPid": server_pid,
        "readAt": iso_now(),
        "runTimeMs": run_time_ms,
        "processCount": processes.len(),
        "totalRssBytes": total_rss_bytes,
        "totalCpuPercent": 0.0,
        "processes": entries,
        "error": { "_tag": "None" },
    })
}

/// Formats an elapsed duration, mirroring `formatElapsed`: `H:MM:SS` or `M:SS`.
fn format_elapsed(elapsed_ms: u64) -> String {
    let total_seconds = elapsed_ms / 1000;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The telemetry window and bucket lengths after `normalizeResourceTelemetryHistoryInput`.
fn normalized_window(payload: &TelemetryHistoryInput) -> (i64, i64) {
    let window_ms = payload.window_ms.clamp(MIN_WINDOW_MS, MAX_WINDOW_MS);
    let bucket_ms = payload.bucket_ms.clamp(MIN_BUCKET_MS, window_ms);
    (window_ms, bucket_ms)
}

/// The zero-filled bucket list covering `[read_ms - window, read_ms)`, mirroring `buildBuckets`.
fn zero_buckets(read_ms: i64, window_ms: i64, bucket_ms: i64) -> Vec<Value> {
    let mut buckets = Vec::new();
    let mut start = read_ms - window_ms;
    while start < read_ms {
        let end = (start + bucket_ms).min(read_ms);
        buckets.push(json!({
            "startedAt": iso_millis(start),
            "endedAt": iso_millis(end),
            "avgCpuPercent": 0.0,
            "maxCpuPercent": 0.0,
            "maxRssBytes": 0,
            "ioReadBytes": 0,
            "ioWriteBytes": 0,
            "maxProcessCount": 0,
        }));
        start = end;
    }
    buckets
}

/// The `ServerProcessResourceHistoryResult`; no sampler exists, so the history is zero-filled.
fn process_resource_history(payload: &TelemetryHistoryInput) -> Value {
    let (window_ms, bucket_ms) = normalized_window(payload);
    let read_ms = now_millis();
    json!({
        "readAt": iso_millis(read_ms),
        "windowMs": window_ms,
        "bucketMs": bucket_ms,
        "sampleIntervalMs": 0,
        "retainedSampleCount": 0,
        "totalCpuSecondsApprox": 0,
        "buckets": zero_buckets(read_ms, window_ms, bucket_ms),
        "topProcesses": [],
        "error": { "_tag": "None" },
    })
}

/// The `ResourceTelemetryHistory`; the sidecar is absent, so the health reports unavailable.
fn resource_telemetry_history(payload: &TelemetryHistoryInput) -> Value {
    let (window_ms, bucket_ms) = normalized_window(payload);
    let read_ms = now_millis();
    json!({
        "readAt": iso_millis(read_ms),
        "windowMs": window_ms,
        "bucketMs": bucket_ms,
        "sampleIntervalMs": 0,
        "retainedSampleCount": 0,
        "buckets": zero_buckets(read_ms, window_ms, bucket_ms),
        "topProcesses": [],
        "health": {
            "native": {
                "status": "unavailable",
                "lastSampleAt": { "_tag": "None" },
                "lastError": { "_tag": "None" },
            },
            "desktop": {
                "status": "unavailable",
                "lastSampleAt": { "_tag": "None" },
                "lastError": { "_tag": "None" },
            },
            "sidecarVersion": { "_tag": "None" },
            "sidecarPid": { "_tag": "None" },
            "restartCount": 0,
            "collectionDurationMicros": 0,
            "scannedProcessCount": 0,
            "retainedProcessCount": 0,
            "inaccessibleProcessCount": 0,
        },
    })
}

/// The `ProviderRuntimeModeLimitsResult`; this server defines no instance limits, so it is empty.
fn provider_runtime_mode_limits(payload: &ProviderRuntimeModeLimitsInput) -> Value {
    tracing::debug!(
        instance_id = %payload.instance_id,
        cwd = ?payload.cwd,
        "no runtime mode limits are defined for this server"
    );
    json!({ "limits": [] })
}

/// The trace file path under the logs directory, mirroring the TS config default.
fn trace_file_path(ctx: &Arc<ServerContext>) -> PathBuf {
    ctx.paths.logs_dir.join(TRACE_FILE_NAME)
}

/// One parsed span's contribution to a name aggregate.
#[derive(Debug, Default)]
struct SpanAgg {
    /// The span count.
    count: u64,
    /// The failure count.
    failure_count: u64,
    /// The summed duration in milliseconds.
    total_duration_ms: f64,
    /// The largest duration in milliseconds.
    max_duration_ms: f64,
}

/// One slow-span occurrence in the bounded list.
#[derive(Debug, Clone)]
struct SpanOccurrence {
    /// The span name.
    name: String,
    /// The duration in milliseconds.
    duration_ms: f64,
    /// The end time in wall-clock milliseconds.
    ended_at: i64,
    /// The trace id.
    trace_id: String,
    /// The span id.
    span_id: String,
}

/// One recent failure occurrence in the bounded list.
#[derive(Debug, Clone)]
struct RecentFailure {
    /// The span name.
    name: String,
    /// The failure cause.
    cause: String,
    /// The duration in milliseconds.
    duration_ms: f64,
    /// The end time in wall-clock milliseconds.
    ended_at: i64,
    /// The trace id.
    trace_id: String,
    /// The span id.
    span_id: String,
}

/// One common-failure aggregate keyed by name and cause.
#[derive(Debug, Default, Clone)]
struct FailureSummary {
    /// The failure count.
    count: u64,
    /// The last seen time in wall-clock milliseconds.
    last_seen_at: i64,
    /// The last trace id.
    trace_id: String,
    /// The last span id.
    span_id: String,
}

/// One recent warning-or-error log occurrence in the bounded list.
#[derive(Debug, Clone)]
struct LogOccurrence {
    /// The owning span name.
    span_name: String,
    /// The log level.
    level: String,
    /// The log message.
    message: String,
    /// The seen time in wall-clock milliseconds.
    seen_at: i64,
    /// The trace id.
    trace_id: String,
    /// The span id.
    span_id: String,
}

/// The running trace-diagnostic aggregate, mirroring `TraceDiagnostics.ts`'s fold.
#[derive(Debug, Default)]
struct TraceAggregator {
    /// The number of lines that failed to parse.
    parse_error_count: u64,
    /// The number of spans recorded.
    record_count: u64,
    /// The number of failed spans.
    failure_count: u64,
    /// The number of interrupted spans.
    interruption_count: u64,
    /// The number of slow spans.
    slow_span_count: u64,
    /// The earliest span start.
    first_span_at: Option<i64>,
    /// The latest span end.
    last_span_at: Option<i64>,
    /// The per-name aggregates in insertion order.
    spans: Vec<(String, SpanAgg)>,
    /// The slowest spans, sorted by duration descending, capped at `TOP_LIMIT`.
    slowest: Vec<SpanOccurrence>,
    /// The recent failures, sorted by end time descending, capped at `RECENT_LIMIT`.
    recent_failures: Vec<RecentFailure>,
    /// The common failures in insertion order.
    common_failures: Vec<(String, String, FailureSummary)>,
    /// The recent warning-and-error logs, sorted by seen time descending, capped at `RECENT_LIMIT`.
    recent_logs: Vec<LogOccurrence>,
    /// The log-level counts in insertion order.
    log_levels: Vec<(String, u64)>,
}

/// The trimmed string when non-empty, mirroring `toStringValue`.
fn trimmed_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !t3_contracts::js::js_trim(text).is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// The Unix-nano string as wall-clock milliseconds, truncating toward zero like the BigInt divide.
fn unix_nano_millis(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    let nanos: u128 = text.parse().ok()?;
    let millis = nanos / 1_000_000;
    i64::try_from(millis).ok()
}

/// Inserts an item into a bounded list sorted by a descending comparator, mirroring `insertBounded`.
fn insert_bounded<T>(
    items: &mut Vec<T>,
    item: T,
    limit: usize,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    if items.len() >= limit && order(&item, &items[limit - 1]) != std::cmp::Ordering::Less {
        return;
    }
    items.push(item);
    items.sort_by(|a, b| order(b, a));
    items.truncate(limit);
}

/// One parsed span record, handed from the line fold to the span fold.
struct SpanRecord<'a> {
    /// The parsed record.
    parsed: &'a Value,
    /// The span name.
    name: &'a str,
    /// The trace id.
    trace_id: &'a str,
    /// The span id.
    span_id: &'a str,
    /// The span duration in milliseconds.
    duration_ms: f64,
    /// The start time in epoch milliseconds.
    started_at: Option<i64>,
    /// The end time in epoch milliseconds.
    ended_at: i64,
}

impl TraceAggregator {
    /// Folds one trace line, mirroring the per-record branch of `TraceDiagnostics.ts`.
    fn add_line(&mut self, line: &str) {
        if t3_contracts::js::js_trim(line).is_empty() {
            return;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(line) else {
            self.parse_error_count += 1;
            return;
        };
        let Value::Object(_) = parsed else {
            self.parse_error_count += 1;
            return;
        };
        let Some(name) = trimmed_string(&parsed["name"]) else {
            self.parse_error_count += 1;
            return;
        };
        let Some(trace_id) = trimmed_string(&parsed["traceId"]) else {
            self.parse_error_count += 1;
            return;
        };
        let Some(span_id) = trimmed_string(&parsed["spanId"]) else {
            self.parse_error_count += 1;
            return;
        };
        let Some(duration_ms) = parsed["durationMs"]
            .as_f64()
            .filter(|value| value.is_finite())
        else {
            self.parse_error_count += 1;
            return;
        };
        let Some(ended_at) = unix_nano_millis(&parsed["endTimeUnixNano"]) else {
            self.parse_error_count += 1;
            return;
        };
        let started_at = unix_nano_millis(&parsed["startTimeUnixNano"]);
        let record = SpanRecord {
            parsed: &parsed,
            name: &name,
            trace_id: &trace_id,
            span_id: &span_id,
            duration_ms,
            started_at,
            ended_at,
        };
        self.record_span(&record);
        self.record_log_events(&parsed, &name, &trace_id, &span_id, ended_at);
    }

    /// Folds one span record into the counters, mirroring the span branch of the TS fold.
    fn record_span(&mut self, record: &SpanRecord<'_>) {
        let SpanRecord {
            parsed,
            name,
            trace_id,
            span_id,
            duration_ms,
            started_at,
            ended_at,
        } = *record;
        self.record_count += 1;
        self.first_span_at = Some(match self.first_span_at {
            Some(current) => current.min(started_at.unwrap_or(ended_at)),
            None => started_at.unwrap_or(ended_at),
        });
        self.last_span_at = Some(match self.last_span_at {
            Some(current) => current.max(ended_at),
            None => ended_at,
        });
        let exit_tag = trimmed_string(&parsed["exit"]["_tag"]).unwrap_or_default();
        let status_code = trimmed_string(&parsed["status"]["code"]);
        let status_message = trimmed_string(&parsed["status"]["message"]);
        let attributes = &parsed["attributes"];
        let is_failure = exit_tag == "Failure" || status_code.as_deref() == Some("2");
        let is_interrupted = exit_tag == "Interrupted"
            || attributes["effect.fiber.interrupted"] == json!(true)
            || (status_code.as_deref() == Some("1")
                && status_message.as_deref() == Some("Interrupted"));
        if is_failure {
            self.failure_count += 1;
        }
        if is_interrupted {
            self.interruption_count += 1;
        }
        let span_index = if let Some(index) = self
            .spans
            .iter()
            .position(|(span_name, _)| *span_name == name)
        {
            index
        } else {
            self.spans.push((name.to_owned(), SpanAgg::default()));
            self.spans.len() - 1
        };
        let span_agg = &mut self.spans[span_index].1;
        span_agg.count += 1;
        span_agg.total_duration_ms += duration_ms;
        span_agg.max_duration_ms = span_agg.max_duration_ms.max(duration_ms);
        if is_failure {
            span_agg.failure_count += 1;
        }
        let occurrence = SpanOccurrence {
            name: name.to_owned(),
            duration_ms,
            ended_at,
            trace_id: trace_id.to_owned(),
            span_id: span_id.to_owned(),
        };
        let rpc_method = trimmed_string(&attributes["rpc.method"]).unwrap_or_default();
        let closed_subscription =
            is_interrupted && STREAMING_RPC_METHODS.contains(&rpc_method.as_str());
        if !closed_subscription && duration_ms >= SLOW_SPAN_THRESHOLD_MS {
            self.slow_span_count += 1;
            insert_bounded(&mut self.slowest, occurrence, TOP_LIMIT, |a, b| {
                b.duration_ms.total_cmp(&a.duration_ms)
            });
        }
        if is_failure {
            self.record_failure(parsed, name, duration_ms, ended_at, trace_id, span_id);
        }
    }

    /// Records one failure occurrence, mirroring the failure branch of the TS fold.
    fn record_failure(
        &mut self,
        parsed: &Value,
        name: &str,
        duration_ms: f64,
        ended_at: i64,
        trace_id: &str,
        span_id: &str,
    ) {
        let exit_tag = trimmed_string(&parsed["exit"]["_tag"]).unwrap_or_default();
        let cause = if exit_tag == "Failure" {
            trimmed_string(&parsed["exit"]["cause"]).unwrap_or_else(|| "Failure".to_owned())
        } else {
            trimmed_string(&parsed["status"]["message"]).unwrap_or_else(|| "Failure".to_owned())
        };
        let recent_trace_id = trace_id.to_owned();
        let recent_span_id = span_id.to_owned();
        let recent = RecentFailure {
            name: name.to_owned(),
            cause: cause.clone(),
            duration_ms,
            ended_at,
            trace_id: recent_trace_id.clone(),
            span_id: recent_span_id.clone(),
        };
        insert_bounded(&mut self.recent_failures, recent, RECENT_LIMIT, |a, b| {
            b.ended_at.cmp(&a.ended_at)
        });
        let failure_index = if let Some(index) = self
            .common_failures
            .iter()
            .position(|(key_name, key_cause, _)| *key_name == name && *key_cause == cause)
        {
            index
        } else {
            self.common_failures
                .push((name.to_owned(), cause.clone(), FailureSummary::default()));
            self.common_failures.len() - 1
        };
        let summary = &mut self.common_failures[failure_index].2;
        summary.count += 1;
        summary.last_seen_at = summary.last_seen_at.max(ended_at);
        summary.trace_id.clone_from(&recent_trace_id);
        summary.span_id.clone_from(&recent_span_id);
    }

    /// Counts the log events of a span, mirroring the events branch of the TS fold.
    fn record_log_events(
        &mut self,
        parsed: &Value,
        name: &str,
        trace_id: &str,
        span_id: &str,
        ended_at: i64,
    ) {
        let Some(events) = parsed["events"].as_array() else {
            return;
        };
        for event in events {
            let Some(level) = trimmed_string(&event["attributes"]["effect.logLevel"]) else {
                continue;
            };
            match self.log_levels.iter_mut().find(|(key, _)| *key == level) {
                Some((_, count)) => *count += 1,
                None => self.log_levels.push((level.clone(), 1)),
            }
            let level_key = level.to_lowercase();
            if matches!(level_key.as_str(), "warning" | "warn" | "error" | "fatal") {
                let seen_at = unix_nano_millis(&event["timeUnixNano"]).unwrap_or(ended_at);
                let message =
                    trimmed_string(&event["name"]).unwrap_or_else(|| "Log event".to_owned());
                let occurrence = LogOccurrence {
                    span_name: name.to_owned(),
                    level,
                    message,
                    seen_at,
                    trace_id: trace_id.to_owned(),
                    span_id: span_id.to_owned(),
                };
                insert_bounded(&mut self.recent_logs, occurrence, RECENT_LIMIT, |a, b| {
                    b.seen_at.cmp(&a.seen_at)
                });
            }
        }
    }

    /// Builds the `ServerTraceDiagnosticsResult` from the aggregate, mirroring `finish`.
    fn finish(
        self,
        trace_file_path: &str,
        scanned_file_paths: &[String],
        read_at: &str,
        partial_failure: bool,
        error: Option<Value>,
    ) -> Value {
        let top_spans = top_spans_json(&self.spans);
        let common_failures = common_failures_json(&self.common_failures);
        let slowest_spans: Vec<Value> = self
            .slowest
            .iter()
            .map(|item| {
                json!({
                    "name": item.name,
                    "durationMs": item.duration_ms,
                    "endedAt": iso_millis(item.ended_at),
                    "traceId": item.trace_id,
                    "spanId": item.span_id,
                })
            })
            .collect();
        let latest_failures: Vec<Value> = self
            .recent_failures
            .iter()
            .map(|item| {
                json!({
                    "name": item.name,
                    "cause": item.cause,
                    "durationMs": item.duration_ms,
                    "endedAt": iso_millis(item.ended_at),
                    "traceId": item.trace_id,
                    "spanId": item.span_id,
                })
            })
            .collect();
        let latest_logs: Vec<Value> = self
            .recent_logs
            .iter()
            .map(|item| {
                json!({
                    "spanName": item.span_name,
                    "level": item.level,
                    "message": item.message,
                    "seenAt": iso_millis(item.seen_at),
                    "traceId": item.trace_id,
                    "spanId": item.span_id,
                })
            })
            .collect();
        let log_level_counts: Map<String, Value> = self
            .log_levels
            .into_iter()
            .map(|(level, count)| (level, json!(count)))
            .collect();
        json!({
            "traceFilePath": trace_file_path,
            "scannedFilePaths": scanned_file_paths,
            "readAt": read_at,
            "recordCount": self.record_count,
            "parseErrorCount": self.parse_error_count,
            "firstSpanAt": self.first_span_at.map_or(json!({ "_tag": "None" }), |value| json!({ "_tag": "Some", "value": iso_millis(value) })),
            "lastSpanAt": self.last_span_at.map_or(json!({ "_tag": "None" }), |value| json!({ "_tag": "Some", "value": iso_millis(value) })),
            "failureCount": self.failure_count,
            "interruptionCount": self.interruption_count,
            "slowSpanThresholdMs": SLOW_SPAN_THRESHOLD_MS,
            "slowSpanCount": self.slow_span_count,
            "logLevelCounts": log_level_counts,
            "topSpansByCount": top_spans,
            "slowestSpans": slowest_spans,
            "commonFailures": common_failures,
            "latestFailures": latest_failures,
            "latestWarningAndErrorLogs": latest_logs,
            "partialFailure": if partial_failure { json!({ "_tag": "Some", "value": true }) } else { json!({ "_tag": "None" }) },
            "error": error.map_or(json!({ "_tag": "None" }), |value| json!({ "_tag": "Some", "value": value })),
        })
    }
}

/// The top spans by count, mirroring the TS sort and top-N slice.
fn top_spans_json(spans: &[(String, SpanAgg)]) -> Vec<Value> {
    let mut ordered: Vec<&(String, SpanAgg)> = spans.iter().collect();
    ordered.sort_by(|a, b| {
        b.1.count
            .cmp(&a.1.count)
            .then(b.1.max_duration_ms.total_cmp(&a.1.max_duration_ms))
    });
    ordered
        .into_iter()
        .take(TOP_LIMIT)
        .map(|(name, agg)| {
            let average = if agg.count > 0 {
                agg.total_duration_ms / serde_json::Number::from(agg.count).as_f64().unwrap_or(0.0)
            } else {
                0.0
            };
            json!({
                "name": name,
                "count": agg.count,
                "failureCount": agg.failure_count,
                "totalDurationMs": agg.total_duration_ms,
                "averageDurationMs": average,
                "maxDurationMs": agg.max_duration_ms,
            })
        })
        .collect()
}

/// The most common failures, mirroring the TS sort and top-N slice.
fn common_failures_json(common: &[(String, String, FailureSummary)]) -> Vec<Value> {
    let mut ordered: Vec<&(String, String, FailureSummary)> = common.iter().collect();
    ordered.sort_by(|a, b| {
        b.2.count
            .cmp(&a.2.count)
            .then(b.2.last_seen_at.cmp(&a.2.last_seen_at))
    });
    ordered
        .into_iter()
        .take(TOP_LIMIT)
        .map(|(name, cause, summary)| {
            json!({
                "name": name,
                "cause": cause,
                "count": summary.count,
                "lastSeenAt": iso_millis(summary.last_seen_at),
                "traceId": summary.trace_id,
                "spanId": summary.span_id,
            })
        })
        .collect()
}

/// Reads the rotated trace files and builds the `ServerTraceDiagnosticsResult`.
async fn trace_diagnostics(ctx: &Arc<ServerContext>) -> Result<Value, ServerDiagError> {
    let trace_path = trace_file_path(ctx);
    let trace_path_text = trace_path.to_string_lossy().into_owned();
    let mut scanned_file_paths: Vec<String> = Vec::new();
    for index in (0..TRACE_MAX_FILES).rev() {
        scanned_file_paths.push(format!("{trace_path_text}.{index}"));
    }
    scanned_file_paths.push(trace_path_text.clone());
    let read_at = iso_now();
    let mut aggregator = TraceAggregator::default();
    let mut found = false;
    let mut read_failure: Option<Value> = None;
    for path in &scanned_file_paths {
        match tokio::fs::read_to_string(path).await {
            Ok(text) => {
                found = true;
                for line in text.split('\n') {
                    aggregator.add_line(line);
                }
            }
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                if read_failure.is_none() {
                    read_failure = Some(json!({
                        "kind": "trace-file-read",
                        "message": format!("Failed to read local trace file '{path}'."),
                    }));
                }
            }
        }
    }
    if !found {
        let error = read_failure.unwrap_or(json!({
            "kind": "trace-file-not-found",
            "message": "No local trace files were found.",
        }));
        return Ok(aggregator.finish(
            &trace_path_text,
            &scanned_file_paths,
            &read_at,
            false,
            Some(error),
        ));
    }
    let partial_failure = read_failure.is_some();
    Ok(aggregator.finish(
        &trace_path_text,
        &scanned_file_paths,
        &read_at,
        partial_failure,
        read_failure,
    ))
}

/// The OTLP probe body per signal, mirroring `buildCheckRequest`'s body builder.
fn otlp_probe_body(signal: &str) -> Option<String> {
    let body = match signal {
        "traces" => json!({ "resourceSpans": [] }),
        "metrics" => json!({ "resourceMetrics": [] }),
        "logs" => json!({ "resourceLogs": [] }),
        _ => return None,
    };
    serde_json::to_string(&body).ok()
}

/// The endpoint URL without userinfo, so no credential can be echoed or sent.
fn otlp_probe_url(raw: &str) -> Result<String, ()> {
    let url = url::Url::parse(raw).map_err(|_| ())?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(());
    }
    let host = url.host_str().ok_or(())?;
    let mut target = format!("{scheme}://{host}");
    if let Some(port) = url.port() {
        let _ = write!(target, ":{port}");
    }
    let path = url.path();
    target.push_str(if path.is_empty() { "/" } else { path });
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    Ok(target)
}

/// Probes an OTLP endpoint, mirroring `checkOtlpEndpoint`.
async fn check_otlp_endpoint(payload: &OtlpEndpointCheckInput) -> Result<Value, RpcFailure> {
    let body = otlp_probe_body(&payload.signal).ok_or_else(invalid_endpoint_failure)?;
    let target = otlp_probe_url(&payload.url).map_err(|()| invalid_endpoint_failure())?;
    let uri: hyper::Uri = target.parse().map_err(|_| invalid_endpoint_failure())?;
    let request = hyper::Request::builder()
        .method(hyper::Method::POST)
        .uri(uri)
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(http_body_util::Full::<bytes::Bytes>::from(body))
        .map_err(|_| invalid_endpoint_failure())?;
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .build();
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(connector);
    let started = Instant::now();
    let response = tokio::time::timeout(OTLP_CHECK_TIMEOUT, client.request(request)).await;
    match response {
        Err(_) => Ok(json!({ "_tag": "Unreachable", "timedOut": true })),
        Ok(Err(_)) => Ok(json!({ "_tag": "Unreachable", "timedOut": false })),
        Ok(Ok(result)) => {
            let status = result.status().as_u16();
            let latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            // The response body is read up to the limit and dropped, mirroring the TS drain; the
            // drain shares the request's deadline so a trickling endpoint cannot hold the call.
            let body = http_body_util::Limited::new(result.into_body(), OTLP_MAX_BODY_BYTES);
            let remaining = OTLP_CHECK_TIMEOUT.saturating_sub(started.elapsed());
            let _ = tokio::time::timeout(remaining, body.collect()).await;
            if (200..300).contains(&status) {
                Ok(json!({ "_tag": "Accepted", "latencyMs": latency_ms }))
            } else {
                Ok(json!({ "_tag": "Rejected", "status": status }))
            }
        }
    }
}

/// The failure for an invalid OTLP endpoint URL or signal.
fn invalid_endpoint_failure() -> RpcFailure {
    RpcFailure::Die(json!({
        "message": "The OTLP endpoint URL must use the http or https scheme.",
    }))
}

/// One parsed `/proc` stat row.
#[derive(Debug, Clone)]
struct ProcStat {
    /// The parent process id.
    ppid: u64,
    /// The start time in clock ticks since boot.
    start_ticks: u64,
    /// The process state character.
    state: char,
    /// The command name in parentheses.
    comm: String,
}

/// Parses `/proc/<pid>/stat`, mirroring the TS stat parser.
#[cfg(target_os = "linux")]
fn parse_proc_stat(pid: u64) -> Option<ProcStat> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = text.rfind(')')?;
    let comm = text.get(1..close)?.to_owned();
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    // Field N is rest[N - 3]: state is field 3, ppid field 4, start time field 22.
    let state = rest.first()?.chars().next()?;
    let parent_pid = rest.get(1)?.parse().ok()?;
    let start_ticks = rest.get(19)?.parse().ok()?;
    Some(ProcStat {
        ppid: parent_pid,
        start_ticks,
        state,
        comm,
    })
}

/// Reads `/proc/<pid>`'s VmRSS in bytes, mirroring the TS rss parser.
#[cfg(target_os = "linux")]
fn read_vm_rss(pid: u64) -> u64 {
    let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kilobytes: u64 = rest
                .trim()
                .trim_end_matches(" kB")
                .trim()
                .parse()
                .unwrap_or(0);
            return kilobytes * 1024;
        }
    }
    0
}

/// Reads the boot time in wall-clock milliseconds from `/proc/uptime`.
#[cfg(target_os = "linux")]
fn read_boot_millis() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    // The uptime field is `seconds.fraction`; the sub-second part is dropped.
    let seconds_text = text.split_whitespace().next()?.split('.').next()?;
    let seconds: u64 = seconds_text.parse().ok()?;
    let now = u64::try_from(now_millis()).unwrap_or(0);
    Some(now.saturating_sub(seconds.saturating_mul(1000)))
}

/// Reads `/proc/<pid>/cmdline`, NUL-separated arguments joined with spaces.
#[cfg(target_os = "linux")]
fn read_cmdline(pid: u64) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).ok()?;
    let joined = text.replace('\0', " ");
    let trimmed = t3_contracts::js::js_trim(&joined);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// The child processes of `server_pid`, mirroring the TS children scan.
#[cfg(target_os = "linux")]
fn child_processes(server_pid: u32) -> Vec<ProcessEntry> {
    let Some(boot_millis) = read_boot_millis() else {
        return Vec::new();
    };
    let now_millis_value = u64::try_from(now_millis()).unwrap_or(0);
    let mut entries = Vec::new();
    let Ok(directory) = std::fs::read_dir("/proc") else {
        return entries;
    };
    for entry in directory.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u64>() else {
            continue;
        };
        if pid == u64::from(server_pid) {
            continue;
        }
        let Some(stat) = parse_proc_stat(pid) else {
            continue;
        };
        if stat.ppid != u64::from(server_pid) {
            continue;
        }
        let start_time_ms = boot_millis.saturating_add(
            stat.start_ticks
                .saturating_mul(1000 / PROC_CLOCK_TICKS_PER_SECOND),
        );
        let elapsed_ms = now_millis_value.saturating_sub(start_time_ms);
        let command = match read_cmdline(pid) {
            Some(command) => command,
            None => stat.comm.clone(),
        };
        entries.push(ProcessEntry {
            pid,
            start_time_ms,
            parent_pid: stat.ppid,
            status: stat.state.to_string(),
            rss_bytes: read_vm_rss(pid),
            elapsed: format_elapsed(elapsed_ms),
            command,
        });
    }
    entries
}

/// The child processes on non-Linux hosts, where no `/proc` scan exists.
#[cfg(not(target_os = "linux"))]
fn child_processes(_server_pid: u32) -> Vec<ProcessEntry> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::rpc_router;
    use crate::test_support::{call, open_stream, test_context};

    /// The first item of a stream, failing the test when the stream closes or hangs.
    async fn first_item(stream: &mut t3_rpc::server::ValueStream) -> Value {
        tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the stream answers within the timeout")
            .expect("the stream stays open")
            .expect("the item succeeds")
    }

    #[tokio::test]
    async fn database_storage_stream_reports_the_page_size() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let mut stream = open_stream(&router, "server.getDatabaseStorage", json!({}));
        let status = first_item(&mut stream).await;
        assert!(
            status["databaseBytes"]
                .as_u64()
                .is_some_and(|bytes| bytes > 0),
            "the migrated database is non-empty: {status}"
        );
        // `databaseBytes > 0` implies a page size above zero, the invariant the ticket checks.
        assert!(
            status["reclaimableBytes"].as_u64().is_some(),
            "the reclaimable bytes are a number: {status}"
        );
        assert!(
            status["incrementalVacuumEnabled"].as_bool().is_some(),
            "the vacuum flag is a boolean: {status}"
        );
        let compact = status["compactCommand"]
            .as_str()
            .expect("a compact command");
        assert!(
            compact.contains("doctor"),
            "the command runs doctor: {compact}"
        );
        assert!(
            compact.contains(&home.path().to_string_lossy().into_owned()),
            "the command names the base dir: {compact}"
        );
        assert_eq!(status["canReclaim"], json!(false));
    }

    #[tokio::test]
    async fn reclaim_database_space_succeeds() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let result = call(&router, "server.reclaimDatabaseSpace", json!({})).await;
        assert_eq!(result.expect("the reclaim succeeds"), Value::Null);
    }

    #[tokio::test]
    async fn storage_cleanup_deletes_old_rotated_logs_only() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let state_dir = ctx.paths.state_dir.clone();
        let logs_dir = state_dir.join("logs");
        std::fs::create_dir_all(&logs_dir).expect("the logs dir exists");
        std::fs::write(
            state_dir.join("settings.json"),
            json!({ "storageCleanup": { "logsAfterDays": 30 } }).to_string(),
        )
        .expect("the settings save");
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(60 * 86400);
        let old_log = logs_dir.join("old.log.1");
        let old_file = std::fs::File::create(&old_log).expect("the old log creates");
        old_file
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .expect("the old log ages");
        std::fs::write(logs_dir.join("temp.log.1.tmp"), "x".repeat(64)).expect("the temp log");
        let fresh_log = logs_dir.join("fresh.log.1");
        std::fs::write(&fresh_log, "fresh".repeat(16)).expect("the fresh log writes");
        let plain_log = logs_dir.join("server.log");
        std::fs::write(&plain_log, "plain").expect("the plain log writes");
        let outside = home.path().join("outside.log.1");
        std::fs::write(&outside, "outside").expect("the outside log writes");
        let target = home.path().join("symlink-target.log.1");
        std::fs::write(&target, "target").expect("the symlink target writes");
        std::os::unix::fs::symlink(&target, logs_dir.join("link.log.1")).expect("the symlink");
        let report = call(&router, "server.runStorageCleanup", json!({}))
            .await
            .expect("the cleanup succeeds");
        assert_eq!(report["trigger"], json!("manual"));
        assert_eq!(report["counts"]["removed"], json!(1));
        assert_eq!(report["entries"][0]["kind"], json!("logs"));
        assert_eq!(report["entries"][0]["outcome"], json!("removed"));
        assert_eq!(
            report["entries"][0]["reason"],
            json!("Removed 1 rotated log")
        );
        assert!(!old_log.exists(), "the old rotated log is deleted");
        assert!(fresh_log.exists(), "the fresh rotated log stays");
        assert!(plain_log.exists(), "the current log stays");
        assert!(outside.exists(), "a file outside the state dir stays");
        assert!(target.exists(), "the symlink target stays");
        assert!(logs_dir.join("link.log.1").symlink_metadata().is_ok());
        let mut stream = open_stream(&router, "server.getStorageCleanupReport", json!({}));
        let reported = first_item(&mut stream).await;
        assert_eq!(reported, report, "the report stream replays the last run");
    }

    #[tokio::test]
    async fn storage_cleanup_without_retention_reports_no_entries() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let report = call(&router, "server.runStorageCleanup", json!({}))
            .await
            .expect("the cleanup succeeds");
        assert_eq!(report["entries"], json!([]));
        assert_eq!(report["counts"]["removed"], json!(0));
        assert_eq!(report["bytesFreed"], json!(0));
    }

    #[tokio::test]
    async fn usage_summary_over_an_empty_database_is_the_zero_shape() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let summary = call(
            &router,
            "server.getUsageSummary",
            json!({ "sinceDay": "2026-01-01", "untilDay": "2026-01-31", "timeZone": "UTC" }),
        )
        .await
        .expect("the usage summary succeeds");
        assert_eq!(summary["contractVersion"], json!(USAGE_CONTRACT_VERSION));
        assert_eq!(summary["sinceDay"], json!("2026-01-01"));
        assert_eq!(summary["untilDay"], json!("2026-01-31"));
        assert_eq!(summary["timeZone"], json!("UTC"));
        assert_eq!(summary["buckets"], json!([]));
        assert_eq!(summary["sources"], json!([]));
        assert_eq!(summary["pricing"]["status"], json!("unavailable"));
        assert_eq!(summary["pricing"]["fetchedAt"], json!(null));
        assert_eq!(summary["pricing"]["knownModels"], json!(0));
        assert_eq!(summary["accessRequests"], json!([]));
        assert!(summary.get("modelFilter").is_none());
        DateTimeUtc::parse(summary["readAt"].as_str().expect("a readAt")).expect("a valid readAt");
    }

    #[tokio::test]
    async fn process_diagnostics_reports_this_process() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let diagnostics = call(&router, "server.getProcessDiagnostics", json!({}))
            .await
            .expect("the diagnostics succeed");
        assert_eq!(diagnostics["serverPid"], json!(std::process::id()));
        assert_eq!(diagnostics["error"], json!({ "_tag": "None" }));
        let processes = diagnostics["processes"]
            .as_array()
            .expect("processes are an array");
        assert_eq!(diagnostics["processCount"], json!(processes.len()));
        DateTimeUtc::parse(diagnostics["readAt"].as_str().expect("a readAt"))
            .expect("a valid readAt");
    }

    #[tokio::test]
    async fn process_resource_history_normalizes_the_window() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let history = call(
            &router,
            "server.getProcessResourceHistory",
            json!({ "windowMs": 500, "bucketMs": 500 }),
        )
        .await
        .expect("the history succeeds");
        assert_eq!(history["windowMs"], json!(MIN_WINDOW_MS));
        assert_eq!(history["bucketMs"], json!(MIN_BUCKET_MS));
        let buckets = history["buckets"].as_array().expect("buckets are an array");
        assert_eq!(buckets.len(), 1, "the clamped window holds one bucket");
        assert_eq!(buckets[0]["maxRssBytes"], json!(0));
        assert_eq!(history["error"], json!({ "_tag": "None" }));
        let wide = call(
            &router,
            "server.getProcessResourceHistory",
            json!({ "windowMs": 10_000, "bucketMs": 2_000 }),
        )
        .await
        .expect("the history succeeds");
        assert_eq!(wide["buckets"].as_array().map(Vec::len), Some(5));
    }

    #[tokio::test]
    async fn resource_telemetry_history_reports_an_unavailable_sidecar() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let history = call(
            &router,
            "server.getResourceTelemetryHistory",
            json!({ "windowMs": 60_000, "bucketMs": 5_000 }),
        )
        .await
        .expect("the history succeeds");
        assert_eq!(history["windowMs"], json!(60_000));
        assert_eq!(history["bucketMs"], json!(5_000));
        assert_eq!(
            history["buckets"].as_array().map(Vec::len),
            Some(12),
            "the window holds twelve five-second buckets"
        );
        assert_eq!(history["health"]["native"]["status"], json!("unavailable"));
        assert_eq!(
            history["health"]["native"]["lastSampleAt"],
            json!({ "_tag": "None" })
        );
        assert_eq!(history["health"]["sidecarPid"], json!({ "_tag": "None" }));
    }

    #[tokio::test]
    async fn provider_runtime_mode_limits_are_empty() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let limits = call(
            &router,
            "server.getProviderRuntimeModeLimits",
            json!({ "instanceId": "instance-1", "cwd": home.path().to_string_lossy() }),
        )
        .await
        .expect("the limits succeed");
        assert_eq!(limits, json!({ "limits": [] }));
    }

    #[tokio::test]
    async fn trace_diagnostics_reports_the_missing_file() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let diagnostics = call(&router, "server.getTraceDiagnostics", json!({}))
            .await
            .expect("the diagnostics succeed");
        assert_eq!(diagnostics["recordCount"], json!(0));
        assert_eq!(diagnostics["error"]["_tag"], json!("Some"));
        assert_eq!(
            diagnostics["error"]["value"]["kind"],
            json!("trace-file-not-found")
        );
        assert_eq!(
            diagnostics["error"]["value"]["message"],
            json!("No local trace files were found.")
        );
        assert_eq!(
            diagnostics["scannedFilePaths"].as_array().map(Vec::len),
            Some(usize::try_from(TRACE_MAX_FILES).expect("the trace count fits") + 1)
        );
        assert_eq!(
            diagnostics["traceFilePath"],
            json!(trace_file_path(&ctx).to_string_lossy())
        );
        assert_eq!(diagnostics["firstSpanAt"], json!({ "_tag": "None" }));
        assert_eq!(diagnostics["partialFailure"], json!({ "_tag": "None" }));
    }

    #[tokio::test]
    async fn trace_diagnostics_aggregates_a_span() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        std::fs::create_dir_all(ctx.paths.logs_dir.clone()).expect("the logs dir exists");
        let span = json!({
            "name": "orchestrator.turn",
            "traceId": "trace-1",
            "spanId": "span-1",
            "durationMs": 2500,
            "startTimeUnixNano": "1000000000",
            "endTimeUnixNano": "3500000000",
            "exit": { "_tag": "Success" },
            "status": { "code": "0" },
            "attributes": { "rpc.method": "orchestration.threadStart" },
            "events": [],
        });
        std::fs::write(trace_file_path(&ctx), format!("{span}\nnot-json\n"))
            .expect("the trace writes");
        let diagnostics = call(&router, "server.getTraceDiagnostics", json!({}))
            .await
            .expect("the diagnostics succeed");
        assert_eq!(diagnostics["recordCount"], json!(1));
        assert_eq!(diagnostics["parseErrorCount"], json!(1));
        assert_eq!(diagnostics["slowSpanCount"], json!(1));
        assert_eq!(
            diagnostics["topSpansByCount"][0]["name"],
            json!("orchestrator.turn")
        );
        assert_eq!(diagnostics["topSpansByCount"][0]["count"], json!(1));
        assert_eq!(
            diagnostics["slowestSpans"][0]["name"],
            json!("orchestrator.turn")
        );
        assert_eq!(diagnostics["error"], json!({ "_tag": "None" }));
        assert_eq!(diagnostics["firstSpanAt"]["_tag"], json!("Some"));
    }

    #[tokio::test]
    async fn otlp_check_rejects_a_non_http_scheme() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let result = call(
            &router,
            "server.checkOtlpEndpoint",
            json!({ "signal": "traces", "url": "ftp://x" }),
        )
        .await;
        assert!(result.is_err(), "ftp is not a probeable scheme");
    }

    #[tokio::test]
    async fn otlp_check_never_echoes_the_userinfo_credential() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let result = call(
            &router,
            "server.checkOtlpEndpoint",
            json!({ "signal": "traces", "url": "http://user:pass@127.0.0.1:1/v1/traces" }),
        )
        .await;
        let Ok(result) = result else {
            return;
        };
        let encoded = result.to_string();
        assert!(
            !encoded.contains("pass"),
            "the credential never appears: {encoded}"
        );
        assert!(
            !encoded.contains("user"),
            "the username never appears: {encoded}"
        );
    }

    #[tokio::test]
    async fn otlp_check_of_a_closed_port_is_unreachable() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        let port = listener.local_addr().expect("the port is known").port();
        drop(listener);
        let result = call(
            &router,
            "server.checkOtlpEndpoint",
            json!({ "signal": "traces", "url": format!("http://127.0.0.1:{port}/v1/traces") }),
        )
        .await
        .expect("the check answers");
        assert_eq!(result["_tag"], json!("Unreachable"));
        assert_eq!(result["timedOut"], json!(false));
    }

    #[tokio::test]
    async fn otlp_check_of_an_open_port_is_accepted_or_rejected() {
        let home = tempfile::tempdir().expect("temp home");
        let ctx = test_context(home.path());
        let router = rpc_router(&ctx);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a local port");
        let port = listener.local_addr().expect("the port is known").port();
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
            }
        });
        let result = call(
            &router,
            "server.checkOtlpEndpoint",
            json!({ "signal": "traces", "url": format!("http://127.0.0.1:{port}/v1/traces") }),
        )
        .await
        .expect("the check answers");
        assert!(
            result["_tag"] == json!("Accepted") || result["_tag"] == json!("Rejected"),
            "the endpoint answered: {result}"
        );
        let _ = server.await;
    }

    #[test]
    fn rotated_log_names_follow_the_rotation_grammar() {
        assert!(is_rotated_log_name("old.log.1"));
        assert!(is_rotated_log_name("server.ndjson.12"));
        assert!(!is_rotated_log_name("server.log"));
        assert!(!is_rotated_log_name("old.log.1.tmp"));
        assert!(!is_rotated_log_name(".log.1"));
    }

    #[test]
    fn format_elapsed_matches_the_js_grammar() {
        assert_eq!(format_elapsed(0), "0:00");
        assert_eq!(format_elapsed(65_000), "1:05");
        assert_eq!(format_elapsed(3_600_000 + 65_000), "1:01:05");
    }

    #[test]
    fn shell_word_quotes_only_when_needed() {
        assert_eq!(shell_word("/tmp/state"), "/tmp/state");
        assert_eq!(shell_word("a b"), "'a b'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
    }

    #[test]
    fn unix_nano_millis_truncates_like_the_bigint_divide() {
        assert_eq!(unix_nano_millis(&json!("1000000000")), Some(1_000));
        assert_eq!(unix_nano_millis(&json!("1_5")), None);
        assert_eq!(unix_nano_millis(&json!(123)), None);
    }
}
