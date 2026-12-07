//! Reads and writes over the `auth_sessions` and `auth_pairing_links` tables (lane F2-05), with
//! the same SQL the TypeScript persistence layer runs.

use rusqlite::OptionalExtension as _;

use crate::error::SqliteError;

/// One `auth_sessions` row; `scopes` holds the JSON array the column stores.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuthSessionRow {
    /// `session_id`.
    pub session_id: String,
    /// `subject`.
    pub subject: String,
    /// `scopes`, decoded from its JSON array string.
    pub scopes: Vec<String>,
    /// `method`.
    pub method: String,
    /// `client_label`.
    pub client_label: Option<String>,
    /// `client_ip_address`.
    pub client_ip_address: Option<String>,
    /// `client_user_agent`.
    pub client_user_agent: Option<String>,
    /// `client_device_type`.
    pub client_device_type: String,
    /// `client_os`.
    pub client_os: Option<String>,
    /// `client_browser`.
    pub client_browser: Option<String>,
    /// `issued_at`.
    pub issued_at: String,
    /// `expires_at`.
    pub expires_at: String,
    /// `last_connected_at`.
    pub last_connected_at: Option<String>,
    /// `revoked_at`.
    pub revoked_at: Option<String>,
    /// `proof_key_thumbprint`.
    pub proof_key_thumbprint: Option<String>,
}

/// The values `create_auth_session` writes into a new `auth_sessions` row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewAuthSession {
    /// `session_id`.
    pub session_id: String,
    /// `subject`.
    pub subject: String,
    /// The granted scopes, serialized as a JSON array string.
    pub scopes: Vec<String>,
    /// `method`.
    pub method: String,
    /// `client_label`.
    pub client_label: Option<String>,
    /// `client_ip_address`.
    pub client_ip_address: Option<String>,
    /// `client_user_agent`.
    pub client_user_agent: Option<String>,
    /// `client_device_type`; `unknown` when unset.
    pub client_device_type: Option<String>,
    /// `client_os`.
    pub client_os: Option<String>,
    /// `client_browser`.
    pub client_browser: Option<String>,
    /// `issued_at`.
    pub issued_at: String,
    /// `expires_at`.
    pub expires_at: String,
    /// `proof_key_thumbprint`.
    pub proof_key_thumbprint: Option<String>,
}

/// One `auth_pairing_links` row; `scopes` holds the JSON array the column stores.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuthPairingLinkRow {
    /// `id`.
    pub id: String,
    /// `credential`.
    pub credential: String,
    /// `method`.
    pub method: String,
    /// `scopes`, decoded from its JSON array string.
    pub scopes: Vec<String>,
    /// `subject`.
    pub subject: String,
    /// `label`.
    pub label: Option<String>,
    /// `proof_key_thumbprint`.
    pub proof_key_thumbprint: Option<String>,
    /// `created_at`.
    pub created_at: String,
    /// `expires_at`.
    pub expires_at: String,
    /// `consumed_at`.
    pub consumed_at: Option<String>,
    /// `revoked_at`.
    pub revoked_at: Option<String>,
    /// `requires_connect_approval`.
    pub requires_connect_approval: bool,
    /// Whether the link's proof key is a trusted T3 Connect device.
    pub connect_approved: bool,
    /// `requested_client_json`.
    pub requested_client: Option<String>,
}

/// The values `create_auth_pairing_link` writes into a new `auth_pairing_links` row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewAuthPairingLink {
    /// `id`.
    pub id: String,
    /// `credential`.
    pub credential: String,
    /// `method`.
    pub method: String,
    /// The granted scopes, serialized as a JSON array string.
    pub scopes: Vec<String>,
    /// `subject`.
    pub subject: String,
    /// `label`.
    pub label: Option<String>,
    /// `proof_key_thumbprint`.
    pub proof_key_thumbprint: Option<String>,
    /// `requires_connect_approval`.
    pub requires_connect_approval: bool,
    /// `created_at`.
    pub created_at: String,
    /// `expires_at`.
    pub expires_at: String,
}

const SESSION_ROW_COLUMNS: &str = "session_id AS \"sessionId\", \
     subject AS \"subject\", \
     scopes AS \"scopes\", \
     method AS \"method\", \
     client_label AS \"clientLabel\", \
     client_ip_address AS \"clientIpAddress\", \
     client_user_agent AS \"clientUserAgent\", \
     client_device_type AS \"clientDeviceType\", \
     client_os AS \"clientOs\", \
     client_browser AS \"clientBrowser\", \
     issued_at AS \"issuedAt\", \
     expires_at AS \"expiresAt\", \
     last_connected_at AS \"lastConnectedAt\", \
     revoked_at AS \"revokedAt\", \
     proof_key_thumbprint AS \"proofKeyThumbprint\"";

