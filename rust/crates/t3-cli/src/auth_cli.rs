//! The `pair` and `auth` subcommands: credential issuance against a T3 home's local store.

use std::path::Path;

use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;
use t3_contracts::auth::{AUTH_STANDARD_CLIENT_SCOPES, AuthEnvironmentScope};
use t3_rpc::auth::{
    AuthPairingLinkRecord, AuthStore, IssuedAccessToken, ONE_TIME_TOKEN_SUBJECT,
    PAIRING_CREDENTIAL_TTL_MS, SESSION_TTL_MS,
};
use t3_server::auth::open_auth_store;
use t3_server::bootstrap::derive_server_paths;

use crate::args::{
    ArgsError, PairArgs, PairingCreateArgs, PairingListArgs, PairingRevokeArgs, SessionIssueArgs,
    parse_ttl_ms,
};

/// The subject a CLI-issued session carries, TS `DEFAULT_SESSION_SUBJECT`.
const DEFAULT_SESSION_SUBJECT: &str = "cli-issued-session";
/// The administrative bootstrap's subject; its links never appear in a listing.
const ADMINISTRATIVE_BOOTSTRAP_SUBJECT: &str = "administrative-bootstrap";
/// The method every CLI-issued session records, TS `issueSession`.
const ISSUED_SESSION_METHOD: &str = "bearer-access-token";
/// The client description every CLI-issued session carries; the store keeps no client metadata.
const UNLABELED_CLIENT: &str = "unlabeled client";

/// Why an `auth` or `pair` command failed.
#[derive(Debug, thiserror::Error)]
pub enum AuthCliError {
    /// The T3 home could not be opened.
    #[error("{message}: {source}")]
    Storage {
        /// What the command was doing.
        message: String,
        /// The underlying failure.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A credential could not be issued or revoked.
    #[error("{message}: {source}")]
    Issuance {
        /// What the command was doing.
        message: String,
        /// The auth failure.
        source: t3_rpc::auth::AuthError,
    },
    /// The `--base-url` could not become a pair link.
    #[error("invalid --base-url {0}: expected an http or https URL")]
    BaseUrl(String),
    /// A `--ttl` text the CLI refused.
    #[error("{0}")]
    Duration(String),
}

impl From<ArgsError> for AuthCliError {
    fn from(error: ArgsError) -> Self {
        Self::Duration(error.to_string())
    }
}

impl AuthCliError {
    fn storage(
        message: impl Into<String>,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self::Storage {
            message: message.into(),
            source: source.into(),
        }
    }

