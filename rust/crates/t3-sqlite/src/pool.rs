use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::error::SqliteError;
use crate::pragmas;

/// Number of read-only worker connections the pool opens beside the writer (`READER_POOL_SIZE`).
pub const READER_POOL_SIZE: usize = 4;

/// Where to open a worker connection and whether to apply the Sqlite.ts PRAGMAs.
pub struct OpenOptions {
    /// Path of the database file; created when missing.
    pub path: PathBuf,
    /// When true, `apply_connection_pragmas` runs on the worker thread before the first job.
    pub apply_pragmas: bool,
    /// When true the connection opens read-only and refuses a database that is not in WAL mode.
    pub read_only: bool,
}

/// Opens the read-only connection of a reader worker: busy_timeout, then a WAL check.
fn open_reader(path: &std::path::Path) -> Result<rusqlite::Connection, SqliteError> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
        | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = rusqlite::Connection::open_with_flags(path, flags)?;
    // busy_timeout returns a row when set, so it needs query_row rather than execute.
    conn.query_row("PRAGMA busy_timeout = 5000", (), |row| row.get::<_, i64>(0))
        .map(|_| ())?;
    let mode: String = conn.query_row("PRAGMA journal_mode", (), |row| row.get(0))?;
    if mode != "wal" {
        return Err(SqliteError::NotWal(format!(
            "database uses journal_mode {mode}, not wal"
        )));
    }
    Ok(conn)
}

/// Opens a read-only connection for a database that stays outside WAL: busy_timeout only.
fn open_read_only_no_wal(path: &std::path::Path) -> Result<rusqlite::Connection, SqliteError> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
        | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = rusqlite::Connection::open_with_flags(path, flags)?;
    // busy_timeout returns a row when set, so it needs query_row rather than execute.
    conn.query_row("PRAGMA busy_timeout = 5000", (), |row| row.get::<_, i64>(0))
        .map(|_| ())?;
    Ok(conn)
}

/// Opens the writer; the file is created (or tightened) `0o600` first, since it holds pairing
/// tokens and sessions, and SQLite gives its `-wal` and `-shm` files the database's mode.
fn open_plain(path: &std::path::Path) -> Result<rusqlite::Connection, SqliteError> {
    if path.as_os_str() != ":memory:" && !path.as_os_str().is_empty() {
        t3_shared::pure::private_fs::ensure_private_file(path).map_err(SqliteError::Io)?;
    }
    rusqlite::Connection::open(path).map_err(SqliteError::Sqlite)
}

type Job = Box<dyn FnOnce(&mut rusqlite::Connection) + Send + 'static>;

/// A SQLite connection owned by one dedicated OS thread; jobs run there, off async threads.
pub struct SqliteWorker {
    sender: Option<std::sync::mpsc::Sender<Job>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SqliteWorker {
    /// Opens the connection on a dedicated OS thread (named "t3-sqlite") and applies the PRAGMAs there when asked.
    pub fn open(options: OpenOptions) -> Result<Self, SqliteError> {
        let open: fn(&std::path::Path) -> Result<rusqlite::Connection, SqliteError> =
            if options.read_only {
                open_reader
            } else {
                open_plain
            };
        Self::start(options.path, options.apply_pragmas, open)
    }

    /// Opens a read-only connection that never requires WAL, on a dedicated OS thread.
    fn open_read_only(path: PathBuf) -> Result<Self, SqliteError> {
        Self::start(path, false, open_read_only_no_wal)
    }

    /// Spawns the worker thread, opens the connection with `open`, and waits until it is ready.
    fn start(
        path: PathBuf,
        apply_pragmas: bool,
        open: fn(&std::path::Path) -> Result<rusqlite::Connection, SqliteError>,
    ) -> Result<Self, SqliteError> {
        let (sender, receiver) = std::sync::mpsc::channel::<Job>();
        let (open_tx, open_rx) = std::sync::mpsc::sync_channel::<Result<(), SqliteError>>(1);
        let handle = std::thread::Builder::new()
            .name("t3-sqlite".to_string())
            .spawn(move || {
                let mut conn = match open(&path) {
                    Ok(conn) => conn,
                    Err(error) => {
                        let _ = open_tx.send(Err(error));
                        return;
                    }
                };
                if apply_pragmas && let Err(error) = pragmas::apply_connection_pragmas(&conn) {
                    let _ = open_tx.send(Err(error));
                    return;
                }
                if open_tx.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(job) = receiver.recv() {
                    job(&mut conn);
                }
            })
            // A spawn failure means no worker ever existed.
            .map_err(|_| SqliteError::WorkerGone)?;
        open_rx.recv().map_err(|_| SqliteError::WorkerGone)??;
        Ok(Self {
            sender: Some(sender),
            handle: Some(handle),
        })
    }

    /// Runs `job` on the worker thread against its connection and awaits the result.
    pub async fn run<R, F>(&self, job: F) -> Result<R, SqliteError>
    where
        F: FnOnce(&mut rusqlite::Connection) -> Result<R, SqliteError> + Send + 'static,
        R: Send + 'static,
    {
        let sender = self.sender.as_ref().ok_or(SqliteError::WorkerGone)?;
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move |conn: &mut rusqlite::Connection| {
            let result = job(conn);
            let _ = result_tx.send(result);
        });
        sender.send(job).map_err(|_| SqliteError::WorkerGone)?;
        result_rx.await.map_err(|_| SqliteError::WorkerGone)?
    }
}

