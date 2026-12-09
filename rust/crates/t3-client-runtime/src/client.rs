//! `T3Client`: the typed RPC surface a native client uses, one method per server RPC.

use std::time::Duration;

use serde_json::{Value, json};
use t3_contracts::environment::{
    ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION_TEXT,
};
use t3_contracts::orchestration_v2::OrchestrationV2ThreadDetailSnapshot;
use t3_contracts::server::ServerConfig;

use crate::auth::{
    AccessToken, ServerEndpoint, exchange_bootstrap_token, http_get_with_headers, http_post_bytes,
};
use crate::commands::ChatImageAttachmentRef;
use crate::error::ClientError;
use crate::rpc::{ConnectionState, RpcConnection, RpcStream};
use crate::wire::{
    ArchivedShellSnapshot, DispatchReceipt, KeybindingsSnapshot, McpGateway, ServerSettings,
    ShellStreamItem, SubscribeShellOptions, TerminalOpenInput, TerminalSnapshot,
    TerminalStreamEvent, ThreadHistoryPage, VcsPullResult, VcsRefList, VcsStatusSummary,
};

/// How long a thread snapshot or history page may take (the web client's 6 s).
const THREAD_READ_TIMEOUT: Duration = Duration::from_secs(6);
/// The most a thread snapshot or history page may carry: the socket's message cap.
const THREAD_READ_MAX_BYTES: usize = 64 * 1024 * 1024;
/// How long one image upload may take: 10 MB over a slow remote link.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// `attachments.createUploadUrl`'s answer.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadUrl {
    attachment_id: String,
    relative_url: String,
}

fn decode<T: serde::de::DeserializeOwned>(what: &str, value: Value) -> Result<T, ClientError> {
    serde_json::from_value(value).map_err(|error| ClientError::decode(what, error))
}