    fn issuance(message: impl Into<String>, source: t3_rpc::auth::AuthError) -> Self {
        Self::Issuance {
            message: message.into(),
            source,
        }
    }
}

/// `t3 pair`: issues a pairing credential and prints it, TS `cli/pair.ts`'s local issuance.
///
/// # Errors
/// [`AuthCliError`] when the store cannot be opened or the credential minted.
pub fn pair(args: &PairArgs) -> Result<(), AuthCliError> {
    let ttl_ms = match &args.ttl {
        Some(raw) => parse_ttl_ms(raw)?,
        None => PAIRING_CREDENTIAL_TTL_MS,
    };
    with_store(&args.t3_home, |store| {
        let link = store
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                ttl_ms,
                args.label.clone(),
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .map_err(|source| AuthCliError::issuance("issue the pairing credential", source))?;
        print!(
            "{}",
            format_issued_pairing(&link, args.base_url.as_deref(), false)?
        );
        Ok(())
    })
}

/// `t3 auth session issue`: mints a bearer session and prints it, TS `sessionIssueCommand`.
///
/// # Errors
/// [`AuthCliError`] when the store cannot be opened or the session minted.
pub fn session_issue(args: &SessionIssueArgs) -> Result<(), AuthCliError> {
    let ttl_ms = match &args.ttl {
        Some(raw) => parse_ttl_ms(raw)?,
        None => SESSION_TTL_MS,
    };
    let scopes: Vec<AuthEnvironmentScope> = if args.scopes.is_empty() {
        AUTH_STANDARD_CLIENT_SCOPES.to_vec()
    } else {
        args.scopes.clone()
    };
    let subject = args.subject.as_deref().unwrap_or(DEFAULT_SESSION_SUBJECT);
    with_store(&args.t3_home, |store| {
        let issued = store
            .issue_session(subject, &scopes, ttl_ms, args.label.clone(), now_ms())
            .map_err(|source| AuthCliError::issuance("issue the session", source))?;
        print!(
            "{}",
            format_issued_session(&issued, args.json, args.token_only)
        );
        Ok(())
    })
}

/// `t3 auth pairing create`: mints a pairing credential and prints it, TS `pairingCreateCommand`.
///
/// # Errors
/// [`AuthCliError`] when the store cannot be opened or the credential minted.
pub fn pairing_create(args: &PairingCreateArgs) -> Result<(), AuthCliError> {
    let ttl_ms = match &args.ttl {
        Some(raw) => parse_ttl_ms(raw)?,
        None => PAIRING_CREDENTIAL_TTL_MS,
    };
    let scopes: Vec<AuthEnvironmentScope> = if args.scopes.is_empty() {
        AUTH_STANDARD_CLIENT_SCOPES.to_vec()
    } else {
        args.scopes.clone()
    };
    with_store(&args.t3_home, |store| {
        let link = store
            .issue_pairing_credential(
                &scopes,
                ttl_ms,
                args.label.clone(),
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .map_err(|source| AuthCliError::issuance("issue the pairing credential", source))?;
        print!(
            "{}",
            format_issued_pairing(&link, args.base_url.as_deref(), args.json)?
        );
        Ok(())
    })
}

/// `t3 auth pairing list`: prints the active pairing credentials, TS `pairingListCommand`.
///
/// # Errors
/// [`AuthCliError`] when the store cannot be opened or the rows cannot be read.
pub fn pairing_list(args: &PairingListArgs) -> Result<(), AuthCliError> {
    with_store(&args.t3_home, |store| {
        let links = listed_pairing_links(
            store
                .list_active_pairing_links(now_ms())
                .map_err(|source| AuthCliError::issuance("list the pairing credentials", source))?,
        );
        print!("{}", format_pairing_list(&links, args.json));
        Ok(())
    })
}

/// TS `listPairingLinks`: no administrative bootstrap link and no agent approval codes.
fn listed_pairing_links(links: Vec<AuthPairingLinkRecord>) -> Vec<AuthPairingLinkRecord> {
    links
        .into_iter()
        .filter(|link| {
            link.subject != ADMINISTRATIVE_BOOTSTRAP_SUBJECT
                && !link
                    .subject
                    .starts_with(t3_rpc::auth::MCP_APPROVAL_SUBJECT_PREFIX)
        })
        .collect()
}

/// `t3 auth pairing revoke <id>`: revokes one credential, TS `pairingRevokeCommand`.
///
/// # Errors
/// [`AuthCliError`] when the store cannot be opened or the revocation fails.
pub fn pairing_revoke(args: &PairingRevokeArgs) -> Result<(), AuthCliError> {
    with_store(&args.t3_home, |store| {
        let revoked = store
            .revoke_pairing_link(&args.id, now_ms())
            .map_err(|source| AuthCliError::issuance("revoke the pairing credential", source))?;
        println!(
            "{}",
            if revoked {
                format!("Revoked pairing credential {}.", args.id)
            } else {
                format!("No active pairing credential found for {}.", args.id)
            }
        );
        Ok(())
    })
}

/// Runs `action` against the auth store of `t3_home`, migrations first.
fn with_store<T>(
    t3_home: &Path,
    action: impl FnOnce(AuthStore) -> Result<T, AuthCliError>,
) -> Result<T, AuthCliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|source| AuthCliError::storage("start the migration runtime", Box::new(source)))?;
    let opened = runtime.block_on(async {
        let paths = derive_server_paths(t3_home);
        // The server's bootstrap creates the state dir before the first database touch.
        std::fs::create_dir_all(&paths.state_dir)
            .map_err(|source| AuthCliError::storage("create the state directory", source))?;
        let pool = t3_sqlite::pool::SqlitePool::open(paths.db_path.clone(), 1)
            .map_err(|source| AuthCliError::storage("open the state database", source))?;
        pool.write(t3_sqlite::migrations::run_all)
            .await
            .map_err(|source| AuthCliError::storage("run the state migrations", source))?;
        let store = open_auth_store(&paths, t3_rpc::auth::AuthConfig::default())
            .map_err(|source| AuthCliError::storage("open the auth store", source))?;
        // The pool's worker outlives the command only while the store is in use.
        drop(pool);
        Ok::<AuthStore, AuthCliError>(store)
    })?;
    action(opened)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

fn iso(epoch_millis: i64) -> String {
    DateTimeUtc::from_epoch_millis(epoch_millis)
        .map(DateTimeUtc::to_iso_string)
        .unwrap_or_default()
}

fn scope_texts(scopes: &[AuthEnvironmentScope]) -> Vec<String> {
    scopes
        .iter()
        .map(|scope| {
            serde_json::to_value(scope)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
        .collect()
}

/// The pair link for a credential, TS `buildPairingUrl`: `<base>/pair#token=<credential>`.
fn build_pair_url(base_url: &str, credential: &str) -> Result<String, AuthCliError> {
    let (scheme, rest) = base_url
        .split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
        .ok_or_else(|| AuthCliError::BaseUrl(base_url.to_owned()))?;
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.is_empty())
        .ok_or_else(|| AuthCliError::BaseUrl(base_url.to_owned()))?;
    Ok(format!("{scheme}://{authority}/pair#token={credential}"))
}

/// Formats an issued credential, TS `formatIssuedPairingCredential`.
fn format_issued_pairing(
    link: &AuthPairingLinkRecord,
    base_url: Option<&str>,
    json: bool,
) -> Result<String, AuthCliError> {
    let pair_url = match base_url {
        Some(url) if !url.is_empty() => Some(build_pair_url(url, &link.credential)?),
        _ => None,
    };
    if json {
        let mut payload = serde_json::Map::new();
        payload.insert("id".to_owned(), json!(link.id));
        payload.insert("credential".to_owned(), json!(link.credential));
        if let Some(label) = link.label.as_deref().filter(|label| !label.is_empty()) {
            payload.insert("label".to_owned(), json!(label));
        }
        payload.insert("scopes".to_owned(), json!(scope_texts(&link.scopes)));
        payload.insert("expiresAt".to_owned(), json!(iso(link.expires_at_ms)));
        if let Some(pair_url) = &pair_url {
            payload.insert("pairUrl".to_owned(), json!(pair_url));
        }
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(payload))
                .unwrap_or_else(|_| "{}".to_owned())
        ));
    }
    let mut lines = vec![
        format!("Issued client pairing token {}.", link.id),
        format!("Token: {}", link.credential),
    ];
    if let Some(pair_url) = &pair_url {
        lines.push(format!("Pair URL: {pair_url}"));
    }
    lines.push(format!("Expires at: {}", iso(link.expires_at_ms)));
    Ok(format!("{}\n", lines.join("\n")))
}