/// A writer connection plus its read-only reader pool; reads never wait for a write transaction.
pub struct SqlitePool {
    writer: SqliteWorker,
    readers: Vec<SqliteWorker>,
    /// One permit per reader slot, so a queued read waits instead of picking a busy slot.
    admission: Arc<tokio::sync::Semaphore>,
    claimed: Arc<Mutex<Vec<bool>>>,
}

impl SqlitePool {
    /// Opens the writer first (it applies the Sqlite.ts PRAGMAs, which switch the file to WAL),
    /// then `readers` read-only workers; a reader that is not WAL leaves the pool reader-less.
    pub fn open(path: impl Into<PathBuf>, readers: usize) -> Result<Self, SqliteError> {
        let path = path.into();
        let writer = SqliteWorker::open(OpenOptions {
            path: path.clone(),
            apply_pragmas: true,
            read_only: false,
        })?;
        let reader_slots = readers;
        let mut pool_readers: Vec<SqliteWorker> = Vec::new();
        for _ in 0..reader_slots {
            match SqliteWorker::open(OpenOptions {
                path: path.clone(),
                apply_pragmas: false,
                read_only: true,
            }) {
                Ok(reader) => pool_readers.push(reader),
                // A reader outside WAL turns the whole pool off, like TS's `readerPool.unavailable`.
                Err(SqliteError::NotWal(_)) => break,
                Err(error) => return Err(error),
            }
        }
        let slot_count = pool_readers.len();
        Ok(Self {
            writer,
            readers: pool_readers,
            admission: Arc::new(tokio::sync::Semaphore::new(slot_count)),
            claimed: Arc::new(Mutex::new(vec![false; slot_count])),
        })
    }

    /// Opens one read-only connection for a database the process may not write: no PRAGMAs are
    /// applied and WAL is not required. The writer serves reads, so there are zero readers.
    pub fn open_read_only(path: impl Into<PathBuf>) -> Result<Self, SqliteError> {
        let writer = SqliteWorker::open_read_only(path.into())?;
        Ok(Self {
            writer,
            readers: Vec::new(),
            admission: Arc::new(tokio::sync::Semaphore::new(0)),
            claimed: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Runs `job` on the writer connection.
    pub async fn write<R, F>(&self, job: F) -> Result<R, SqliteError>
    where
        F: FnOnce(&mut rusqlite::Connection) -> Result<R, SqliteError> + Send + 'static,
        R: Send + 'static,
    {
        self.writer.run(job).await
    }

    /// Runs `job` on the lowest-numbered idle reader, waiting for a free one when all are busy.
    pub async fn read<R, F>(&self, job: F) -> Result<R, SqliteError>
    where
        F: FnOnce(&mut rusqlite::Connection) -> Result<R, SqliteError> + Send + 'static,
        R: Send + 'static,
    {
        // Without readers there are no admission permits, so the writer serves the read.
        if self.readers.is_empty() {
            return self.writer.run(job).await;
        }
        let permit = self
            .admission
            .acquire()
            .await
            .map_err(|_| SqliteError::WorkerGone)?;
        let Some(index) = self.claim_slot() else {
            // A permit guarantees a free slot; missing one means the slots are corrupted.
            return Err(SqliteError::WorkerGone);
        };
        let worker = self.readers.get(index).ok_or(SqliteError::WorkerGone)?;
        let _guard = SlotGuard {
            claimed: &self.claimed,
            index,
            _permit: permit,
        };
        worker.run(job).await
    }

    /// Number of read-only readers the pool actually opened.
    pub fn reader_count(&self) -> usize {
        self.readers.len()
    }

    fn claim_slot(&self) -> Option<usize> {
        let mut claimed = lock(&self.claimed);
        let index = claimed.iter().position(|slot| !*slot)?;
        claimed[index] = true;
        Some(index)
    }
}

/// Holds a claimed reader slot and its admission permit until the read future ends, cancelled or not.
struct SlotGuard<'a> {
    claimed: &'a Mutex<Vec<bool>>,
    index: usize,
    _permit: tokio::sync::SemaphorePermit<'a>,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        // Runs before the fields drop, so the permit returns only after the slot is free.
        lock(self.claimed)[self.index] = false;
    }
}

// reason: a poisoned slot map still describes its slots, so jobs keep running.
fn lock(claimed: &Mutex<Vec<bool>>) -> std::sync::MutexGuard<'_, Vec<bool>> {
    claimed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Drop for SqliteWorker {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            drop(sender);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
