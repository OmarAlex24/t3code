//! The `statev2.sqlite` migrations 1..=131 as executable steps (Wave 1B lane F1-08).

mod generated;

pub use generated::MIGRATIONS;

use crate::error::SqliteError;
use crate::migrator;

/// First id of the V2 preview lane; ids at or below it must already match the manifest names.
pub const FIRST_V2_MIGRATION_ID: i64 = 55;

/// Runs every `statev2.sqlite` migration the database has not recorded yet; returns the ones it ran.
pub fn run_all(
    conn: &mut rusqlite::Connection,
) -> Result<Vec<migrator::RecordedMigration>, SqliteError> {
    migrator::run_migrations(conn, MIGRATIONS, FIRST_V2_MIGRATION_ID)
}