/// Formats the pairing credential list, TS `formatPairingCredentialList`.
fn format_pairing_list(links: &[AuthPairingLinkRecord], json: bool) -> String {
    if json {
        let rows: Vec<Value> = links
            .iter()
            .map(|link| {
                let mut payload = serde_json::Map::new();
                payload.insert("id".to_owned(), json!(link.id));
                if let Some(label) = link.label.as_deref().filter(|label| !label.is_empty()) {
                    payload.insert("label".to_owned(), json!(label));
                }
                payload.insert("scopes".to_owned(), json!(scope_texts(&link.scopes)));
                payload.insert("createdAt".to_owned(), json!(iso(link.created_at_ms)));
                payload.insert("expiresAt".to_owned(), json!(iso(link.expires_at_ms)));
                Value::Object(payload)
            })
            .collect();
        return format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Array(rows)).unwrap_or_else(|_| "[]".to_owned())
        );
    }
    if links.is_empty() {
        return "No active pairing credentials.\n".to_owned();
    }
    let blocks: Vec<String> = links
        .iter()
        .map(|link| {
            let title = match &link.label {
                Some(label) if !label.is_empty() => format!("{} ({label})", link.id),
                _ => link.id.clone(),
            };
            [
                title,
                format!("  scopes: {}", scope_texts(&link.scopes).join(" ")),
                format!("  created: {}", iso(link.created_at_ms)),
                format!("  expires: {}", iso(link.expires_at_ms)),
            ]
            .join("\n")
        })
        .collect();
    format!("{}\n", blocks.join("\n\n"))
}