const PAIRING_LINK_ROW_COLUMNS: &str = "id AS \"id\", \
     credential AS \"credential\", \
     method AS \"method\", \
     scopes AS \"scopes\", \
     subject AS \"subject\", \
     label AS \"label\", \
     proof_key_thumbprint AS \"proofKeyThumbprint\", \
     created_at AS \"createdAt\", \
     expires_at AS \"expiresAt\", \
     consumed_at AS \"consumedAt\", \
     revoked_at AS \"revokedAt\", \
     requires_connect_approval AS \"requiresConnectApproval\", \
     EXISTS ( \
       SELECT 1 FROM auth_connect_devices \
       WHERE auth_connect_devices.proof_key_thumbprint = auth_pairing_links.proof_key_thumbprint \
     ) AS \"connectApproved\", \
     requested_client_json AS \"requestedClient\"";

/// `AuthSessions.create`: inserts a session row and fails when the id is already taken.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when a scope
/// list does not encode as JSON.
pub fn create_auth_session(
    conn: &rusqlite::Connection,
    session: &NewAuthSession,
) -> Result<(), SqliteError> {
    conn.execute(
        "INSERT INTO auth_sessions (
            session_id,
            subject,
            scopes,
            method,
            client_label,
            client_ip_address,
            client_user_agent,
            client_device_type,
            client_os,
            client_browser,
            issued_at,
            expires_at,
            revoked_at,
            proof_key_thumbprint
          )
          VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)",
        (
            session.session_id.as_str(),
            session.subject.as_str(),
            scopes_json(&session.scopes)?,
            session.method.as_str(),
            session.client_label.as_deref(),
            session.client_ip_address.as_deref(),
            session.client_user_agent.as_deref(),
            session.client_device_type.as_deref().unwrap_or("unknown"),
            session.client_os.as_deref(),
            session.client_browser.as_deref(),
            session.issued_at.as_str(),
            session.expires_at.as_str(),
            session.proof_key_thumbprint.as_deref(),
        ),
    )?;
    Ok(())
}

/// `AuthSessions.createIfAbsent`: inserts a session row and ignores a repeated id.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when a scope
/// list does not encode as JSON.
pub fn create_auth_session_if_absent(
    conn: &rusqlite::Connection,
    session: &NewAuthSession,
) -> Result<(), SqliteError> {
    conn.execute(
        "INSERT INTO auth_sessions (
            session_id, subject, scopes, method, client_label, client_ip_address,
            client_user_agent, client_device_type, client_os, client_browser, issued_at,
            expires_at, revoked_at, proof_key_thumbprint
          )
          VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)
          ON CONFLICT(session_id) DO NOTHING",
        (
            session.session_id.as_str(),
            session.subject.as_str(),
            scopes_json(&session.scopes)?,
            session.method.as_str(),
            session.client_label.as_deref(),
            session.client_ip_address.as_deref(),
            session.client_user_agent.as_deref(),
            session.client_device_type.as_deref().unwrap_or("unknown"),
            session.client_os.as_deref(),
            session.client_browser.as_deref(),
            session.issued_at.as_str(),
            session.expires_at.as_str(),
            session.proof_key_thumbprint.as_deref(),
        ),
    )?;
    Ok(())
}

/// `AuthSessions.getById`: the row `session_id` names, or `None`.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when the
/// scopes column does not hold a JSON array.
pub fn get_auth_session(
    conn: &rusqlite::Connection,
    session_id: &str,
) -> Result<Option<AuthSessionRow>, SqliteError> {
    let sql = format!("SELECT {SESSION_ROW_COLUMNS} FROM auth_sessions WHERE session_id = ?");
    let Some(row) = conn
        .query_row(&sql, [session_id], read_session_row)
        .optional()?
    else {
        return Ok(None);
    };
    Ok(Some(row))
}

