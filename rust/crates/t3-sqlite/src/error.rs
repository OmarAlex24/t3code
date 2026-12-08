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
    /// A read-only connection refused a database that is not in WAL mode.
    #[error("{0}")]
    NotWal(String),
    /// A column held a value the TypeScript schema would reject.
    #[error("column {column}: {reason}")]
    InvalidColumn {
        /// Name of the column that failed to validate.
        column: String,
        /// Why the value is invalid.
        reason: String,
    },
    /// A JSON projection column did not hold the JSON the store expects.
    #[error("column {column} does not hold valid JSON: {source}")]
    InvalidJson {
        /// Name of the column that failed to parse.
        column: String,
        /// The underlying JSON parse failure.
        #[source]
        source: serde_json::Error,
    },
    /// The database file could not be created or made private.
    #[error("the database file: {0}")]
    Io(#[source] std::io::Error),
}