/// A connected client of one T3 Code server.
#[derive(Clone)]
pub struct T3Client {
    endpoint: ServerEndpoint,
    token: AccessToken,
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
            token: token.clone(),
            connection,
        })
    }

    /// A client over an already open connection, whose HTTP reads carry the bearer `test-token`.
    #[cfg(test)]
    pub(crate) fn from_connection(endpoint: ServerEndpoint, connection: RpcConnection) -> Self {
        Self {
            endpoint,
            token: AccessToken {
                token: "test-token".into(),
                expires_in: None,
                scope: String::new(),
            },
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
        self.update_settings_with(patch, None).await
    }

    /// `server.updateSettings` with `patch` and, when given, the `providerInstanceMutation`
    /// that creates, upserts or removes one provider instance (see
    /// [`crate::provider_settings::upsert`]).
    pub async fn update_settings_with(
        &self,
        patch: serde_json::Map<String, Value>,
        provider_instance: Option<Value>,
    ) -> Result<ServerSettings, ClientError> {
        let mut input = json!({ "patch": patch });
        if let Some(mutation) = provider_instance {
            input["providerInstanceMutation"] = mutation;
        }
        let value = self.connection.call("server.updateSettings", input).await?;
        decode("server settings", value)
    }

    /// `server.updateProvider`: updates one provider instance's CLI to its latest version.
    pub async fn update_provider(
        &self,
        driver: &str,
        instance_id: &str,
    ) -> Result<(), ClientError> {
        self.connection
            .call(
                "server.updateProvider",
                json!({ "provider": driver, "instanceId": instance_id }),
            )
            .await?;
        Ok(())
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

    /// `GET /api/orchestration/threads/:threadId/bounded`: the latest window of a thread's
    /// history, with the cursor its earlier rows continue from. The socket's
    /// `orchestration.getThreadProjection` answers the same window without the cursor.
    pub async fn get_thread_snapshot(
        &self,
        thread_id: &str,
    ) -> Result<OrchestrationV2ThreadDetailSnapshot, ClientError> {
        let path = thread_read_path(&self.endpoint, thread_id, "bounded", None)?;
        self.orchestration_get("thread snapshot", &path).await
    }

    /// `GET /api/orchestration/threads/:threadId/history?cursor=`: the rows before `cursor`.
    pub async fn get_thread_history_page(
        &self,
        thread_id: &str,
        cursor: &str,
    ) -> Result<ThreadHistoryPage, ClientError> {
        let path = thread_read_path(&self.endpoint, thread_id, "history", Some(cursor))?;
        self.orchestration_get("thread history page", &path).await
    }

    /// An authorized orchestration HTTP read; a refusal fails with the server's reason.
    async fn orchestration_get<T: serde::de::DeserializeOwned>(
        &self,
        what: &str,
        path: &str,
    ) -> Result<T, ClientError> {
        let bearer = format!("Bearer {}", self.token.token);
        let headers = [
            ("authorization", bearer.as_str()),
            (
                ORCHESTRATION_PROTOCOL_HEADER,
                ORCHESTRATION_PROTOCOL_VERSION_TEXT,
            ),
        ];
        let answer = http_get_with_headers(
            &self.endpoint,
            path,
            &headers,
            THREAD_READ_TIMEOUT,
            THREAD_READ_MAX_BYTES,
        )
        .await?;
        if answer.status != 200 {
            let reason = serde_json::from_str::<Value>(&answer.body)
                .ok()
                .and_then(|body| body.get("reason")?.as_str().map(str::to_owned))
                .map_or_else(String::new, |reason| format!(" ({reason})"));
            return Err(ClientError::Http(format!(
                "{what} answered {}{reason}",
                answer.status
            )));
        }
        serde_json::from_str(&answer.body).map_err(|error| ClientError::decode(what, error))
    }

    /// `orchestration.dispatchCommand` (see [`crate::commands`] for builders).
    pub async fn dispatch_command(&self, command: Value) -> Result<DispatchReceipt, ClientError> {
        let value = self
            .connection
            .call("orchestration.dispatchCommand", command)
            .await?;
        decode("dispatch receipt", value)
    }

    /// Uploads an image for a message to carry: `attachments.createUploadUrl` signs a one-time
    /// URL for exactly `bytes.len()` bytes, then one `POST` stores them (the server answers 204).
    pub async fn upload_image_attachment(
        &self,
        name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<ChatImageAttachmentRef, ClientError> {
        let value = self
            .connection
            .call(
                "attachments.createUploadUrl",
                json!({
                    "type": "image",
                    "name": name,
                    "mimeType": mime_type,
                    "sizeBytes": bytes.len(),
                }),
            )
            .await?;
        let upload: UploadUrl = decode("attachment upload url", value)?;
        if !upload.relative_url.starts_with("/api/attachments/upload/") {
            return Err(ClientError::Http(
                "the server signed an unexpected upload URL".into(),
            ));
        }
        http_post_bytes(
            &self.endpoint,
            &upload.relative_url,
            mime_type,
            bytes.to_vec(),
            UPLOAD_TIMEOUT,
        )
        .await?;
        Ok(ChatImageAttachmentRef {
            id: upload.attachment_id,
            name: name.to_owned(),
            mime_type: mime_type.to_owned(),
            size_bytes: bytes.len(),
        })
    }

    /// `projects.mutate`; answers the project for `project.create` / `project.update`.
    pub async fn mutate_project(&self, mutation: Value) -> Result<Value, ClientError> {
        self.connection.call("projects.mutate", mutation).await
    }

    /// `projects.searchEntries`: up to `limit` files and folders under `cwd` whose paths match
    /// `query` (an empty query lists the top of the tree).
    pub async fn search_project_entries(
        &self,
        cwd: &str,
        query: &str,
        limit: u32,
    ) -> Result<ProjectEntries, ClientError> {
        let value = self
            .connection
            .call(
                "projects.searchEntries",
                search_entries_payload(cwd, query, limit),
            )
            .await?;
        decode("project entries", value)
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

    /// `shell.openInEditor`: opens `cwd` in `editor` (an `EditorId`, such as `zed`) on the
    /// server's machine.
    pub async fn open_in_editor(&self, cwd: &str, editor: &str) -> Result<(), ClientError> {
        self.open_in_editor_at(cwd, editor, None).await
    }

    /// `shell.openInEditor` at a file's `(line, column)` (`EditorPosition`), as a file chip opens.
    pub async fn open_in_editor_at(
        &self,
        cwd: &str,
        editor: &str,
        position: Option<(u32, Option<u32>)>,
    ) -> Result<(), ClientError> {
        let mut input = json!({ "cwd": cwd, "editor": editor });
        if let Some((line, column)) = position {
            input["position"] = json!({ "line": line, "column": column });
        }
        self.connection
            .call("shell.openInEditor", input)
            .await
            .map(drop)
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

/// Whether a project entry is a file or a folder (`ProjectEntryKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectEntryKind {
    /// A file.
    File,
    /// A folder.
    Directory,
}

/// One file or folder `projects.searchEntries` found (`ProjectEntry`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ProjectEntry {
    /// Its path relative to the searched folder, `/`-separated, spaces kept.
    pub path: String,
    /// File or folder.
    pub kind: ProjectEntryKind,
    /// Whether the checkout's ignore rules cover it.
    #[serde(default)]
    pub ignored: bool,
}

/// The `projects.searchEntries` answer (`ProjectSearchEntriesResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ProjectEntries {
    /// The matches, best first.
    pub entries: Vec<ProjectEntry>,
    /// Whether more matched than `limit`.
    pub truncated: bool,
}

/// The longest query `projects.searchEntries` takes, in UTF-16 units (`isMaxLength(256)`).
const SEARCH_QUERY_MAX_UTF16: usize = 256;
/// The most entries one search answers (`PROJECT_SEARCH_ENTRIES_MAX_LIMIT`).
const SEARCH_ENTRIES_MAX_LIMIT: u32 = 200;

/// The `projects.searchEntries` input: the query trimmed and cut to what the schema accepts,
/// so a long pasted path still searches instead of failing validation.
fn search_entries_payload(cwd: &str, query: &str, limit: u32) -> Value {
    let mut units = 0;
    let query: String = query
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= SEARCH_QUERY_MAX_UTF16
        })
        .collect();
    json!({
        "cwd": cwd.trim(),
        "query": query.trim_end(),
        "limit": limit.clamp(1, SEARCH_ENTRIES_MAX_LIMIT),
    })
}

