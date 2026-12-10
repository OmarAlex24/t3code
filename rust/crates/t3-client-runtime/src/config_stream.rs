//! The `subscribeServerConfig` stream: the live companion to `server.getConfig`, carrying the
//! config snapshot, provider statuses, settings patches, and the usage-limit sources and
//! environment themes a client opts into. Unknown and future event types are skipped without
//! tearing the stream down.

use serde_json::{Value, json};
use t3_contracts::server::ServerConfig;

use crate::client::T3Client;
use crate::error::ClientError;
use crate::rpc::RpcStream;
use crate::store::{ClientStore, StoreHandle};
use crate::usage_limits::decode_usage_limit_sources;

/// An open `subscribeServerConfig` stream.
pub struct ServerConfigSubscription(RpcStream);

impl ServerConfigSubscription {
    /// The next raw stream item, or `None` once the server ended the stream.
    pub async fn next(&mut self) -> Option<Result<Value, ClientError>> {
        self.0.next().await
    }
}

/// Subscribes to the server config stream, asking for the usage-limit sources and environment
/// themes this client applies. An older server that rejects the opt-in flags gets the plain
/// subscription instead.
pub fn subscribe_server_config(client: &T3Client) -> Result<ServerConfigSubscription, ClientError> {
    let streamed = client.connection().stream(
        "subscribeServerConfig",
        json!({ "usageLimitSources": true, "environmentThemes": true }),
    );
    if let Ok(stream) = streamed {
        return Ok(ServerConfigSubscription(stream));
    }
    // An older server rejects the unknown payload flags; the plain subscription still serves
    // snapshots, provider statuses and settings updates.
    let stream = client
        .connection()
        .stream("subscribeServerConfig", json!({}))?;
    Ok(ServerConfigSubscription(stream))
}

/// Applies one `subscribeServerConfig` stream item to the store. Event types this client does not
/// act on yet (keybindings, environment themes, host pressure, compact snapshots, and anything
/// newer) are skipped; the stream stays live.
pub fn apply_config_event(store: &mut ClientStore, item: &Value) {
    let Some(event) = item.get("type").and_then(Value::as_str) else {
        return;
    };
    match event {
        "snapshot" => {
            if let Some(config) = item.get("config")
                && let Ok(config) = serde_json::from_value::<ServerConfig>(config.clone())
            {
                store.set_config(config);
            }
        }
        "providerStatuses" => {
            if let Some(providers) = item
                .get("payload")
                .and_then(|payload| payload.get("providers"))
                .and_then(Value::as_array)
            {
                store.set_providers(providers.clone());
            }
        }
        "settingsUpdated" => {
            let payload = item.get("payload");
            let patch = payload
                .and_then(|payload| payload.get("settings"))
                .or(payload)
                .and_then(Value::as_object);
            if let Some(patch) = patch {
                store.merge_config_settings(patch);
            }
        }
        "usageLimitSourcesUpdated" => {
            if let Some(sources) = item
                .get("payload")
                .and_then(|payload| payload.get("sources"))
            {
                store.set_usage_limit_sources(decode_usage_limit_sources(Some(sources)));
            }
        }
        _ => {}
    }
}

/// Follows the server config stream into the store until the stream ends, the connection drops,
/// or the session cancels it. A server that rejects the stream is left alone; the shell sync
/// covers the config.
pub async fn follow_server_config(client: T3Client, store: StoreHandle) {
    let Ok(mut subscription) = subscribe_server_config(&client) else {
        return;
    };
    while let Some(item) = subscription.next().await {
        match item {
            Ok(item) => store.update(|store| apply_config_event(store, &item)),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn usage_limit_sources_land_in_the_store() {
        let mut store = ClientStore::default();
        apply_config_event(
            &mut store,
            &json!({
                "version": 1,
                "type": "usageLimitSourcesUpdated",
                "payload": { "sources": [
                    { "id": "hub", "kind": "cliproxy", "label": "Hub",
                      "accounts": [{ "id": "a.json", "driver": "claudeAgent",
                          "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z",
                              "windows": [{ "id": "primary", "kind": "session",
                                  "label": "5h limit", "usedPercent": 10 }] } }] },
                    { "id": "future", "kind": "someNewKind", "label": "Future" },
                ] },
            }),
        );
        assert_eq!(
            store.usage_limit_sources().len(),
            1,
            "the unknown kind is skipped"
        );
        assert_eq!(store.usage_limit_sources()[0].id, "hub");
    }

    #[test]
    fn unknown_and_malformed_events_are_skipped_without_panics() {
        let mut store = ClientStore::default();
        apply_config_event(
            &mut store,
            &json!({ "version": 1, "type": "hostPressureUpdated", "payload": {} }),
        );
        apply_config_event(
            &mut store,
            &json!({ "version": 1, "type": "somethingNewer" }),
        );
        apply_config_event(
            &mut store,
            &json!({ "version": 1, "type": "snapshot", "config": { "broken": true } }),
        );
        apply_config_event(
            &mut store,
            &json!({ "type": "settingsUpdated", "payload": { "settings": {} } }),
        );
        apply_config_event(
            &mut store,
            &json!({ "type": "providerStatuses", "payload": { "providers": [] } }),
        );
        apply_config_event(&mut store, &json!({}));
        assert!(store.usage_limit_sources().is_empty());
    }
}
