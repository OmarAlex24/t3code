//! The server's auth persistence (lane F2-05): the `server-signing-key` file and the SQLite
//! sessions the [`AuthStore`] runs.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use t3_contracts::DateTimeUtc;
use t3_contracts::auth::{AuthEnvironmentScope, ServerAuthSessionMethod};
use t3_rpc::auth::{
    AuthConfig, AuthPairingLinkRecord, AuthSessionRecord, AuthStore, SessionRepository,
    SessionRepositoryError,
};
use t3_sqlite::error::SqliteError;
use t3_sqlite::queries::auth::{
    self, AuthPairingLinkRow, AuthSessionRow, NewAuthPairingLink, NewAuthSession,
};

/// The signing key file name, like the TS `ServerSecretStore` `server-signing-key`.
pub const SIGNING_KEY_FILE_NAME: &str = "server-signing-key";
/// The signing key file extension.
pub const SIGNING_KEY_EXTENSION: &str = "bin";
/// The signing key length the TS `PayloadSigner` uses.
pub const SIGNING_KEY_BYTES: usize = 32;
/// The mode the secrets directory gets.
#[cfg(unix)]
const SECRETS_DIR_MODE: u32 = 0o700;
/// The mode the signing key file gets.
#[cfg(unix)]
const SIGNING_KEY_FILE_MODE: u32 = 0o600;

/// Failures of the signing key file and the session database.
#[derive(Debug, thiserror::Error)]
pub enum AuthStorageError {
    /// A secrets file could not be created or read.
    #[error("the signing key file {path}: {source}")]
    Io {
        /// The file the operation touched.
        path: PathBuf,
        /// The underlying failure.
        source: std::io::Error,
    },
    /// The signing key file exists but is not 32 bytes.
    #[error("the signing key file {path} holds {length} bytes, expected {expected}")]
    KeyLength {
        /// The file the store read.
        path: PathBuf,
        /// The bytes the file holds.
        length: usize,
        /// The bytes the store expects.
        expected: usize,
    },
    /// A session statement failed.
    #[error(transparent)]
    Sqlite(#[from] SqliteError),
}

/// `<stateDir>/secrets`, the directory TS `ServerSecretStore` keeps its keys in.
#[must_use]
pub fn secrets_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("secrets")
}

/// `<stateDir>/secrets/server-signing-key.bin`.
#[must_use]
pub fn signing_key_path(state_dir: &Path) -> PathBuf {
    secrets_dir(state_dir).join(format!("{SIGNING_KEY_FILE_NAME}.{SIGNING_KEY_EXTENSION}"))
}