/// `/api/orchestration/threads/:threadId/<leaf>`, with the cursor query when there is one.
fn thread_read_path(
    endpoint: &ServerEndpoint,
    thread_id: &str,
    leaf: &str,
    cursor: Option<&str>,
) -> Result<String, ClientError> {
    let mut url = url::Url::parse(endpoint.origin())
        .map_err(|error| ClientError::InvalidUrl(error.to_string()))?;
    url.path_segments_mut()
        .map_err(|()| ClientError::InvalidUrl("the origin takes no path".into()))?
        .clear()
        .extend(["api", "orchestration", "threads", thread_id, leaf]);
    if let Some(cursor) = cursor {
        url.query_pairs_mut().append_pair("cursor", cursor);
    }
    Ok(url[url::Position::BeforePath..].to_owned())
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

#[cfg(test)]
mod tests {
    use futures_util::{SinkExt as _, StreamExt as _};
    use t3_rpc::codec::{ExitEncoded, Message, decode_from_client, encode_message};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn the_search_input_is_trimmed_and_cut_to_the_schema() {
        assert_eq!(
            search_entries_payload(" /w/app ", "  src/ma  ", 80),
            json!({ "cwd": "/w/app", "query": "src/ma", "limit": 80 })
        );
        let long = format!("{}😀tail", "a".repeat(255));
        let payload = search_entries_payload("/w", &long, 999);
        assert_eq!(
            payload["query"],
            json!("a".repeat(255)),
            "no half surrogate"
        );
        assert_eq!(payload["limit"], json!(SEARCH_ENTRIES_MAX_LIMIT));
    }

    #[tokio::test]
    async fn search_project_entries_round_trips_the_wire() {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let server = tokio::spawn(async move {
            let mut socket = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
            loop {
                let frame = socket.next().await.expect("a frame").expect("readable");
                let Ok(text) = frame.into_text() else {
                    continue;
                };
                let messages = decode_from_client(&text).expect("client frame");
                let Some(Message::Request {
                    id, tag, payload, ..
                }) = messages.into_iter().next()
                else {
                    continue;
                };
                assert_eq!(tag, "projects.searchEntries");
                assert_eq!(
                    payload,
                    json!({ "cwd": "/w/app", "query": "comp", "limit": 80 })
                );
                let exit = Message::Exit {
                    request_id: id,
                    exit: ExitEncoded::Success {
                        value: json!({
                            "entries": [
                                { "path": "src/components", "kind": "directory" },
                                { "path": "src/components/Composer view.tsx", "kind": "file" },
                                { "path": "dist/composer.js", "kind": "file", "ignored": true },
                            ],
                            "truncated": true,
                        }),
                    },
                };
                let frame = encode_message(&exit).expect("encodes");
                socket.send(frame.into()).await.expect("sent");
                return socket;
            }
        });
        let socket = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let client = T3Client::from_connection(
            ServerEndpoint::parse("http://127.0.0.1:1").expect("endpoint"),
            RpcConnection::from_socket(socket),
        );
        let found = client
            .search_project_entries("/w/app", " comp ", 80)
            .await
            .expect("entries");
        assert!(found.truncated);
        assert_eq!(
            found.entries,
            [
                ProjectEntry {
                    path: "src/components".into(),
                    kind: ProjectEntryKind::Directory,
                    ignored: false,
                },
                ProjectEntry {
                    path: "src/components/Composer view.tsx".into(),
                    kind: ProjectEntryKind::File,
                    ignored: false,
                },
                ProjectEntry {
                    path: "dist/composer.js".into(),
                    kind: ProjectEntryKind::File,
                    ignored: true,
                },
            ]
        );
        drop(server.await.expect("the fake server answered"));
    }

    #[tokio::test]
    async fn open_in_editor_sends_the_launch_editor_input() {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let server = tokio::spawn(async move {
            let mut socket = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
            let mut asked = Vec::new();
            while asked.len() < 2 {
                let frame = socket.next().await.expect("a frame").expect("readable");
                let Ok(text) = frame.into_text() else {
                    continue;
                };
                let messages = decode_from_client(&text).expect("client frame");
                let Some(Message::Request {
                    id, tag, payload, ..
                }) = messages.into_iter().next()
                else {
                    continue;
                };
                asked.push((tag, payload.clone()));
                let exit = Message::Exit {
                    request_id: id,
                    exit: if payload["editor"] == "zed" {
                        ExitEncoded::Success { value: Value::Null }
                    } else {
                        ExitEncoded::Failure {
                            cause: vec![t3_rpc::codec::CauseEncoded::Fail {
                                error: json!({ "_tag": "ExternalLauncherError",
                                    "message": "Editor 'cursor' is not available" }),
                            }],
                        }
                    },
                };
                let frame = encode_message(&exit).expect("encodes");
                socket.send(frame.into()).await.expect("sent");
            }
            asked
        });
        let socket = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let client = T3Client::from_connection(
            ServerEndpoint::parse("http://127.0.0.1:1").expect("endpoint"),
            RpcConnection::from_socket(socket),
        );
        client
            .open_in_editor("/w/postplan", "zed")
            .await
            .expect("opened");
        assert!(
            client
                .open_in_editor("/w/postplan", "cursor")
                .await
                .is_err(),
            "a launcher failure reaches the caller"
        );
        let asked = server.await.expect("the fake server answered");
        assert_eq!(
            asked,
            [
                (
                    "shell.openInEditor".to_owned(),
                    json!({ "cwd": "/w/postplan", "editor": "zed" })
                ),
                (
                    "shell.openInEditor".to_owned(),
                    json!({ "cwd": "/w/postplan", "editor": "cursor" })
                ),
            ]
        );
    }

    /// An HTTP server answering each request with the next of `answers`; it hands back each
    /// request's lower-cased head and its body.
    async fn upload_fake(
        answers: &'static [&'static str],
    ) -> (u16, tokio::task::JoinHandle<Vec<(String, Vec<u8>)>>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let served = tokio::spawn(async move {
            let mut seen = Vec::new();
            for answer in answers {
                let (mut stream, _) = listener.accept().await.expect("a client");
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).await.expect("the head");
                    request.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|value| value.trim().parse().ok())
                    .expect("a content length");
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.expect("the body");
                seen.push((head, body));
                stream.write_all(answer.as_bytes()).await.expect("answered");
            }
            seen
        });
        (port, served)
    }

    #[tokio::test]
    async fn an_image_upload_signs_a_url_then_posts_exactly_its_bytes() {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot-really-pixels";
        let (port, http) = upload_fake(&[
            "HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n",
            "HTTP/1.1 400 Bad Request\r\ncontent-length: 42\r\nconnection: close\r\n\r\nContent-Length must match the upload size.",
        ])
        .await;
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let rpc = tokio::spawn(async move {
            let mut socket = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
            let mut asked = Vec::new();
            while asked.len() < 2 {
                let frame = socket.next().await.expect("a frame").expect("readable");
                let Ok(text) = frame.into_text() else {
                    continue;
                };
                let Some(Message::Request {
                    id, tag, payload, ..
                }) = decode_from_client(&text)
                    .expect("client frame")
                    .into_iter()
                    .next()
                else {
                    continue;
                };
                assert_eq!(tag, "attachments.createUploadUrl");
                asked.push(payload);
                let exit = Message::Exit {
                    request_id: id,
                    exit: ExitEncoded::Success {
                        value: json!({
                            "attachmentId": format!("att_{}", asked.len()),
                            "relativeUrl": format!("/api/attachments/upload/tok{}", asked.len()),
                            "expiresAt": 1,
                        }),
                    },
                };
                let frame = encode_message(&exit).expect("encodes");
                socket.send(frame.into()).await.expect("sent");
            }
            (socket, asked)
        });
        let socket = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let client = T3Client::from_connection(
            ServerEndpoint::parse(&format!("http://127.0.0.1:{port}")).expect("endpoint"),
            RpcConnection::from_socket(socket),
        );

        let uploaded = client
            .upload_image_attachment("pasted-image.png", "image/png", PNG)
            .await
            .expect("uploaded");
        assert_eq!(
            uploaded,
            ChatImageAttachmentRef {
                id: "att_1".into(),
                name: "pasted-image.png".into(),
                mime_type: "image/png".into(),
                size_bytes: PNG.len(),
            }
        );
        let refused = client
            .upload_image_attachment("pasted-image.png", "image/png", PNG)
            .await
            .expect_err("a refused upload is an error, not a dropped image");
        assert!(
            refused.to_string().contains("400") && refused.to_string().contains("Content-Length"),
            "{refused}"
        );

        let (_socket, asked) = rpc.await.expect("rpc served");
        assert_eq!(
            asked[0],
            json!({ "type": "image", "name": "pasted-image.png", "mimeType": "image/png", "sizeBytes": PNG.len() })
        );
        let seen = http.await.expect("http served");
        let (head, body) = &seen[0];
        assert!(
            head.starts_with("post /api/attachments/upload/tok1 http/1.1\r\n"),
            "{head}"
        );
        assert!(head.contains("content-type: image/png\r\n"), "{head}");
        assert_eq!(body.as_slice(), PNG);
    }

    /// One HTTP request the fake server read: its request target and lower-cased headers.
    type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<(String, String)>)>>>;

    /// An HTTP server answering each request target from `routes` (status, JSON body) and
    /// recording what it read; a client over a socket nobody serves.
    async fn http_fake(routes: Vec<(String, u16, Value)>) -> (T3Client, Seen) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Seen::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).await.unwrap_or(0) == 1
                {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let mut lines = head.lines();
                let target = lines
                    .next()
                    .and_then(|line| line.split(' ').nth(1))
                    .unwrap_or_default()
                    .to_owned();
                let headers = lines
                    .filter_map(|line| line.split_once(": "))
                    .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
                    .collect();
                log.lock().unwrap().push((target.clone(), headers));
                let (status, body) = routes.iter().find(|(route, _, _)| *route == target).map_or(
                    (404, json!({ "reason": "no_route" })),
                    |(_, status, body)| (*status, body.clone()),
                );
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        let (client_io, _server_io) = tokio::io::duplex(1 << 10);
        let socket = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let client = T3Client::from_connection(
            ServerEndpoint::parse(&format!("http://127.0.0.1:{port}")).expect("endpoint"),
            RpcConnection::from_socket(socket),
        );
        (client, seen)
    }

    #[tokio::test]
    async fn thread_reads_go_over_authorized_http_and_report_the_reason_they_fail() {
        use crate::store::tests::{bounded_json, page_json};
        let (client, seen) = http_fake(vec![
            (
                "/api/orchestration/threads/t1/bounded".into(),
                200,
                bounded_json("t1", &["i5", "i6"], Some("cur-1")),
            ),
            (
                "/api/orchestration/threads/t1/history?cursor=cur%2B1%3D".into(),
                200,
                page_json("t1", &["i3", "i4"], "user_message", Some("cur-2")),
            ),
            (
                "/api/orchestration/threads/t1/history?cursor=gone".into(),
                400,
                json!({ "_tag": "EnvironmentRequestInvalidError", "reason": "invalid_history_cursor" }),
            ),
        ])
        .await;

        let snapshot = client.get_thread_snapshot("t1").await.expect("snapshot");
        assert_eq!(snapshot.snapshot_sequence.get(), 30);
        assert_eq!(snapshot.has_more_history, Some(true));
        assert_eq!(
            snapshot
                .history_cursor
                .flatten()
                .map(|cursor| cursor.to_string())
                .as_deref(),
            Some("cur-1")
        );
        assert_eq!(snapshot.projection.turn_items.len(), 2);

        let page = client
            .get_thread_history_page("t1", "cur+1=")
            .await
            .expect("page");
        let ids: Vec<&str> = page
            .items
            .iter()
            .map(|row| row.source_item_id.as_str())
            .collect();
        assert_eq!(ids, ["i3", "i4"]);
        assert_eq!(page.next_cursor.as_deref(), Some("cur-2"));

        let refused = client
            .get_thread_history_page("t1", "gone")
            .await
            .expect_err("a stale cursor is refused");
        assert_eq!(
            refused.to_string(),
            "http request failed: thread history page answered 400 (invalid_history_cursor)"
        );

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for (target, headers) in seen.iter() {
            let header = |name: &str| {
                headers
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
            };
            assert_eq!(
                header("authorization"),
                Some("Bearer test-token"),
                "{target}"
            );
            assert_eq!(header("x-t3-orchestration-protocol"), Some("2"), "{target}");
        }
    }

    #[tokio::test]
    async fn load_earlier_history_pages_on_to_a_turn_start_and_merges_each_page() {
        use crate::store::tests::{bounded_json, item_ids, page_json};
        use crate::store::{StoreHandle, ThreadHistoryPaging};
        let (client, seen) = http_fake(vec![
            (
                "/api/orchestration/threads/t1/bounded".into(),
                200,
                bounded_json("t1", &["i7", "i8"], Some("cur-1")),
            ),
            (
                // Only the agent's reply: no turn starts here, so the load goes on.
                "/api/orchestration/threads/t1/history?cursor=cur-1".into(),
                200,
                page_json("t1", &["i5", "i6"], "assistant_message", Some("cur-2")),
            ),
            (
                "/api/orchestration/threads/t1/history?cursor=cur-2".into(),
                200,
                page_json("t1", &["i3", "i4"], "user_message", Some("cur-3")),
            ),
        ])
        .await;
        let store = StoreHandle::new();
        crate::sync::load_projection(&client, &store, "t1")
            .await
            .expect("window");
        crate::sync::load_earlier_history(&client, &store, "t1").await;
        store.read(|state| {
            assert_eq!(item_ids(state, "t1"), ["i3", "i4", "i5", "i6", "i7", "i8"]);
            assert_eq!(
                state.thread_history("t1"),
                Some(&ThreadHistoryPaging {
                    cursor: Some("cur-3".into()),
                    has_more: true,
                    loading: false,
                    error: None,
                })
            );
        });
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "it stops at the page with a turn start"
        );

        crate::sync::load_earlier_history(&client, &store, "t1").await;
        let failed = store
            .read(|state| state.thread_history("t1").cloned())
            .expect("paging");
        assert!(!failed.loading);
        assert_eq!(
            failed.error.as_deref(),
            Some("http request failed: thread history page answered 404 (no_route)")
        );
        assert_eq!(
            failed.cursor.as_deref(),
            Some("cur-3"),
            "a retry loads the same page"
        );
    }
}
