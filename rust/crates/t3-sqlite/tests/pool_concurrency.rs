// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use t3_sqlite::error::SqliteError;
use t3_sqlite::pool::{OpenOptions, READER_POOL_SIZE, SqlitePool, SqliteWorker};
use t3_sqlite::queries::projects::list_project_shells;
use t3_sqlite::queries::shell::{ShellLocation, read_shell_snapshot};

fn copy_wave1b(dir: &std::path::Path) -> PathBuf {
    let source = t3_parity_harness::golden_path("sqlite/wave1b_queries.sqlite");
    let target = dir.join("wave1b_queries.sqlite");
    std::fs::copy(&source, &target).unwrap();
    target
}

fn count_projects(conn: &mut rusqlite::Connection) -> Result<i64, SqliteError> {
    conn.query_row("SELECT COUNT(*) FROM projection_projects", [], |row| {
        row.get(0)
    })
    .map_err(SqliteError::Sqlite)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_write_transaction_does_not_block_readers() {
    let dir = tempfile::tempdir().unwrap();
    let pool = SqlitePool::open(copy_wave1b(dir.path()), READER_POOL_SIZE).unwrap();
    assert_eq!(pool.reader_count(), READER_POOL_SIZE, "reader pool size");

    let (release_tx, release_rx) = mpsc::channel::<()>();
    let writer = pool.write(move |conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            conn.execute(
                "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, created_at, updated_at, auto_pull, has_custom_title, tracked_folders_json) \
                 VALUES ('project-delta', 'd', '/work/delta', '[]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0, 0, '[]')",
                [],
            )?;
        release_rx.recv().unwrap();
        conn.execute_batch("COMMIT")?;
        Ok(())
    });

    let blocked_read = tokio::time::timeout(Duration::from_secs(2), pool.read(count_projects))
        .await
        .expect("read finished while the writer was blocked");
    assert_eq!(
        blocked_read.unwrap(),
        3,
        "reader sees the pre-transaction count"
    );

    release_tx.send(()).unwrap();
    writer.await.unwrap();

    assert_eq!(
        pool.read(count_projects).await.unwrap(),
        4,
        "reader sees the committed row"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_reads_all_complete() {
    let dir = tempfile::tempdir().unwrap();
    let pool = SqlitePool::open(copy_wave1b(dir.path()), READER_POOL_SIZE).unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        tasks.push(pool.read(count_projects));
    }
    for task in tasks {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .expect("read finished")
                .unwrap(),
            3,
            "project rows"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_only_worker_rejects_writes() {
    let dir = tempfile::tempdir().unwrap();
    let pool = SqlitePool::open(copy_wave1b(dir.path()), READER_POOL_SIZE).unwrap();
    let error = pool
        .read(|conn| {
            conn.execute(
                "INSERT INTO projection_projects (project_id) VALUES ('nope')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap_err();
    assert!(
        matches!(error, SqliteError::Sqlite(_)),
        "expected a SQLite error, got {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_refuses_a_database_outside_wal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("CREATE TABLE plain (id integer)", []).unwrap();
    drop(conn);
    let mode: String = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete", "fixture file stays in journal mode");

    let error = SqliteWorker::open(OpenOptions {
        path: path.clone(),
        apply_pragmas: false,
        read_only: true,
    })
    .err()
    .expect("a non-WAL reader must refuse to open");
    assert!(
        matches!(error, SqliteError::NotWal(_)),
        "expected NotWal, got {error:?}"
    );

    // The pool's writer switches the file to WAL first, so its readers open fine.
    let pool = SqlitePool::open(path, READER_POOL_SIZE).unwrap();
    assert_eq!(
        pool.reader_count(),
        READER_POOL_SIZE,
        "readers open after WAL"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_readerless_pool_serves_reads_on_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let pool = SqlitePool::open(copy_wave1b(dir.path()), 0).unwrap();
    assert_eq!(pool.reader_count(), 0, "reader pool stays off");
    let count = tokio::time::timeout(Duration::from_secs(5), pool.read(count_projects))
        .await
        .expect("read completed on a reader-less pool")
        .unwrap();
    assert_eq!(count, 3, "writer answers the read");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_memory_pool_refuses_readers_and_still_reads() {
    let pool = SqlitePool::open(":memory:", READER_POOL_SIZE).unwrap();
    let count = tokio::time::timeout(
        Duration::from_secs(5),
        pool.read(|conn| {
            conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                .map_err(SqliteError::Sqlite)
        }),
    )
    .await
    .expect("read completed on a memory pool")
    .unwrap();
    assert_eq!(count, 1, "SELECT 1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_read_does_not_leak_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let pool = std::sync::Arc::new(SqlitePool::open(copy_wave1b(dir.path()), 2).unwrap());
    assert_eq!(pool.reader_count(), 2, "two readers");

    // The writer holds BEGIN IMMEDIATE until released, so a read routed to it would hang.
    let (begun_tx, begun_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let writer_pool = pool.clone();
    let writer = tokio::spawn(async move {
        writer_pool
            .write(move |conn| {
                conn.execute_batch("BEGIN IMMEDIATE")?;
                conn.execute(
                    "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, created_at, updated_at, auto_pull, has_custom_title, tracked_folders_json) \
                     VALUES ('project-epsilon', 'e', '/work/epsilon', '[]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0, 0, '[]')",
                    [],
                )?;
                begun_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                conn.execute_batch("COMMIT")?;
                Ok(())
            })
            .await
    });
    begun_rx.await.unwrap();

    for round in 0..2 {
        let cancelled = tokio::time::timeout(
            Duration::from_millis(1),
            pool.read(|_conn| {
                std::thread::sleep(Duration::from_millis(10));
                Ok(())
            }),
        )
        .await;
        assert!(
            cancelled.is_err(),
            "round {round}: the slow read must be cancelled"
        );
    }

    let count = tokio::time::timeout(Duration::from_millis(50), pool.read(count_projects)).await;
    release_tx.send(()).unwrap();
    writer.await.unwrap().unwrap();
    let count = count
        .expect("live read finished: cancelled reads must not leak their slots")
        .unwrap();
    assert_eq!(count, 3, "reader still sees the pre-transaction count");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_read_only_pool_serves_reads_and_refuses_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_wave1b(dir.path());
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "delete", "the copy switched to journal mode delete");
    }
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();

    let pool = SqlitePool::open_read_only(&path).unwrap();
    assert_eq!(pool.reader_count(), 0, "the read-only pool has no readers");

    let shells = tokio::time::timeout(
        Duration::from_secs(5),
        pool.read(|conn| list_project_shells(conn)),
    )
    .await
    .expect("the read-only read finished")
    .unwrap();
    assert_eq!(shells.len(), 2, "shells read through the writer connection");

    let write_error = pool
        .write(|conn| {
            conn.execute("DELETE FROM projection_projects", [])?;
            Ok(())
        })
        .await
        .expect_err("writes must fail on a read-only pool");
    assert!(
        matches!(write_error, SqliteError::Sqlite(_)),
        "expected a SQLite error, got {write_error:?}"
    );

    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
        | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = rusqlite::Connection::open_with_flags(&path, flags).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete", "the journal mode is still delete");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shell_thread_reads_never_tear_across_write_commits() {
    const WRITES: i64 = 400;
    const READERS: usize = READER_POOL_SIZE;
    let dir = tempfile::tempdir().unwrap();
    let pool =
        std::sync::Arc::new(SqlitePool::open(copy_wave1b(dir.path()), READER_POOL_SIZE).unwrap());
    assert!(pool.reader_count() > 0, "the pool has readers");

    let baseline = pool
        .read(|conn| read_shell_snapshot(conn, ShellLocation::All))
        .await
        .unwrap();
    let base_seq = baseline["snapshotSequence"].as_i64().unwrap();
    let base_threads = shell_count(&baseline);

    // One commit per event+thread pair, so a read that straddles a commit sees them disagree.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer_pool = pool.clone();
    let writer_done = done.clone();
    let writer = tokio::spawn(async move {
        let result = writer_pool
            .write(move |conn| {
                for round in 1..=WRITES {
                    let sequence = base_seq + round;
                    let thread_id = format!("thread-race-{round}");
                    let tx = conn.transaction()?;
                    tx.execute(
                        "INSERT INTO orchestration_events (sequence, event_id, aggregate_kind, stream_id, \
                         stream_version, event_type, occurred_at, actor_kind, payload_json, metadata_json, \
                         application_event_version) \
                         VALUES (?1, ?2, 'thread', ?3, 1, 'thread.created', '2026-01-01T00:00:00.000Z', 'user', '{}', '{}', 2)",
                        rusqlite::params![sequence, format!("event-race-{round}"), thread_id],
                    )?;
                    tx.execute(
                        "INSERT INTO orchestration_v2_projection_threads (project_id, title, default_provider, \
                         runtime_mode, interaction_mode, created_at, updated_at, payload_json, thread_id) \
                         VALUES ('project-alpha', 'race', 'none', 'full-access', 'plan', \
                         '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{}', ?1)",
                        rusqlite::params![thread_id],
                    )?;
                    tx.commit()?;
                }
                Ok(())
            })
            .await;
        writer_done.store(true, std::sync::atomic::Ordering::SeqCst);
        result
    });

    let mut reads = tokio::task::JoinSet::new();
    for reader in 0..READERS {
        let read_pool = pool.clone();
        let read_done = done.clone();
        reads.spawn(async move {
            let mut checked = 0usize;
            while !read_done.load(std::sync::atomic::Ordering::SeqCst) {
                let index = read_pool
                    .read(|conn| read_shell_snapshot(conn, ShellLocation::All))
                    .await
                    .unwrap();
                let seen_threads = shell_count(&index);
                assert_eq!(
                    index["snapshotSequence"].as_i64().unwrap() - base_seq,
                    i64::try_from(seen_threads - base_threads).unwrap(),
                    "reader {reader} read {checked}: sequence and thread rows came from different versions"
                );
                checked += 1;
            }
            checked
        });
    }
    let run = tokio::time::timeout(Duration::from_secs(30), async {
        let mut checked = 0usize;
        while let Some(joined) = reads.join_next().await {
            checked += joined.expect("reader did not panic");
        }
        writer.await.unwrap().unwrap();
        checked
    })
    .await
    .expect("torn-read race finished");
    assert!(run > 0, "concurrent reads were checked");

    let last = pool
        .read(|conn| read_shell_snapshot(conn, ShellLocation::All))
        .await
        .unwrap();
    assert_eq!(
        last["snapshotSequence"].as_i64().unwrap(),
        base_seq + WRITES,
        "every commit is visible"
    );
}

fn shell_count(snapshot: &serde_json::Map<String, serde_json::Value>) -> usize {
    let count = |key: &str| snapshot[key].as_array().unwrap_or(&Vec::new()).len();
    count("threads") + count("archivedThreads")
}