/// Formats an issued session, TS `formatIssuedSession`.
fn format_issued_session(issued: &IssuedAccessToken, json: bool, token_only: bool) -> String {
    if token_only {
        return format!("{}\n", issued.access_token);
    }
    let session = &issued.session;
    if json {
        let payload = json!({
            "sessionId": session.session_id,
            "token": issued.access_token,
            "method": ISSUED_SESSION_METHOD,
            "scopes": scope_texts(&issued.scopes),
            "subject": session.subject,
            "client": UNLABELED_CLIENT,
            "expiresAt": iso(session.expires_at_ms),
        });
        return format!(
            "{}\n",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    }
    format!(
        "Issued bearer access token {}.\nScopes: {}\nToken: {}\nSubject: {}\nClient: {UNLABELED_CLIENT}\nExpires at: {}\n",
        session.session_id,
        scope_texts(&issued.scopes).join(" "),
        issued.access_token,
        session.subject,
        iso(session.expires_at_ms),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(label: Option<&str>) -> AuthPairingLinkRecord {
        AuthPairingLinkRecord {
            id: "link-1".to_owned(),
            credential: "TOKEN123".to_owned(),
            method: "one-time-token".to_owned(),
            scopes: vec![AuthEnvironmentScope::OrchestrationRead],
            subject: ONE_TIME_TOKEN_SUBJECT.to_owned(),
            label: label.map(str::to_owned),
            proof_key_thumbprint: None,
            created_at_ms: 0,
            expires_at_ms: 300_000,
            consumed_at_ms: None,
            revoked_at_ms: None,
        }
    }

    #[test]
    fn pairing_list_hides_bootstrap_and_agent_approval_links() {
        let with_subject = |id: &str, subject: &str| AuthPairingLinkRecord {
            id: id.to_owned(),
            subject: subject.to_owned(),
            ..link(None)
        };
        let listed = listed_pairing_links(vec![
            with_subject("plain", ONE_TIME_TOKEN_SUBJECT),
            with_subject("admin", ADMINISTRATIVE_BOOTSTRAP_SUBJECT),
            with_subject("approval", "mcp-approval:read-only"),
            with_subject("peer", "mcp-approval:peer-link:auto"),
        ]);
        let ids: Vec<&str> = listed.iter().map(|link| link.id.as_str()).collect();
        assert_eq!(ids, vec!["plain"]);
    }

    #[test]
    fn issued_credentials_format_like_the_ts_cli() {
        let text = format_issued_pairing(&link(None), None, false)
            .expect("the text form")
            .clone();
        assert!(
            text.starts_with("Issued client pairing token link-1.\nToken: TOKEN123\n"),
            "case the text form, got {text}"
        );
        assert!(
            text.ends_with("Expires at: 1970-01-01T00:05:00.000Z\n"),
            "case the text form, got {text}"
        );

        let with_url =
            format_issued_pairing(&link(Some("laptop")), Some("http://127.0.0.1:3773/"), false)
                .expect("the URL form");
        assert!(
            with_url.contains("Pair URL: http://127.0.0.1:3773/pair#token=TOKEN123"),
            "case the URL form, got {with_url}"
        );

        let json = format_issued_pairing(&link(Some("laptop")), Some("https://t3.example"), true)
            .expect("the JSON form");
        let parsed: Value = serde_json::from_str(&json).expect("case the JSON form");
        assert_eq!(parsed["id"], json!("link-1"), "case the JSON form");
        assert_eq!(
            parsed["credential"],
            json!("TOKEN123"),
            "case the JSON form"
        );
        assert_eq!(parsed["label"], json!("laptop"), "case the JSON form");
        assert_eq!(
            parsed["scopes"],
            json!(["orchestration:read"]),
            "case the JSON form"
        );
        assert_eq!(
            parsed["pairUrl"],
            json!("https://t3.example/pair#token=TOKEN123"),
            "case the JSON form"
        );

        assert!(
            format_issued_pairing(&link(None), Some("not a url"), false).is_err(),
            "case a malformed base URL"
        );
    }

    #[test]
    fn lists_and_sessions_format_like_the_ts_cli() {
        assert_eq!(
            format_pairing_list(&[], false),
            "No active pairing credentials.\n",
            "case the empty list"
        );
        let listed = format_pairing_list(&[link(Some("laptop"))], false);
        assert!(
            listed.starts_with("link-1 (laptop)\n  scopes: orchestration:read\n"),
            "case the text list, got {listed}"
        );
        let listed_json: Value = serde_json::from_str(&format_pairing_list(&[link(None)], true))
            .expect("case the JSON list");
        assert_eq!(listed_json[0]["id"], json!("link-1"), "case the JSON list");
        assert!(
            listed_json[0].get("label").is_none(),
            "case the JSON list omits the empty label"
        );

        let issued = IssuedAccessToken {
            access_token: "tok".to_owned(),
            expires_in_seconds: 300,
            scopes: vec![AuthEnvironmentScope::OrchestrationRead],
            session: std::sync::Arc::new(t3_rpc::auth::AuthSession {
                session_id: "session-1".to_owned(),
                subject: DEFAULT_SESSION_SUBJECT.to_owned(),
                scopes: vec![AuthEnvironmentScope::OrchestrationRead],
                expires_at_ms: 300_000,
            }),
        };
        assert_eq!(
            format_issued_session(&issued, false, true),
            "tok\n",
            "case token-only"
        );
        let text = format_issued_session(&issued, false, false);
        assert!(
            text.starts_with(
                "Issued bearer access token session-1.\nScopes: orchestration:read\nToken: tok\n"
            ),
            "case the text session, got {text}"
        );
        let parsed: Value = serde_json::from_str(&format_issued_session(&issued, true, false))
            .expect("case the JSON session");
        assert_eq!(
            parsed["method"],
            json!("bearer-access-token"),
            "case the JSON session"
        );
        assert_eq!(
            parsed["subject"],
            json!("cli-issued-session"),
            "case the JSON session"
        );
    }

    #[test]
    fn build_pair_url_rejects_non_http_bases() {
        assert!(build_pair_url("ftp://host", "T").is_err(), "case ftp");
        assert!(
            build_pair_url("http://", "T").is_err(),
            "case empty authority"
        );
        assert_eq!(
            build_pair_url("https://host:3773/some/path?x=1", "T").expect("case https"),
            "https://host:3773/pair#token=T",
            "case https"
        );
    }
}
