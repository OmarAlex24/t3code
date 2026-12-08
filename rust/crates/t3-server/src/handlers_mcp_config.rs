//! `mcpGateway.servers` and `mcpGateway.serverIcons`: TS `McpSignIn.gatewayServers` and
//! `McpSignIn.serverIcons` for a server that holds no OAuth or icon service.
//!
//! Both read the saved `mcpServers` settings and answer only a server's name, its command line or
//! URL, and why the gateway can't reach it. No environment variable, header, OAuth client secret
//! or token is ever part of an answer, so there is nothing to redact. Servers are added, changed
//! and removed through `server.updateSettings`.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;
use t3_contracts::server::default_server_settings;

use crate::handlers_settings::SettingsError;

/// `mcpGateway.servers`.
pub const MCP_GATEWAY_SERVERS: &str = "mcpGateway.servers";
/// `mcpGateway.serverIcons`.
pub const MCP_GATEWAY_SERVER_ICONS: &str = "mcpGateway.serverIcons";

const MCP_SERVER_NAME_MAX_CHARS: usize = 48;
const RESERVED_MCP_SERVER_NAMES: [&str; 2] = ["t3-code", "t3-code-direct"];

/// Registers both gateway reads.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let servers_ctx = Arc::clone(ctx);
    let icons_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            MCP_GATEWAY_SERVERS,
            move |_context, _payload: Map<String, Value>| {
                let ctx = Arc::clone(&servers_ctx);
                async move {
                    let settings = read_settings(ctx).await?;
                    Ok::<Value, SettingsError>(gateway_servers(&settings))
                }
            },
        )
        .typed_unary(
            MCP_GATEWAY_SERVER_ICONS,
            move |_context, _payload: Map<String, Value>| {
                let ctx = Arc::clone(&icons_ctx);
                async move {
                    // A failed read is reported, as TS does, rather than answered as no icons.
                    read_settings(ctx).await?;
                    Ok::<Value, SettingsError>(json!({ "icons": {} }))
                }
            },
        )
}

fn read_gateway_settings(ctx: &ServerContext) -> Result<Map<String, Value>, SettingsError> {
    let path = ctx.paths.state_dir.join("settings.json");
    let defaults = default_server_settings().map_err(|cause| SettingsError::SettingsIo {
        path: path.clone(),
        operation: "read-file",
        cause: std::io::Error::new(std::io::ErrorKind::InvalidData, cause.to_string()),
    })?;
    let Value::Object(mut settings) = defaults else {
        return Err(SettingsError::SettingsIo {
            path: path.clone(),
            operation: "read-file",
            cause: std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the settings value is not an object",
            ),
        });
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            // As in TS, malformed JSON falls back to defaults; an I/O failure does not.
            if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&text) {
                settings.extend(saved);
            }
            Ok(settings)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(settings),
        Err(cause) => Err(SettingsError::SettingsIo {
            path,
            operation: "read-file",
            cause,
        }),
    }
}

pub(crate) async fn read_settings(
    ctx: Arc<ServerContext>,
) -> Result<Map<String, Value>, SettingsError> {
    tokio::task::spawn_blocking(move || read_gateway_settings(&ctx))
        .await
        .map_err(|error| SettingsError::SettingsIo {
            path: "settings.json".into(),
            operation: "read-file",
            cause: std::io::Error::other(error.to_string()),
        })?
}

/// One saved server: its name, whether it is switched on, and its transport.
struct SavedServer<'a> {
    name: &'a str,
    enabled: bool,
    transport: &'a Map<String, Value>,
}

/// TS `McpGatewayServers`: every saved server, sorted by name, switched off ones included.
fn gateway_servers(settings: &Map<String, Value>) -> Value {
    let enabled = settings
        .get("mcpGatewayEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut saved: Vec<SavedServer<'_>> = settings
        .get("mcpServers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(name, _)| is_mcp_server_name(name))
        .filter_map(|(name, config)| {
            let config = config.as_object()?;
            Some(SavedServer {
                name,
                enabled: config
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                transport: config.get("transport")?.as_object()?,
            })
        })
        .collect();
    saved.sort_by(|left, right| left.name.cmp(right.name));
    let servers: Vec<Value> = saved
        .iter()
        .map(|server| {
            let mut entry = json!({
                "name": server.name,
                "summary": transport_summary(server.transport),
                "signIn": "no-sign-in",
            });
            if let (Some(reason), Value::Object(object)) =
                (unavailable_reason(enabled, server), &mut entry)
            {
                object.insert("unavailable".to_owned(), Value::from(reason));
            }
            entry
        })
        .collect();
    json!({ "enabled": enabled, "servers": servers })
}

/// TS `McpServerName`: lowercase letters, digits, `-` and `_`, starting with a letter.
fn is_mcp_server_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && name.len() <= MCP_SERVER_NAME_MAX_CHARS
        && !RESERVED_MCP_SERVER_NAMES.contains(&name)
}

/// TS `mcpServerTransportSummary`: the command line or the URL, never a variable or header.
fn transport_summary(transport: &Map<String, Value>) -> String {
    let text = |key: &str| transport.get(key).and_then(Value::as_str).unwrap_or("");
    if transport.get("type").and_then(Value::as_str) == Some("stdio") {
        let args = transport
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        std::iter::once(text("command"))
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        text("url").to_owned()
    }
}

/// TS `unavailableReason`.
fn unavailable_reason(gateway_enabled: bool, server: &SavedServer<'_>) -> Option<&'static str> {
    if server.transport.get("type").and_then(Value::as_str) != Some("http") {
        return Some("runs-locally");
    }
    if !server.enabled {
        return Some("turned-off");
    }
    let url = server.transport.get("url").and_then(Value::as_str);
    if !url.is_some_and(is_credential_destination) {
        return Some("insecure-address");
    }
    (!gateway_enabled).then_some("labs-off")
}

/// TS `parseCredentialDestination`: HTTPS anywhere, plain HTTP only to this machine, and never a
/// URL carrying userinfo.
fn is_credential_destination(text: &str) -> bool {
    let Ok(url) = url::Url::parse(text) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => url.host().is_some_and(|host| match host {
            url::Host::Domain(domain) => domain == "localhost" || domain.ends_with(".localhost"),
            url::Host::Ipv4(address) => address.octets()[0] == 127,
            url::Host::Ipv6(address) => address.is_loopback(),
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_destinations_follow_the_ts_rule() {
        for (url, expected) in [
            ("https://mcp.example.com/mcp", true),
            ("http://127.0.0.1:3000/mcp", true),
            ("http://localhost:3000/mcp", true),
            ("http://[::1]:3000/mcp", true),
            ("http://mcp.example.com/mcp", false),
            ("https://user:pass@mcp.example.com/mcp", false),
            ("ftp://mcp.example.com", false),
            ("not a url", false),
        ] {
            assert_eq!(is_credential_destination(url), expected, "case {url}");
        }
    }

    #[test]
    fn reserved_and_malformed_names_are_skipped() {
        assert!(is_mcp_server_name("github"));
        assert!(!is_mcp_server_name("t3-code"));
        assert!(!is_mcp_server_name("GitHub"));
        assert!(!is_mcp_server_name("1server"));
        assert!(!is_mcp_server_name(&"a".repeat(49)));
    }
}
