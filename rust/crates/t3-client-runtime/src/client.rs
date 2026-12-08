//! `T3Client`: the typed RPC surface a native client uses, one method per server RPC.

use serde_json::{Value, json};
use t3_contracts::orchestration_v2::OrchestrationV2ThreadProjection;
use t3_contracts::server::ServerConfig;

use crate::auth::{AccessToken, ServerEndpoint, exchange_bootstrap_token};
use crate::error::ClientError;
use crate::rpc::{ConnectionState, RpcConnection, RpcStream};
use crate::wire::{
    ArchivedShellSnapshot, DispatchReceipt, KeybindingsSnapshot, McpGateway, ServerSettings,
    ShellStreamItem, SubscribeShellOptions, TerminalOpenInput, TerminalSnapshot,
    TerminalStreamEvent, VcsPullResult, VcsRefList, VcsStatusSummary,
};

fn decode<T: serde::de::DeserializeOwned>(what: &str, value: Value) -> Result<T, ClientError> {
    serde_json::from_value(value).map_err(|error| ClientError::decode(what, error))
}

/// A connected client of one T3 Code server.
#[derive(Clone)]
pub struct T3Client {
    endpoint: ServerEndpoint,
    connection: RpcConnection,
}

impl T3Client {
    /// Exchanges a desktop bootstrap credential, then opens the RPC socket with the bearer.
    pub async fn connect_with_bootstrap(
        endpoint: ServerEndpoint,
        bootstrap_token: &str,
    ) -> Result<Self, ClientError> {
        let token = exchange_bootstrap_token(&endpoint, bootstrap_token).await?;
        Self::connect(endpoint, &token).await
    }

    /// Opens the RPC socket with an access token the caller already holds.
    pub async fn connect(
        endpoint: ServerEndpoint,
        token: &AccessToken,
    ) -> Result<Self, ClientError> {
        let connection = RpcConnection::connect(&endpoint, token).await?;
        Ok(Self {
            endpoint,
            connection,
        })
    }

    /// A client over an already open connection.
    #[cfg(test)]
    pub(crate) fn from_connection(endpoint: ServerEndpoint, connection: RpcConnection) -> Self {
        Self {
            endpoint,
            connection,
        }
    }

    /// The server this client talks to.
    #[must_use]
    pub fn endpoint(&self) -> &ServerEndpoint {
        &self.endpoint
    }

    /// Watches the socket.
    #[must_use]
    pub fn connection_state(&self) -> tokio::sync::watch::Receiver<ConnectionState> {
        self.connection.state()
    }

    /// The raw connection, for methods this client has no typed wrapper for yet.
    #[must_use]
    pub fn connection(&self) -> &RpcConnection {
        &self.connection
    }

    /// `server.getConfig`.
    pub async fn get_config(&self) -> Result<ServerConfig, ClientError> {
        let value = self.connection.call("server.getConfig", json!({})).await?;
        decode("server config", value)
    }

    /// `server.getSettings`.
    pub async fn get_settings(&self) -> Result<ServerSettings, ClientError> {
        let value = self
            .connection
            .call("server.getSettings", json!({}))
            .await?;
        decode("server settings", value)
    }

    /// `server.updateSettings` with `patch` (see [`crate::settings::SettingsDraft::patch`]);
    /// answers the settings the server stored.
    pub async fn update_settings(
        &self,
        patch: serde_json::Map<String, Value>,
    ) -> Result<ServerSettings, ClientError> {
        let value = self
            .connection
            .call("server.updateSettings", json!({ "patch": patch }))
            .await?;
        decode("server settings", value)
    }

    /// `server.refreshProviders`: the provider snapshots, checked again.
    pub async fn refresh_providers(&self) -> Result<Vec<Value>, ClientError> {
        let value = self
            .connection
            .call("server.refreshProviders", json!({}))
            .await?;
        match value.get("providers") {
            Some(Value::Array(providers)) => Ok(providers.clone()),
            _ => Err(ClientError::decode("providers", "missing providers")),
        }
    }

    /// `orchestration.subscribeShell`: the snapshot (or replay), then live deltas.
    pub fn subscribe_shell(
        &self,
        options: &SubscribeShellOptions,
    ) -> Result<ShellSubscription, ClientError> {
        let payload =
            serde_json::to_value(options).map_err(|error| ClientError::decode("options", error))?;
        Ok(ShellSubscription(
            self.connection
                .stream("orchestration.subscribeShell", payload)?,
        ))
    }