/// `AuthSessions.listActive`: rows that are not revoked and either unexpired or named in
/// `connected_session_ids`, newest first.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when the
/// scopes column does not hold a JSON array.
pub fn list_active_auth_sessions(
    conn: &rusqlite::Connection,
    now: &str,
    connected_session_ids: &[String],
) -> Result<Vec<AuthSessionRow>, SqliteError> {
    let placeholders = if connected_session_ids.is_empty() {
        String::new()
    } else {
        format!(
            " OR session_id IN ({})",
            vec!["?"; connected_session_ids.len()].join(", ")
        )
    };
    let sql = format!(
        "SELECT {SESSION_ROW_COLUMNS} FROM auth_sessions \
         WHERE revoked_at IS NULL AND (expires_at > ?{placeholders}) \
         ORDER BY issued_at DESC, session_id DESC"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = if connected_session_ids.is_empty() {
        statement.query_map([now], read_session_row)?
    } else {
        let params = rusqlite::params_from_iter(
            std::iter::once(rusqlite::types::Value::Text(now.to_owned())).chain(
                connected_session_ids
                    .iter()
                    .cloned()
                    .map(rusqlite::types::Value::Text),
            ),
        );
        statement.query_map(params, read_session_row)?
    };
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// `AuthSessions.revoke`: stamps `revoked_at` on a live row; false when nothing was revoked.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_auth_session(
    conn: &rusqlite::Connection,
    session_id: &str,
    revoked_at: &str,
) -> Result<bool, SqliteError> {
    let changed = conn.execute(
        "UPDATE auth_sessions SET revoked_at = ? WHERE session_id = ? AND revoked_at IS NULL",
        (revoked_at, session_id),
    )?;
    Ok(changed > 0)
}

/// `AuthSessions.revokeActiveSessionsForReplacement`: revokes the active rows `session_id` names,
/// or the active rows of `subject` and `method` when it is `None`; returns their ids.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_active_auth_sessions_for_replacement(
    conn: &rusqlite::Connection,
    subject: &str,
    method: &str,
    replace_session_id: Option<&str>,
    revoked_at: &str,
) -> Result<Vec<String>, SqliteError> {
    let mut statement = match replace_session_id {
        Some(_) => conn.prepare(
            "UPDATE auth_sessions SET revoked_at = ?
             WHERE session_id = ? AND method = ? AND revoked_at IS NULL AND expires_at > ?
             RETURNING session_id AS \"sessionId\"",
        )?,
        None => conn.prepare(
            "UPDATE auth_sessions SET revoked_at = ?
             WHERE subject = ? AND method = ? AND revoked_at IS NULL AND expires_at > ?
             RETURNING session_id AS \"sessionId\"",
        )?,
    };
    let rows: Vec<String> = match replace_session_id {
        Some(session_id) => statement
            .query_map((revoked_at, session_id, method, revoked_at), |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?,
        None => statement
            .query_map((revoked_at, subject, method, revoked_at), |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?,
    };
    Ok(rows)
}

/// `AuthSessions.revokeAllExcept`: revokes every live row but `current_session_id`; returns their
/// ids.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_other_auth_sessions(
    conn: &rusqlite::Connection,
    current_session_id: &str,
    revoked_at: &str,
) -> Result<Vec<String>, SqliteError> {
    let rows = conn
        .prepare(
            "UPDATE auth_sessions SET revoked_at = ?
             WHERE session_id <> ? AND revoked_at IS NULL
             RETURNING session_id AS \"sessionId\"",
        )?
        .query_map((revoked_at, current_session_id), |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `AuthSessions.setLastConnectedAt`: stamps a live row's last connection.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn set_auth_session_last_connected_at(
    conn: &rusqlite::Connection,
    session_id: &str,
    last_connected_at: &str,
) -> Result<(), SqliteError> {
    conn.execute(
        "UPDATE auth_sessions SET last_connected_at = ?
         WHERE session_id = ? AND revoked_at IS NULL",
        (last_connected_at, session_id),
    )?;
    Ok(())
}

/// `AuthSessions.revokeByProofKey`: stamps `revoked_at` on every live row bound to the proof
/// key; returns the revoked session ids.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_auth_sessions_by_proof_key(
    conn: &rusqlite::Connection,
    proof_key_thumbprint: &str,
    revoked_at: &str,
) -> Result<Vec<String>, SqliteError> {
    let rows = conn
        .prepare(
            "UPDATE auth_sessions SET revoked_at = ?2
             WHERE proof_key_thumbprint = ?1 AND revoked_at IS NULL
             RETURNING session_id AS \"sessionId\"",
        )?
        .query_map((proof_key_thumbprint, revoked_at), |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `AuthPairingLinks.revokeUnspentByProofKey`: revokes the unspent, unrevoked links the
/// proof-key rules select; returns their ids.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_unspent_auth_pairing_links_by_proof_key(
    conn: &rusqlite::Connection,
    proof_key_thumbprint: Option<&str>,
    keep_proof_key_thumbprint: Option<&str>,
    include_unbound: bool,
    revoked_at: &str,
) -> Result<Vec<String>, SqliteError> {
    // Only T3 Connect mints bind a proof key, so bound links are that key's connect credentials.
    let rows = conn
        .prepare(
            "UPDATE auth_pairing_links
             SET revoked_at = ?4
             WHERE revoked_at IS NULL
               AND consumed_at IS NULL
               AND (
                 (
                   proof_key_thumbprint IS NOT NULL
                   AND (?1 IS NULL OR proof_key_thumbprint = ?1)
                   AND proof_key_thumbprint IS NOT ?2
                 )
                 OR (proof_key_thumbprint IS NULL AND ?3 = 1)
               )
             RETURNING id AS \"id\"",
        )?
        .query_map(
            (
                proof_key_thumbprint,
                keep_proof_key_thumbprint,
                i64::from(include_unbound),
                revoked_at,
            ),
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `AuthConnectDevices.remove`: deletes the device row `proof_key_thumbprint` names; true when a
/// row was removed.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn remove_auth_connect_device(
    conn: &rusqlite::Connection,
    proof_key_thumbprint: &str,
) -> Result<bool, SqliteError> {
    let removed = conn
        .query_row(
            "DELETE FROM auth_connect_devices
             WHERE proof_key_thumbprint = ?1
             RETURNING proof_key_thumbprint AS \"proofKeyThumbprint\"",
            [proof_key_thumbprint],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .is_some();
    Ok(removed)
}

/// `AuthConnectDevices.removeAllExcept`: deletes every device row but `keep`'s; returns how many
/// rows were removed.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn remove_auth_connect_devices_except(
    conn: &rusqlite::Connection,
    keep: Option<&str>,
) -> Result<usize, SqliteError> {
    let mut statement = conn.prepare(
        "DELETE FROM auth_connect_devices
         WHERE proof_key_thumbprint IS NOT ?1
         RETURNING proof_key_thumbprint AS \"proofKeyThumbprint\"",
    )?;
    let removed = statement.query_map([keep], |row| row.get::<_, String>(0))?;
    let mut count = 0;
    for row in removed {
        row?;
        count += 1;
    }
    Ok(count)
}

/// `AuthPairingLinks.create`: inserts a pairing link row.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when a scope
/// list does not encode as JSON.
pub fn create_auth_pairing_link(
    conn: &rusqlite::Connection,
    link: &NewAuthPairingLink,
) -> Result<(), SqliteError> {
    conn.execute(
        "INSERT INTO auth_pairing_links (
            id, credential, method, scopes, subject, label, proof_key_thumbprint,
            requires_connect_approval, created_at, expires_at, consumed_at, revoked_at
          )
          VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL)",
        (
            link.id.as_str(),
            link.credential.as_str(),
            link.method.as_str(),
            scopes_json(&link.scopes)?,
            link.subject.as_str(),
            link.label.as_deref(),
            link.proof_key_thumbprint.as_deref(),
            i64::from(link.requires_connect_approval),
            link.created_at.as_str(),
            link.expires_at.as_str(),
        ),
    )?;
    Ok(())
}

/// `AuthPairingLinks.consumeAvailable`: spends an unrevoked, unconsumed, unexpired link and
/// returns the row it consumed.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when the
/// scopes column does not hold a JSON array.
#[allow(clippy::too_many_arguments)]
pub fn consume_auth_pairing_link(
    conn: &rusqlite::Connection,
    credential: &str,
    proof_key_thumbprint: Option<&str>,
    requested_scopes: Option<&[String]>,
    required_scopes: Option<&[String]>,
    allowed_subject: Option<&str>,
    consumed_at: &str,
    now: &str,
) -> Result<Option<AuthPairingLinkRow>, SqliteError> {
    let requested_json = scopes_json(requested_scopes.unwrap_or(&[]))?;
    let required_json = scopes_json(required_scopes.unwrap_or(&[]))?;
    // TS passes 1 when no scopes were requested, which skips the containment check.
    let check_requested = i64::from(requested_scopes.is_none());
    let sql = format!(
        "UPDATE auth_pairing_links
         SET consumed_at = ?1
         WHERE credential = ?2
           AND revoked_at IS NULL
           AND consumed_at IS NULL
           AND expires_at > ?7
           AND (subject NOT LIKE 'mcp-approval:%' OR subject = ?6)
           AND (proof_key_thumbprint IS NULL OR proof_key_thumbprint = ?3)
           AND (
             requires_connect_approval = 0
             OR proof_key_thumbprint IN (
               SELECT proof_key_thumbprint FROM auth_connect_devices
             )
           )
           AND (?4 OR EXISTS (
             SELECT 1 FROM json_each(?5) AS requested
             WHERE requested.value IN (
               SELECT value FROM json_each(auth_pairing_links.scopes)
             )
           ))
           AND NOT EXISTS (
             SELECT 1 FROM json_each(?) AS required
             WHERE required.value NOT IN (
               SELECT value FROM json_each(auth_pairing_links.scopes)
             )
           )
         RETURNING {PAIRING_LINK_ROW_COLUMNS}"
    );
    let row = conn
        .query_row(
            &sql,
            rusqlite::params![
                consumed_at,
                credential,
                proof_key_thumbprint,
                check_requested,
                requested_json,
                allowed_subject,
                now,
                required_json,
            ],
            read_pairing_link_row,
        )
        .optional()?;
    Ok(row)
}

/// `AuthPairingLinks.listActive`: unrevoked, unconsumed and unexpired links, newest first.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when the
/// scopes column does not hold a JSON array.
pub fn list_active_auth_pairing_links(
    conn: &rusqlite::Connection,
    now: &str,
) -> Result<Vec<AuthPairingLinkRow>, SqliteError> {
    let sql = format!(
        "SELECT {PAIRING_LINK_ROW_COLUMNS}
         FROM auth_pairing_links
         WHERE revoked_at IS NULL
           AND consumed_at IS NULL
           AND expires_at > ?
         ORDER BY created_at DESC, id DESC"
    );
    let rows = conn
        .prepare(&sql)?
        .query_map([now], read_pairing_link_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `AuthPairingLinks.revoke`: stamps `revoked_at` on an unconsumed link; false when nothing was
/// revoked.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails.
pub fn revoke_auth_pairing_link(
    conn: &rusqlite::Connection,
    id: &str,
    revoked_at: &str,
) -> Result<bool, SqliteError> {
    let changed = conn.execute(
        "UPDATE auth_pairing_links
         SET revoked_at = ?1,
           connect_denied = requires_connect_approval
         WHERE id = ?2
           AND revoked_at IS NULL
           AND consumed_at IS NULL
           AND NOT (
             requires_connect_approval = 1
             AND proof_key_thumbprint IN (
               SELECT proof_key_thumbprint FROM auth_connect_devices
             )
           )",
        (revoked_at, id),
    )?;
    Ok(changed > 0)
}

/// `AuthPairingLinks.getByCredential`: the row `credential` names, or `None`.
///
/// # Errors
/// [`SqliteError::Sqlite`] when the statement fails and [`SqliteError::InvalidJson`] when the
/// scopes column does not hold a JSON array.
pub fn get_auth_pairing_link_by_credential(
    conn: &rusqlite::Connection,
    credential: &str,
) -> Result<Option<AuthPairingLinkRow>, SqliteError> {
    let sql =
        format!("SELECT {PAIRING_LINK_ROW_COLUMNS} FROM auth_pairing_links WHERE credential = ?");
    let row = conn
        .query_row(&sql, [credential], read_pairing_link_row)
        .optional()?;
    Ok(row)
}

fn scopes_json(scopes: &[String]) -> Result<String, SqliteError> {
    serde_json::to_string(scopes).map_err(|source| SqliteError::InvalidJson {
        column: "scopes".to_owned(),
        source,
    })
}

fn read_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthSessionRow> {
    let scopes: String = row.get(2)?;
    Ok(AuthSessionRow {
        session_id: row.get(0)?,
        subject: row.get(1)?,
        scopes: decode_scopes(&scopes)?,
        method: row.get(3)?,
        client_label: row.get(4)?,
        client_ip_address: row.get(5)?,
        client_user_agent: row.get(6)?,
        client_device_type: row.get(7)?,
        client_os: row.get(8)?,
        client_browser: row.get(9)?,
        issued_at: row.get(10)?,
        expires_at: row.get(11)?,
        last_connected_at: row.get(12)?,
        revoked_at: row.get(13)?,
        proof_key_thumbprint: row.get(14)?,
    })
}

fn read_pairing_link_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthPairingLinkRow> {
    let scopes: String = row.get(3)?;
    Ok(AuthPairingLinkRow {
        id: row.get(0)?,
        credential: row.get(1)?,
        method: row.get(2)?,
        scopes: decode_scopes(&scopes)?,
        subject: row.get(4)?,
        label: row.get(5)?,
        proof_key_thumbprint: row.get(6)?,
        created_at: row.get(7)?,
        expires_at: row.get(8)?,
        consumed_at: row.get(9)?,
        revoked_at: row.get(10)?,
        requires_connect_approval: row.get::<_, i64>(11)? != 0,
        connect_approved: row.get::<_, bool>(12)?,
        requested_client: row.get(13)?,
    })
}

fn decode_scopes(raw: &str) -> Result<Vec<String>, rusqlite::Error> {
    serde_json::from_str(raw).map_err(|source| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(source))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn migrated() -> rusqlite::Connection {
        let mut conn = rusqlite::Connection::open_in_memory().expect("open");
        crate::migrations::run_all(&mut conn).expect("migrate");
        conn
    }

    fn session(session_id: &str, subject: &str, expires_at: &str) -> NewAuthSession {
        NewAuthSession {
            session_id: session_id.to_owned(),
            subject: subject.to_owned(),
            scopes: vec!["orchestration:read".to_owned()],
            method: "bearer-access-token".to_owned(),
            client_device_type: Some("desktop".to_owned()),
            issued_at: "2026-01-01T00:00:00.000Z".to_owned(),
            expires_at: expires_at.to_owned(),
            ..NewAuthSession::default()
        }
    }

    #[test]
    fn session_round_trip_create_get_and_revoke() {
        let conn = migrated();
        create_auth_session(
            &conn,
            &session("s-1", "desktop-bootstrap", "2027-01-01T00:00:00.000Z"),
        )
        .expect("create");
        let row = get_auth_session(&conn, "s-1")
            .expect("get")
            .expect("the row is there");
        assert_eq!(row.subject, "desktop-bootstrap", "case the subject");
        assert_eq!(row.scopes, ["orchestration:read"], "case the scopes");
        assert_eq!(row.client_device_type, "desktop", "case the device type");
        assert_eq!(row.revoked_at, None, "case a fresh row is live");
        assert_eq!(
            get_auth_session(&conn, "nope").expect("get"),
            None,
            "case an unknown id"
        );
        assert!(
            revoke_auth_session(&conn, "s-1", "2026-02-01T00:00:00.000Z").expect("revoke"),
            "case the revoke"
        );
        assert!(
            !revoke_auth_session(&conn, "s-1", "2026-02-01T00:00:00.000Z").expect("revoke"),
            "case a second revoke"
        );
        assert_eq!(
            get_auth_session(&conn, "s-1")
                .expect("get")
                .expect("the row stays")
                .revoked_at
                .as_deref(),
            Some("2026-02-01T00:00:00.000Z"),
            "case revoked_at"
        );
    }

    #[test]
    fn list_active_keeps_live_rows_only_and_orders_newest_first() {
        let conn = migrated();
        create_auth_session(&conn, &session("s-old", "a", "2026-06-01T00:00:00.000Z"))
            .expect("create");
        create_auth_session(
            &conn,
            &NewAuthSession {
                issued_at: "2026-01-02T00:00:00.000Z".to_owned(),
                ..session("s-new", "b", "2026-03-01T00:00:00.000Z")
            },
        )
        .expect("create");
        create_auth_session(
            &conn,
            &session("s-expired", "c", "2025-01-01T00:00:00.000Z"),
        )
        .expect("create");
        let active =
            list_active_auth_sessions(&conn, "2026-01-05T00:00:00.000Z", &[]).expect("list");
        let ids: Vec<&str> = active.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, ["s-new", "s-old"], "case active and ordered");
        // An expired row still counts when the caller says it is connected.
        let connected =
            list_active_auth_sessions(&conn, "2026-01-05T00:00:00.000Z", &["s-expired".to_owned()])
                .expect("list");
        assert_eq!(connected.len(), 3, "case the connected row");
    }

    #[test]
    fn revoke_others_keeps_the_current_session() {
        let conn = migrated();
        for id in ["s-1", "s-2", "s-3"] {
            create_auth_session(
                &conn,
                &session(id, "desktop-bootstrap", "2027-01-01T00:00:00.000Z"),
            )
            .expect("create");
        }
        revoke_auth_session(&conn, "s-3", "2026-01-02T00:00:00.000Z").expect("revoke");
        let revoked =
            revoke_other_auth_sessions(&conn, "s-1", "2026-01-03T00:00:00.000Z").expect("others");
        assert_eq!(revoked, ["s-2"], "case only the live other session");
        assert_eq!(
            get_auth_session(&conn, "s-1")
                .expect("get")
                .expect("the row")
                .revoked_at,
            None,
            "case the current session survives"
        );
    }

    #[test]
    fn replacement_revokes_the_matching_active_rows() {
        let conn = migrated();
        create_auth_session(
            &conn,
            &session("s-1", "desktop-bootstrap", "2027-01-01T00:00:00.000Z"),
        )
        .expect("create");
        create_auth_session(
            &conn,
            &NewAuthSession {
                method: "browser-session-cookie".to_owned(),
                ..session("s-2", "desktop-bootstrap", "2027-01-01T00:00:00.000Z")
            },
        )
        .expect("create");
        let revoked = revoke_active_auth_sessions_for_replacement(
            &conn,
            "desktop-bootstrap",
            "bearer-access-token",
            None,
            "2026-01-01T00:00:00.000Z",
        )
        .expect("replace");
        assert_eq!(revoked, ["s-1"], "case only the same subject and method");
        let revoked = revoke_active_auth_sessions_for_replacement(
            &conn,
            "desktop-bootstrap",
            "browser-session-cookie",
            Some("s-2"),
            "2026-01-01T00:00:00.000Z",
        )
        .expect("replace");
        assert_eq!(revoked, ["s-2"], "case the named row");
        set_auth_session_last_connected_at(&conn, "s-1", "2026-01-01T00:00:00.000Z")
            .expect("connected");
        assert_eq!(
            get_auth_session(&conn, "s-1")
                .expect("get")
                .expect("the row")
                .last_connected_at,
            None,
            "case a revoked row is not marked connected"
        );
    }

    #[test]
    fn pairing_links_create_consume_list_and_revoke() {
        let conn = migrated();
        create_auth_pairing_link(
            &conn,
            &NewAuthPairingLink {
                id: "link-1".to_owned(),
                credential: "cred-1".to_owned(),
                method: "desktop-bootstrap".to_owned(),
                scopes: vec!["orchestration:read".to_owned()],
                subject: "desktop".to_owned(),
                label: Some("phone".to_owned()),
                created_at: "2026-01-01T00:00:00.000Z".to_owned(),
                expires_at: "2026-01-02T00:00:00.000Z".to_owned(),
                ..NewAuthPairingLink::default()
            },
        )
        .expect("create");
        let listed =
            list_active_auth_pairing_links(&conn, "2026-01-01T12:00:00.000Z").expect("list");
        assert_eq!(listed.len(), 1, "case one active link");
        assert_eq!(listed[0].scopes, ["orchestration:read"], "case the scopes");
        assert!(
            !listed[0].connect_approved,
            "case an unbound link is not approved"
        );
        let consumed = consume_auth_pairing_link(
            &conn,
            "cred-1",
            None,
            Some(&["orchestration:read".to_owned()]),
            None,
            None,
            "2026-01-01T12:30:00.000Z",
            "2026-01-01T12:00:00.000Z",
        )
        .expect("consume");
        let consumed = consumed.expect("the link is spendable");
        assert_eq!(consumed.id, "link-1", "case the consumed link");
        assert_eq!(
            consumed.consumed_at.as_deref(),
            Some("2026-01-01T12:30:00.000Z"),
            "case consumed_at"
        );
        assert!(
            consume_auth_pairing_link(
                &conn,
                "cred-1",
                None,
                None,
                None,
                None,
                "2026-01-01T13:00:00.000Z",
                "2026-01-01T12:00:00.000Z",
            )
            .expect("consume")
            .is_none(),
            "case a spent link"
        );
        assert!(
            !list_active_auth_pairing_links(&conn, "2026-01-01T13:00:00.000Z")
                .expect("list")
                .iter()
                .any(|row| row.id == "link-1"),
            "case the spent link is not active"
        );
        create_auth_pairing_link(
            &conn,
            &NewAuthPairingLink {
                id: "link-2".to_owned(),
                credential: "cred-2".to_owned(),
                ..NewAuthPairingLink {
                    created_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    expires_at: "2026-01-02T00:00:00.000Z".to_owned(),
                    ..NewAuthPairingLink::default()
                }
            },
        )
        .expect("create");
        assert!(
            revoke_auth_pairing_link(&conn, "link-2", "2026-01-01T13:00:00.000Z").expect("revoke"),
            "case the revoke"
        );
        assert!(
            !revoke_auth_pairing_link(&conn, "link-2", "2026-01-01T13:00:00.000Z").expect("revoke"),
            "case a second revoke"
        );
        assert_eq!(
            get_auth_pairing_link_by_credential(&conn, "cred-2")
                .expect("get")
                .expect("the row")
                .revoked_at
                .as_deref(),
            Some("2026-01-01T13:00:00.000Z"),
            "case revoked_at"
        );
    }

    fn insert_connect_device(conn: &rusqlite::Connection, proof_key_thumbprint: &str) {
        conn.execute(
            "INSERT INTO auth_connect_devices (proof_key_thumbprint, client_json, approved_at)
             VALUES (?1, NULL, '2026-01-01T00:00:00.000Z')",
            [proof_key_thumbprint],
        )
        .expect("insert the device");
    }

    fn pairing_link(id: &str, proof_key_thumbprint: Option<&str>) -> NewAuthPairingLink {
        NewAuthPairingLink {
            id: id.to_owned(),
            credential: format!("cred-{id}"),
            method: "desktop-bootstrap".to_owned(),
            scopes: vec!["orchestration:read".to_owned()],
            subject: "desktop".to_owned(),
            proof_key_thumbprint: proof_key_thumbprint.map(str::to_owned),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            expires_at: "2027-01-01T00:00:00.000Z".to_owned(),
            ..NewAuthPairingLink::default()
        }
    }

    #[test]
    fn session_rows_carry_the_proof_key_thumbprint() {
        let conn = migrated();
        create_auth_session(
            &conn,
            &NewAuthSession {
                proof_key_thumbprint: Some("jkt-1".to_owned()),
                ..session("s-dpop", "desktop", "2027-01-01T00:00:00.000Z")
            },
        )
        .expect("create");
        let row = get_auth_session(&conn, "s-dpop")
            .expect("get")
            .expect("the row");
        assert_eq!(
            row.proof_key_thumbprint.as_deref(),
            Some("jkt-1"),
            "case the stored proof key"
        );
    }

    #[test]
    fn revoke_sessions_by_proof_key_revokes_only_live_bound_rows() {
        let conn = migrated();
        let bound = |id: &str, key: &str| NewAuthSession {
            proof_key_thumbprint: Some(key.to_owned()),
            ..session(id, "connect", "2027-01-01T00:00:00.000Z")
        };
        create_auth_session(&conn, &bound("s-1", "k1")).expect("create");
        create_auth_session(&conn, &bound("s-2", "k2")).expect("create");
        create_auth_session(
            &conn,
            &session("s-free", "desktop", "2027-01-01T00:00:00.000Z"),
        )
        .expect("create");
        revoke_auth_session(&conn, "s-1", "2026-01-01T01:00:00.000Z").expect("revoke");
        let revoked = revoke_auth_sessions_by_proof_key(&conn, "k1", "2026-01-02T00:00:00.000Z")
            .expect("revoke by key");
        assert_eq!(
            revoked,
            Vec::<String>::new(),
            "case the live row was already revoked"
        );
        let revoked = revoke_auth_sessions_by_proof_key(&conn, "k1", "2026-01-03T00:00:00.000Z")
            .expect("revoke by key");
        assert_eq!(revoked, Vec::<String>::new(), "case no live row is left");
        let revoked = revoke_auth_sessions_by_proof_key(&conn, "k2", "2026-01-03T00:00:00.000Z")
            .expect("revoke by key");
        assert_eq!(revoked, ["s-2"], "case the live bound row");
        assert_eq!(
            get_auth_session(&conn, "s-free")
                .expect("get")
                .expect("the row")
                .revoked_at,
            None,
            "case the unbound row survives"
        );
    }

    #[test]
    fn revoke_unspent_links_by_proof_key_follows_the_ts_rules() {
        let conn = migrated();
        for link in [
            pairing_link("link-k1", Some("k1")),
            pairing_link("link-k2", Some("k2")),
            pairing_link("link-free", None),
        ] {
            create_auth_pairing_link(&conn, &link).expect("create");
        }
        conn.execute(
            "UPDATE auth_pairing_links SET consumed_at = '2026-01-01T01:00:00.000Z' WHERE id = 'link-k1'",
            [],
        )
        .expect("spend link-k1");
        let revoked = revoke_unspent_auth_pairing_links_by_proof_key(
            &conn,
            Some("k2"),
            None,
            false,
            "2026-01-02T00:00:00.000Z",
        )
        .expect("revoke");
        assert_eq!(revoked, ["link-k2"], "case only the key's own unspent link");
        let revoked = revoke_unspent_auth_pairing_links_by_proof_key(
            &conn,
            None,
            Some("k2"),
            true,
            "2026-01-03T00:00:00.000Z",
        )
        .expect("revoke");
        assert_eq!(
            revoked,
            ["link-free"],
            "case every other link but the kept key; k2 is kept and k1 is spent"
        );
    }

    #[test]
    fn connect_device_removal_answers_by_row() {
        let conn = migrated();
        insert_connect_device(&conn, "k1");
        insert_connect_device(&conn, "k2");
        assert!(
            remove_auth_connect_device(&conn, "k1").expect("remove"),
            "case the row exists"
        );
        assert!(
            !remove_auth_connect_device(&conn, "k1").expect("remove"),
            "case the row is gone"
        );
        assert_eq!(
            remove_auth_connect_devices_except(&conn, Some("k2")).expect("remove except"),
            0,
            "case the kept row is the only one left"
        );
        insert_connect_device(&conn, "k3");
        assert_eq!(
            remove_auth_connect_devices_except(&conn, Some("k2")).expect("remove except"),
            1,
            "case k3 is removed"
        );
        assert_eq!(
            remove_auth_connect_devices_except(&conn, None).expect("remove except"),
            1,
            "case keep = None removes the kept row too"
        );
    }
}