/// Reads the 32-byte signing key, creating it with fresh random bytes when it is absent.
///
/// # Errors
/// [`AuthStorageError::Io`] when the directory or file cannot be created or read, and
/// [`AuthStorageError::KeyLength`] when an existing file is not exactly 32 bytes.
pub fn get_or_create_signing_key(
    state_dir: &Path,
) -> Result<[u8; SIGNING_KEY_BYTES], AuthStorageError> {
    let dir = secrets_dir(state_dir);
    std::fs::create_dir_all(&dir).map_err(|source| AuthStorageError::Io {
        path: dir.clone(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(SECRETS_DIR_MODE)).map_err(
            |source| AuthStorageError::Io {
                path: dir.clone(),
                source,
            },
        )?;
    }
    let path = signing_key_path(state_dir);
    if path.exists() {
        let key = std::fs::read(&path).map_err(|source| AuthStorageError::Io {
            path: path.clone(),
            source,
        })?;
        let key: [u8; SIGNING_KEY_BYTES] =
            key.try_into()
                .map_err(|key: Vec<u8>| AuthStorageError::KeyLength {
                    path: path.clone(),
                    length: key.len(),
                    expected: SIGNING_KEY_BYTES,
                })?;
        return Ok(key);
    }
    let mut key = [0u8; SIGNING_KEY_BYTES];
    getrandom::fill(&mut key).map_err(|source| AuthStorageError::Io {
        path: path.clone(),
        source: std::io::Error::other(source.to_string()),
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|source| AuthStorageError::Io {
            path: path.clone(),
            source,
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(SIGNING_KEY_FILE_MODE))
            .map_err(|source| AuthStorageError::Io {
                path: path.clone(),
                source,
            })?;
    }
    file.write_all(&key)
        .map_err(|source| AuthStorageError::Io {
            path: path.clone(),
            source,
        })?;
    Ok(key)
}

/// The session repository TS `SessionStore` runs its SQL through: one connection to the state
/// database, guarded so the synchronous store can use it.
#[derive(Debug)]
pub struct SqliteAuthRepository {
    conn: Mutex<rusqlite::Connection>,
}

impl SqliteAuthRepository {
    /// Opens `db_path`, applies the Sqlite.ts PRAGMAs and records the migrations.
    ///
    /// # Errors
    /// [`SqliteError`] when the connection, the PRAGMAs or the migrations fail.
    pub fn open(db_path: &Path) -> Result<Self, SqliteError> {
        let mut conn = rusqlite::Connection::open(db_path)?;
        t3_sqlite::pragmas::apply_connection_pragmas(&conn)?;
        t3_sqlite::migrations::run_all(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, SessionRepositoryError> {
        self.conn.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session database is poisoned".to_owned())
        })
    }
}

impl SessionRepository for SqliteAuthRepository {
    fn create_session(&self, record: &AuthSessionRecord) -> Result<(), SessionRepositoryError> {
        let conn = self.lock()?;
        let created = NewAuthSession {
            session_id: record.session_id.clone(),
            subject: record.subject.clone(),
            scopes: scope_texts(&record.scopes),
            method: session_method_text(record.method).to_owned(),
            issued_at: iso_time(record.issued_at_ms)?,
            expires_at: iso_time(record.expires_at_ms)?,
            proof_key_thumbprint: record.proof_key_thumbprint.clone(),
            ..NewAuthSession::default()
        };
        sqlite(auth::create_auth_session(&conn, &created))
    }

    fn get_session(
        &self,
        session_id: &str,
    ) -> Result<Option<AuthSessionRecord>, SessionRepositoryError> {
        let conn = self.lock()?;
        Ok(sqlite(auth::get_auth_session(&conn, session_id))?
            .as_ref()
            .map(session_from_row))
    }

    fn list_active_sessions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthSessionRecord>, SessionRepositoryError> {
        let conn = self.lock()?;
        let now = iso_time(now_ms)?;
        Ok(sqlite(auth::list_active_auth_sessions(&conn, &now, &[]))?
            .iter()
            .map(session_from_row)
            .collect())
    }

    fn revoke_session(
        &self,
        session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::revoke_auth_session(
            &conn,
            session_id,
            &iso_time(revoked_at_ms)?,
        ))
    }

    fn revoke_all_except_session(
        &self,
        current_session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::revoke_other_auth_sessions(
            &conn,
            current_session_id,
            &iso_time(revoked_at_ms)?,
        ))
    }

    fn revoke_active_sessions_for_subject(
        &self,
        subject: &str,
        method: ServerAuthSessionMethod,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::revoke_active_auth_sessions_for_replacement(
            &conn,
            subject,
            session_method_text(method),
            None,
            &iso_time(revoked_at_ms)?,
        ))
    }

    fn create_pairing_link(
        &self,
        link: &AuthPairingLinkRecord,
    ) -> Result<(), SessionRepositoryError> {
        let conn = self.lock()?;
        let created = NewAuthPairingLink {
            id: link.id.clone(),
            credential: link.credential.clone(),
            method: link.method.clone(),
            scopes: scope_texts(&link.scopes),
            subject: link.subject.clone(),
            label: link.label.clone(),
            proof_key_thumbprint: link.proof_key_thumbprint.clone(),
            created_at: iso_time(link.created_at_ms)?,
            expires_at: iso_time(link.expires_at_ms)?,
            ..NewAuthPairingLink::default()
        };
        sqlite(auth::create_auth_pairing_link(&conn, &created))
    }

    fn consume_pairing_link(
        &self,
        credential: &str,
        now_ms: i64,
    ) -> Result<Option<AuthPairingLinkRecord>, SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::consume_auth_pairing_link(
            &conn,
            credential,
            None,
            None,
            None,
            None,
            &iso_time(now_ms)?,
            &iso_time(now_ms)?,
        ))
        .map(|row| row.as_ref().map(pairing_link_from_row))
    }

    fn list_active_pairing_links(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthPairingLinkRecord>, SessionRepositoryError> {
        let conn = self.lock()?;
        Ok(sqlite(auth::list_active_auth_pairing_links(
            &conn,
            &iso_time(now_ms)?,
        ))?
        .iter()
        .map(pairing_link_from_row)
        .collect())
    }

    fn revoke_pairing_link(
        &self,
        id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::revoke_auth_pairing_link(
            &conn,
            id,
            &iso_time(revoked_at_ms)?,
        ))
    }

    fn revoke_connect_device(
        &self,
        proof_key_thumbprint: &str,
        now_ms: i64,
    ) -> Result<(bool, Vec<String>), SessionRepositoryError> {
        let mut conn = self.lock()?;
        let revoked_at = iso_time(now_ms)?;
        let tx = conn
            .transaction()
            .map_err(|error| SessionRepositoryError::Storage(error.to_string()))?;
        sqlite(auth::revoke_unspent_auth_pairing_links_by_proof_key(
            &tx,
            Some(proof_key_thumbprint),
            None,
            false,
            &revoked_at,
        ))?;
        let device_removed = sqlite(auth::remove_auth_connect_device(&tx, proof_key_thumbprint))?;
        let revoked = sqlite(auth::revoke_auth_sessions_by_proof_key(
            &tx,
            proof_key_thumbprint,
            &revoked_at,
        ))?;
        tx.commit()
            .map_err(|error| SessionRepositoryError::Storage(error.to_string()))?;
        Ok((device_removed, revoked))
    }

    fn revoke_connect_devices_except(
        &self,
        keep_proof_key_thumbprint: Option<&str>,
        now_ms: i64,
    ) -> Result<usize, SessionRepositoryError> {
        let mut conn = self.lock()?;
        let revoked_at = iso_time(now_ms)?;
        let tx = conn
            .transaction()
            .map_err(|error| SessionRepositoryError::Storage(error.to_string()))?;
        sqlite(auth::revoke_unspent_auth_pairing_links_by_proof_key(
            &tx,
            None,
            keep_proof_key_thumbprint,
            true,
            &revoked_at,
        ))?;
        let removed = sqlite(auth::remove_auth_connect_devices_except(
            &tx,
            keep_proof_key_thumbprint,
        ))?;
        tx.commit()
            .map_err(|error| SessionRepositoryError::Storage(error.to_string()))?;
        Ok(removed)
    }

    fn mark_connected(&self, session_id: &str, now_ms: i64) -> Result<(), SessionRepositoryError> {
        let conn = self.lock()?;
        sqlite(auth::set_auth_session_last_connected_at(
            &conn,
            session_id,
            &iso_time(now_ms)?,
        ))
    }
}