    /// `orchestration.getArchivedShellSnapshot`.
    pub async fn get_archived_shell_snapshot(&self) -> Result<ArchivedShellSnapshot, ClientError> {
        let value = self
            .connection
            .call("orchestration.getArchivedShellSnapshot", json!({}))
            .await?;
        decode("archived shell snapshot", value)
    }

    /// `orchestration.getThreadProjection`.
    pub async fn get_thread_projection(
        &self,
        thread_id: &str,
    ) -> Result<OrchestrationV2ThreadProjection, ClientError> {
        let value = self
            .connection
            .call(
                "orchestration.getThreadProjection",
                json!({ "threadId": thread_id }),
            )
            .await?;
        decode("thread projection", value)
    }

    /// `orchestration.dispatchCommand` (see [`crate::commands`] for builders).
    pub async fn dispatch_command(&self, command: Value) -> Result<DispatchReceipt, ClientError> {
        let value = self
            .connection
            .call("orchestration.dispatchCommand", command)
            .await?;
        decode("dispatch receipt", value)
    }

    /// `projects.mutate`; answers the project for `project.create` / `project.update`.
    pub async fn mutate_project(&self, mutation: Value) -> Result<Value, ClientError> {
        self.connection.call("projects.mutate", mutation).await
    }

    /// `terminal.open`.
    pub async fn terminal_open(
        &self,
        input: &TerminalOpenInput,
    ) -> Result<TerminalSnapshot, ClientError> {
        let payload =
            serde_json::to_value(input).map_err(|error| ClientError::decode("input", error))?;
        let value = self.connection.call("terminal.open", payload).await?;
        decode("terminal snapshot", value)
    }

