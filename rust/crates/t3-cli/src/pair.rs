//! `t3 pair`: finds the running server through its runtime record and mints a pairing token for
//! it, TS `apps/server/src/cli/pair.ts`.

use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use t3_contracts::auth::AUTH_STANDARD_CLIENT_SCOPES;
use t3_contracts::environment::ORCHESTRATION_PROTOCOL_VERSION;
use t3_rpc::auth::{AuthPairingLinkRecord, ONE_TIME_TOKEN_SUBJECT, PAIRING_CREDENTIAL_TTL_MS};
use t3_server::bootstrap::derive_server_paths;
use t3_server::runtime_state;

use crate::args::PairArgs;
use crate::auth_cli;

/// The serve command `NoRunningServerError` tells the operator to run.
const SERVE_COMMAND: &str = "t3 serve";
/// The connect command `NoRunningServerError` offers instead of a local server.
const CONNECT_COMMAND: &str = "t3 connect";

/// Why `t3 pair` failed.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    /// No live server answered in the T3 home, TS `NoRunningServerError`.
    #[error("{message}")]
    NoRunningServer {
        /// The whole wording, which names the checked paths and the commands to run.
        message: String,
    },
    /// The running server speaks another orchestration protocol, TS
    /// `IncompatibleServerProtocolError`.
    #[error("{message}")]
    IncompatibleServer {
        /// The whole wording, which names the versions and the CLI to use instead.
        message: String,
    },
    /// A `--ttl` text the CLI refused.
    #[error("{0}")]
    Duration(String),
    /// The credential could not be minted in the discovered T3 home.
    #[error(transparent)]
    Cli(#[from] auth_cli::AuthCliError),
}

impl From<crate::args::ArgsError> for PairError {
    fn from(error: crate::args::ArgsError) -> Self {
        Self::Duration(error.to_string())
    }
}

/// What `t3 pair` prints once it has a credential.
#[derive(Debug)]
struct Target {
    /// The origin the pairing link points at.
    origin: String,
    /// The server's label, from its environment descriptor when one answered.
    label: String,
}

/// `t3 pair`: discovers the running server, mints a pairing credential in its T3 home and
/// prints the pairing block.
///
/// # Errors
/// [`PairError`] when no live server answers or the credential could not be minted.
pub fn pair(args: &PairArgs) -> Result<(), PairError> {
    let ttl_ms = match &args.ttl {
        Some(raw) => crate::args::parse_ttl_ms(raw)?,
        None => PAIRING_CREDENTIAL_TTL_MS,
    };
    let target = discover(args)?;
    let printed = auth_cli::with_store(&args.t3_home, move |store| {
        let link = store
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                ttl_ms,
                args.label.clone(),
                ONE_TIME_TOKEN_SUBJECT,
                auth_cli::now_ms(),
            )
            .map_err(|source| {
                auth_cli::AuthCliError::issuance("issue the pairing credential", source)
            })?;
        format_pair_output(&target, &link)
    })
    .map_err(PairError::Cli)?;
    print!("{printed}");
    Ok(())
}

/// The target of the pairing link: `--base-url` when the caller named one, else the running
/// server's recorded origin.
fn discover(args: &PairArgs) -> Result<Target, PairError> {
    let explicit = args
        .base_url
        .as_deref()
        .map(t3_contracts::js::js_trim)
        .filter(|base_url| !base_url.is_empty());
    if let Some(base_url) = explicit {
        return Ok(Target {
            origin: auth_cli::base_origin(base_url)?,
            label: probe_label(base_url),
        });
    }
    let state_path = runtime_state_path(&args.t3_home);
    // A record whose recorded pid is dead, or whose origin no longer answers a T3 environment
    // descriptor, is not a candidate: the port may be reused by another process.
    let candidate = runtime_state::read_live_runtime_state(&state_path).map(|state| {
        let origin = state
            .dev_url
            .clone()
            .unwrap_or_else(|| state.origin.clone());
        (origin.clone(), probe_descriptor(&origin))
    });
    let Some((origin, Some(descriptor))) = candidate else {
        return Err(PairError::NoRunningServer {
            message: no_running_server(&state_path),
        });
    };
    // A dev server is paired with through its single web origin, not its backend one.
    refuse_another_protocol(&descriptor)?;
    Ok(Target {
        origin,
        label: descriptor
            .get("label")
            .and_then(Value::as_str)
            .filter(|label| !label.trim().is_empty())
            .unwrap_or("T3 Code")
            .to_owned(),
    })
}

/// The runtime record's path inside `t3_home`.
fn runtime_state_path(t3_home: &Path) -> PathBuf {
    runtime_state::runtime_state_path(&derive_server_paths(t3_home).state_dir)
}

/// The environment descriptor `base_url` answers with, if it answers with one.
fn probe_label(base_url: &str) -> String {
    probe_descriptor(base_url)
        .and_then(|descriptor| {
            descriptor
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| "T3 Code".to_owned())
}

/// The discovered environment descriptor, `probeEnvironmentDescriptor`.
fn probe_descriptor(base_url: &str) -> Option<Value> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime
        .block_on(runtime_state::probe_environment(base_url))
        .descriptor()
        .cloned()
}