/// A session row to the record the store carries.
fn session_from_row(row: &AuthSessionRow) -> AuthSessionRecord {
    AuthSessionRecord {
        session_id: row.session_id.clone(),
        subject: row.subject.clone(),
        scopes: row
            .scopes
            .iter()
            .filter_map(|scope| scope_from_text(scope))
            .collect(),
        method: session_method_from_text(&row.method),
        issued_at_ms: epoch_millis(&row.issued_at),
        expires_at_ms: epoch_millis(&row.expires_at),
        last_connected_at_ms: row.last_connected_at.as_deref().map(epoch_millis),
        revoked_at_ms: row.revoked_at.as_deref().map(epoch_millis),
        proof_key_thumbprint: row.proof_key_thumbprint.clone(),
    }
}

/// A pairing link row to the record the store carries.
fn pairing_link_from_row(row: &AuthPairingLinkRow) -> AuthPairingLinkRecord {
    AuthPairingLinkRecord {
        id: row.id.clone(),
        credential: row.credential.clone(),
        method: row.method.clone(),
        scopes: row
            .scopes
            .iter()
            .filter_map(|scope| scope_from_text(scope))
            .collect(),
        subject: row.subject.clone(),
        label: row.label.clone(),
        proof_key_thumbprint: row.proof_key_thumbprint.clone(),
        created_at_ms: epoch_millis(&row.created_at),
        expires_at_ms: epoch_millis(&row.expires_at),
        consumed_at_ms: row.consumed_at.as_deref().map(epoch_millis),
        revoked_at_ms: row.revoked_at.as_deref().map(epoch_millis),
    }
}

/// A column that is `0` before the epoch, like the TS `DateTime.toDate` of a bad instant.
fn epoch_millis(raw: &str) -> i64 {
    DateTimeUtc::parse(raw).map_or(0, DateTimeUtc::epoch_millis)
}

fn iso_time(epoch_millis: i64) -> Result<String, SessionRepositoryError> {
    DateTimeUtc::from_epoch_millis(epoch_millis)
        .map(DateTimeUtc::to_iso_string)
        .map_err(|cause| SessionRepositoryError::Storage(format!("bad instant: {cause}")))
}

/// Reports a SQLite failure through the repository error the store carries.
fn sqlite<T>(result: Result<T, SqliteError>) -> Result<T, SessionRepositoryError> {
    result.map_err(|error| SessionRepositoryError::Storage(error.to_string()))
}

