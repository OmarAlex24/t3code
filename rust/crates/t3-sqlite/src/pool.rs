use std::path::PathBuf;

use crate::error::SqliteError;
use crate::pragmas;

/// Where to open a worker connection and whether to apply the Sqlite.ts PRAGMAs.
pub struct OpenOptions {
    /// Path of the database file; created when missing.
    pub path: PathBuf,
    /// When true, `apply_connection_pragmas` runs on the worker thread before the first job.
    pub apply_pragmas: bool,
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
        let (sender, receiver) = std::sync::mpsc::channel::<Job>();
        let (open_tx, open_rx) = std::sync::mpsc::sync_channel::<Result<(), SqliteError>>(1);
        let path = options.path;
        let apply_pragmas = options.apply_pragmas;
        let handle = std::thread::Builder::new()
            .name("t3-sqlite".to_string())
            .spawn(move || {
                let mut conn = match rusqlite::Connection::open(&path) {
                    Ok(conn) => conn,
                    Err(error) => {
                        let _ = open_tx.send(Err(SqliteError::Sqlite(error)));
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