/// Refuses a server whose orchestration protocol this CLI does not speak: each protocol keeps
/// auth in its own database, so a token minted here would never be accepted by it.
fn refuse_another_protocol(descriptor: &Value) -> Result<(), PairError> {
    let version = descriptor
        .get("orchestrationProtocolVersion")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    if version == ORCHESTRATION_PROTOCOL_VERSION {
        return Ok(());
    }
    let server_version = descriptor
        .get("serverVersion")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    Err(PairError::IncompatibleServer {
        message: format!(
            "The running T3 Code server ({server_version}) speaks orchestration protocol {version}, \
but this CLI speaks protocol {ORCHESTRATION_PROTOCOL_VERSION}.\n\
Pair with the matching CLI instead: `npx t3@{server_version} pair`."
        ),
    })
}

/// TS `NoRunningServerError.message`.
fn no_running_server(state_path: &Path) -> String {
    let checked = state_path.display();
    format!(
        "No running T3 Code server found.\n  checked {checked}\n\
Start one with `{SERVE_COMMAND}`, or connect this machine with T3 Connect: `{CONNECT_COMMAND}`."
    )
}

/// The pair link for `link` at the discovered origin, TS `buildPairingUrl`.
fn pairing_url(origin: &str, credential: &str) -> Result<String, auth_cli::AuthCliError> {
    auth_cli::build_pair_url(origin, credential)
}

/// TS `formatPairOutput`, without the QR block and the app link this port has no client for.
fn format_pair_output(
    target: &Target,
    link: &AuthPairingLinkRecord,
) -> Result<String, auth_cli::AuthCliError> {
    Ok(format!(
        "Pairing with {} ({}).\n\nPairing URL: {}\nToken: {}\nExpires: {}\n\n",
        target.label,
        target.origin,
        pairing_url(&target.origin, &link.credential)?,
        link.credential,
        auth_cli::iso(link.expires_at_ms),
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_pairing_block_matches_the_ts_output() {
        let target = Target {
            origin: String::from("http://127.0.0.1:3773"),
            label: String::from("dev machine"),
        };
        let link = AuthPairingLinkRecord {
            id: String::from("link-1"),
            credential: String::from("TOKEN123"),
            method: String::from("one-time-token"),
            scopes: Vec::new(),
            subject: String::from("one-time-token"),
            label: None,
            proof_key_thumbprint: None,
            created_at_ms: 0,
            expires_at_ms: 300_000,
            consumed_at_ms: None,
            revoked_at_ms: None,
        };
        assert_eq!(
            format_pair_output(&target, &link).expect("case the pairing block"),
            "Pairing with dev machine (http://127.0.0.1:3773).\n\n\
Pairing URL: http://127.0.0.1:3773/pair#token=TOKEN123\n\
Token: TOKEN123\n\
Expires: 1970-01-01T00:05:00.000Z\n\n",
            "case the whole block"
        );
    }

    #[test]
    fn another_protocol_is_refused_before_a_token_is_minted() {
        let descriptor = json!({
            "environmentId": "env-1",
            "label": "old server",
            "serverVersion": "1.2.3",
            "orchestrationProtocolVersion": 1,
        });
        let error = refuse_another_protocol(&descriptor).expect_err("case the other protocol");
        assert!(
            error
                .to_string()
                .contains("speaks orchestration protocol 1"),
            "case the wording, got {error}"
        );
        let current = json!({ "orchestrationProtocolVersion": ORCHESTRATION_PROTOCOL_VERSION });
        assert!(
            refuse_another_protocol(&current).is_ok(),
            "case the protocol this CLI speaks"
        );
    }

    #[test]
    fn a_home_without_a_record_reports_every_path_it_checked() {
        let home = std::env::temp_dir().join("t3-pair-without-a-record");
        let state_path = runtime_state_path(&home);
        let message = no_running_server(&state_path);
        assert!(
            message.starts_with("No running T3 Code server found.\n"),
            "case the headline, got {message}"
        );
        assert!(
            message.contains(&format!("  checked {}", state_path.display())),
            "case the checked path, got {message}"
        );
        assert!(
            message.ends_with(&format!("`{CONNECT_COMMAND}`.")),
            "case the commands it suggests, got {message}"
        );
    }

    #[test]
    fn discovery_without_a_server_never_mints_a_token() {
        let home = std::env::temp_dir().join("t3-pair-discovery-without-a-server");
        let _ = std::fs::remove_file(runtime_state_path(&home));
        let args = PairArgs {
            t3_home: home.clone(),
            base_url: None,
            ttl: None,
            label: None,
        };
        let error = discover(&args).expect_err("case no running server");
        assert!(
            matches!(error, PairError::NoRunningServer { .. }),
            "case the error, got {error}"
        );
    }
}
