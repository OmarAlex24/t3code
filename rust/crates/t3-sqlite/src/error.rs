/// Errors raised by the SQLite persistence layer.
#[derive(Debug, thiserror::Error)]
pub enum SqliteError {
    /// A statement failed inside SQLite.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// The recorded migration history would skip required schema migrations.
    #[error("migration history is inconsistent: {0}")]
    BadMigrationState(String),
    /// A migration function failed inside its transaction.
    #[error("migration {id}_{name} failed: {source}")]
    MigrationFailed {
        /// Id of the migration that failed.
        id: i64,
        /// Name of the migration that failed.
        name: String,
        /// The underlying SQLite failure.
        #[source]
        source: rusqlite::Error,
    },
    /// The dedicated database worker thread has stopped.
    #[error("the database worker has stopped")]
    WorkerGone,
}