    /// `terminal.observe`: the session snapshot, then its events.
    pub fn terminal_observe(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> Result<TerminalSubscription, ClientError> {
        Ok(TerminalSubscription(self.connection.stream(
            "terminal.observe",
            json!({ "threadId": thread_id, "terminalId": terminal_id }),
        )?))
    }

    /// `terminal.write`.
    pub async fn terminal_write(
        &self,
        thread_id: &str,
        terminal_id: &str,
        data: &str,
    ) -> Result<(), ClientError> {
        self.connection
            .call(
                "terminal.write",
                json!({ "threadId": thread_id, "terminalId": terminal_id, "data": data }),
            )
            .await
            .map(drop)
    }

    /// `terminal.resize`.
    pub async fn terminal_resize(
        &self,
        thread_id: &str,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), ClientError> {
        self.connection
            .call(
                "terminal.resize",
                json!({ "threadId": thread_id, "terminalId": terminal_id, "cols": cols, "rows": rows }),
            )
            .await
            .map(drop)
    }

    /// `terminal.clear`: empties the session's scrollback.
    pub async fn terminal_clear(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> Result<(), ClientError> {
        self.connection
            .call(
                "terminal.clear",
                json!({ "threadId": thread_id, "terminalId": terminal_id }),
            )
            .await
            .map(drop)
    }

    /// `terminal.close`.
    pub async fn terminal_close(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> Result<(), ClientError> {
        self.connection
            .call(
                "terminal.close",
                json!({ "threadId": thread_id, "terminalId": terminal_id }),
            )
            .await
            .map(drop)
    }

    /// `vcs.refreshStatus`.
    pub async fn vcs_refresh_status(&self, cwd: &str) -> Result<VcsStatusSummary, ClientError> {
        let value = self
            .connection
            .call("vcs.refreshStatus", json!({ "cwd": cwd }))
            .await?;
        decode("vcs status", value)
    }

    /// `vcs.listRefs`: the first page of local and remote branches.
    pub async fn vcs_list_refs(&self, cwd: &str) -> Result<VcsRefList, ClientError> {
        let value = self
            .connection
            .call("vcs.listRefs", json!({ "cwd": cwd, "limit": 100 }))
            .await?;
        decode("vcs refs", value)
    }

    /// `vcs.switchRef`: checks out `ref_name`.
    pub async fn vcs_switch_ref(&self, cwd: &str, ref_name: &str) -> Result<(), ClientError> {
        self.connection
            .call("vcs.switchRef", json!({ "cwd": cwd, "refName": ref_name }))
            .await
            .map(drop)
    }

    /// `vcs.pull`: pulls the current branch from its upstream.
    pub async fn vcs_pull(&self, cwd: &str) -> Result<VcsPullResult, ClientError> {
        let value = self
            .connection
            .call("vcs.pull", json!({ "cwd": cwd }))
            .await?;
        decode("vcs pull", value)
    }

    /// `vcs.init`: makes `cwd` a Git repository.
    pub async fn vcs_init(&self, cwd: &str) -> Result<(), ClientError> {
        self.connection
            .call("vcs.init", json!({ "cwd": cwd }))
            .await
            .map(drop)
    }

    /// `mcpGateway.servers`.
    pub async fn mcp_gateway_servers(&self) -> Result<McpGateway, ClientError> {
        let value = self
            .connection
            .call("mcpGateway.servers", json!({}))
            .await?;
        decode("mcp gateway servers", value)
    }

    /// Turns the MCP server `name` on or off. `server.updateSettings` replaces an `mcpServers`
    /// entry whole, so the patch carries the saved entry (`server.getSettings`, its secrets
    /// redacted, which the server restores on save) with only `enabled` changed.
    pub async fn set_mcp_server_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<ServerSettings, ClientError> {
        let settings = self
            .connection
            .call("server.getSettings", json!({}))
            .await?;
        let Some(mut entry) = settings
            .get("mcpServers")
            .and_then(|servers| servers.get(name))
            .filter(|entry| entry.is_object())
            .cloned()
        else {
            return Err(ClientError::decode(
                "server settings",
                format!("no MCP server named {name} is saved"),
            ));
        };
        entry["enabled"] = Value::Bool(enabled);
        let mut servers = serde_json::Map::new();
        servers.insert(name.to_owned(), entry);
        let mut patch = serde_json::Map::new();
        patch.insert("mcpServers".into(), Value::Object(servers));
        self.update_settings(patch).await
    }

    /// `server.upsertKeybinding`: binds `command` to `key` (`mod+shift+g`) under `when`, dropping
    /// the user's `replace` rule (`(key, when)` of the same command) in the same write.
    pub async fn upsert_keybinding(
        &self,
        key: &str,
        command: &str,
        when: Option<&str>,
        replace: Option<(&str, Option<&str>)>,
    ) -> Result<KeybindingsSnapshot, ClientError> {
        let mut payload = rule(key, command, when);
        if let Some((old_key, old_when)) = replace {
            payload["replace"] = rule(old_key, command, old_when);
        }
        let value = self
            .connection
            .call("server.upsertKeybinding", payload)
            .await?;
        decode("keybindings", value)
    }

    /// `server.removeKeybinding`: drops the user's `key` rule for `command` under `when` (the
    /// server matches a rule by all three).
    pub async fn remove_keybinding(
        &self,
        key: &str,
        command: &str,
        when: Option<&str>,
    ) -> Result<KeybindingsSnapshot, ClientError> {
        let value = self
            .connection
            .call("server.removeKeybinding", rule(key, command, when))
            .await?;
        decode("keybindings", value)
    }
}

/// A keybinding rule as `server.upsertKeybinding` and `server.removeKeybinding` take it.
fn rule(key: &str, command: &str, when: Option<&str>) -> Value {
    let mut rule = json!({ "key": key, "command": command });
    if let Some(when) = when {
        rule["when"] = Value::from(when);
    }
    rule
}

/// An open `orchestration.subscribeShell` stream.
pub struct ShellSubscription(RpcStream);

impl ShellSubscription {
    /// The next decoded item, or `None` once the server ended the stream.
    pub async fn next(&mut self) -> Option<Result<ShellStreamItem, ClientError>> {
        let value = self.0.next().await?;
        Some(value.and_then(|value| ShellStreamItem::decode(&value)))
    }
}

/// An open `terminal.observe` stream.
pub struct TerminalSubscription(RpcStream);

impl TerminalSubscription {
    /// The next decoded event, or `None` once the server ended the stream.
    pub async fn next(&mut self) -> Option<Result<TerminalStreamEvent, ClientError>> {
        let value = self.0.next().await?;
        Some(value.and_then(|value| TerminalStreamEvent::decode(&value)))
    }
}