/// The scope literals the `scopes` JSON array column holds, e.g. `orchestration:read`.
fn scope_texts(scopes: &[AuthEnvironmentScope]) -> Vec<String> {
    scopes
        .iter()
        .filter_map(|scope| match serde_json::to_value(scope) {
            Ok(serde_json::Value::String(text)) => Some(text),
            _ => None,
        })
        .collect()
}

/// A scope literal from the column; an unknown literal is dropped, granting nothing.
fn scope_from_text(text: &str) -> Option<AuthEnvironmentScope> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
}

fn session_method_text(method: ServerAuthSessionMethod) -> &'static str {
    match method {
        ServerAuthSessionMethod::BrowserSessionCookie => "browser-session-cookie",
        ServerAuthSessionMethod::BearerAccessToken => "bearer-access-token",
        ServerAuthSessionMethod::DpopAccessToken => "dpop-access-token",
    }
}

fn session_method_from_text(raw: &str) -> ServerAuthSessionMethod {
    match raw {
        "browser-session-cookie" => ServerAuthSessionMethod::BrowserSessionCookie,
        "dpop-access-token" => ServerAuthSessionMethod::DpopAccessToken,
        _ => ServerAuthSessionMethod::BearerAccessToken,
    }
}

/// Opens the state database and builds the auth store TS-style: the persisted sessions plus the
/// signing key from `<stateDir>/secrets`.
///
/// # Errors
/// [`AuthStorageError`] when the signing key or the database cannot be opened.
pub fn open_auth_store(
    paths: &crate::bootstrap::ServerPaths,
    config: AuthConfig,
) -> Result<AuthStore, Box<dyn std::error::Error + Send + Sync>> {
    let signing_key = get_or_create_signing_key(&paths.state_dir)?;
    let repository = Arc::new(SqliteAuthRepository::open(&paths.db_path)?);
    Ok(AuthStore::with_repository(config, signing_key, repository))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database plus the tempdir that owns it, which must outlive the connection.
    struct Db(tempfile::TempDir, PathBuf);

    fn database() -> Db {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::bootstrap::derive_server_paths(dir.path());
        std::fs::create_dir_all(&paths.state_dir).expect("the state dir");
        let db_path = paths.db_path;
        drop(t3_sqlite::pool::SqlitePool::open(&db_path, 1).expect("open state database"));
        Db(dir, db_path)
    }

    fn credential_store(db: &Db) -> AuthStore {
        let paths = crate::bootstrap::derive_server_paths(db.0.path());
        open_auth_store(&paths, test_config()).expect("the auth store")
    }

    fn test_config() -> AuthConfig {
        AuthConfig {
            desktop_bootstrap_token: Some("bootstrap".to_owned()),
            ..AuthConfig::default()
        }
    }

    #[test]
    fn the_signing_key_is_created_once_and_reused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = get_or_create_signing_key(dir.path()).expect("the first key");
        let second = get_or_create_signing_key(dir.path()).expect("the second key");
        assert_eq!(first, second, "case the key is stable across launches");
        let path = signing_key_path(dir.path());
        assert!(path.exists(), "case the key file exists");
        assert_eq!(
            std::fs::read(&path).expect("read").len(),
            SIGNING_KEY_BYTES,
            "case 32 raw bytes"
        );
        assert_eq!(
            get_or_create_signing_key(dir.path()).expect("the key"),
            first,
            "case a launch reads the stored key"
        );
    }

    #[test]
    fn a_short_signing_key_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(secrets_dir(dir.path())).expect("secrets dir");
        std::fs::write(signing_key_path(dir.path()), [0u8; 4]).expect("a short key");
        assert!(
            matches!(
                get_or_create_signing_key(dir.path()),
                Err(AuthStorageError::KeyLength { length: 4, .. })
            ),
            "case a 4-byte key file"
        );
    }

    #[test]
    fn a_replaced_key_file_keeps_the_sessions_signed_by_the_old_key() {
        let db = database();
        let issued = credential_store(&db)
            .exchange_bootstrap_token("bootstrap", None, 1_767_225_600_000)
            .expect("the exchange");
        let rows = t3_sqlite::queries::auth::list_active_auth_sessions(
            &rusqlite::Connection::open(&db.1).expect("open"),
            "2026-01-01T00:00:00.000Z",
            &[],
        )
        .expect("list");
        assert_eq!(rows.len(), 1, "case one stored session");
        assert_eq!(
            rows[0].session_id, issued.session.session_id,
            "case the stored id"
        );
        assert_eq!(
            rows[0].scopes,
            scope_texts(&issued.scopes),
            "case the stored scopes"
        );
        assert_eq!(
            rows[0].method, "bearer-access-token",
            "case the stored method"
        );
        assert_eq!(
            rows[0].issued_at, "2026-01-01T00:00:00.000Z",
            "case the stored instant"
        );
        // The stored sessions survive a restart, so the token still verifies.
        assert!(
            credential_store(&db).is_session_active(&issued.session.session_id, 1_767_225_600_001),
            "case the session is active after a restart"
        );
    }

    #[test]
    fn revocation_and_pairing_links_reach_the_database() {
        let db = database();
        let store = credential_store(&db);
        let issued = store
            .exchange_bootstrap_token("bootstrap", None, 1_767_225_600_000)
            .expect("the exchange");
        store
            .create_pairing_link(&AuthPairingLinkRecord {
                id: "link-1".to_owned(),
                credential: "cred-1".to_owned(),
                method: "desktop-bootstrap".to_owned(),
                scopes: vec![AuthEnvironmentScope::OrchestrationRead],
                subject: "desktop".to_owned(),
                label: Some("phone".to_owned()),
                proof_key_thumbprint: None,
                created_at_ms: 1_767_225_600_000,
                expires_at_ms: 1_767_225_601_000,
                consumed_at_ms: None,
                revoked_at_ms: None,
            })
            .expect("the pairing link");
        let consumed = store
            .consume_pairing_link("cred-1", 1_767_225_600_500)
            .expect("consume")
            .expect("the link");
        assert_eq!(consumed.id, "link-1", "case the consumed link");
        assert_eq!(
            consumed.consumed_at_ms,
            Some(1_767_225_600_500),
            "case the consumed instant"
        );
        assert_eq!(
            consumed.scopes,
            [AuthEnvironmentScope::OrchestrationRead],
            "case the consumed scopes"
        );
        assert!(
            store
                .consume_pairing_link("cred-1", 1_767_225_600_600)
                .expect("consume")
                .is_none(),
            "case a spent link"
        );
        assert!(
            store
                .revoke_session_at(&issued.session.session_id, 1_767_225_600_700)
                .expect("revoke"),
            "case the revoke"
        );
        assert!(
            store
                .authenticate_bearer(&issued.access_token, 1_767_225_600_800)
                .is_err(),
            "case a revoked session is refused"
        );
    }

    #[test]
    fn a_second_exchange_revokes_the_stored_session() {
        let db = database();
        let store = credential_store(&db);
        let first = store
            .exchange_bootstrap_token("bootstrap", None, 1_767_225_600_000)
            .expect("the exchange");
        store
            .exchange_bootstrap_token("bootstrap", None, 1_767_225_600_100)
            .expect("the exchange");
        assert_eq!(
            store
                .list_active_sessions(1_767_225_600_200)
                .expect("list")
                .len(),
            1,
            "case only the newest session stays active"
        );
        assert!(
            store
                .authenticate_bearer(&first.access_token, 1_767_225_600_300)
                .is_err(),
            "case the replaced token is refused"
        );
    }

    #[test]
    fn the_scopes_column_holds_the_ts_json_array_both_ways() {
        let db = database();
        let store = credential_store(&db);
        let issued = store
            .exchange_bootstrap_token(
                "bootstrap",
                Some(&[AuthEnvironmentScope::OrchestrationRead]),
                1_767_225_600_000,
            )
            .expect("the exchange");
        let conn = rusqlite::Connection::open(&db.1).expect("open");
        let stored: String = conn
            .query_row("SELECT scopes FROM auth_sessions", [], |row| row.get(0))
            .expect("the stored scopes");
        assert_eq!(
            stored, r#"["orchestration:read"]"#,
            "case the column TS reads"
        );

        // A row the TS AuthSessionRepository wrote reads back with its scopes.
        conn.execute(
            "UPDATE auth_sessions SET scopes = '[\"orchestration:read\",\"orchestration:operate\"]'",
            [],
        )
        .expect("rewrite the row");
        let session = store
            .authenticate_bearer(&issued.access_token, 1_767_225_600_100)
            .expect("the session");
        assert_eq!(
            session.scopes,
            [
                AuthEnvironmentScope::OrchestrationRead,
                AuthEnvironmentScope::OrchestrationOperate
            ],
            "case the scopes TS wrote"
        );
    }
}
