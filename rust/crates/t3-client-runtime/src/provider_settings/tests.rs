use serde_json::{Map, Value, json};

use super::*;
use crate::wire::{ProviderSummary, ServerSettings};

/// Provider snapshots as Nightly's `server.getConfig` sends them (trimmed).
fn snapshots() -> Vec<ProviderSummary> {
    ProviderSummary::list(&[
        json!({
            "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
            "enabled": true, "installed": true, "version": "2.1.340", "status": "ready",
            "auth": { "status": "authenticated", "type": "customEndpoint" },
            "checkedAt": "2026-12-09T10:00:00.000Z", "models": [],
            "versionAdvisory": {
                "status": "behind_latest", "currentVersion": "2.1.340", "latestVersion": "2.1.341",
                "updateCommand": "npm i -g @anthropic-ai/claude-code", "canUpdate": true,
                "checkedAt": null, "message": null
            }
        }),
        json!({
            "instanceId": "antigravity", "driver": "antigravity", "displayName": "Antigravity",
            "enabled": true, "installed": true, "version": "1.5.26", "status": "ready",
            "auth": { "status": "authenticated", "type": "oauth-personal",
                      "label": "Google account", "email": "dev@example.com" },
            "setup": { "canAuthenticate": true, "canInstall": true },
            "checkedAt": "2026-12-09T10:04:30.000Z", "models": []
        }),
        json!({
            "instanceId": "codex", "driver": "codex", "displayName": "Codex",
            "enabled": false, "installed": false, "version": null, "status": "disabled",
            "auth": { "status": "unknown" }, "checkedAt": "2026-12-09T09:59:00.000Z", "models": []
        }),
    ])
}

fn instances(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else {
        panic!("an object");
    };
    map
}

#[test]
fn snapshots_decode_version_auth_setup_and_update_fields() {
    let providers = snapshots();
    let claude = &providers[0];
    assert_eq!(claude.version.as_deref(), Some("2.1.340"));
    assert_eq!(claude.auth.kind.as_deref(), Some("customEndpoint"));
    assert_eq!(
        claude.checked_at.as_deref(),
        Some("2026-12-09T10:00:00.000Z")
    );
    let advisory = claude.version_advisory.as_ref().expect("an advisory");
    assert!(advisory.can_update && advisory.status == "behind_latest");
    assert_eq!(advisory.latest_version.as_deref(), Some("2.1.341"));
    let antigravity = &providers[1];
    assert_eq!(antigravity.auth.label.as_deref(), Some("Google account"));
    assert_eq!(antigravity.auth.email.as_deref(), Some("dev@example.com"));
    assert!(
        antigravity
            .setup
            .is_some_and(|setup| setup.can_authenticate)
    );
    assert!(!providers[2].enabled && providers[2].version.is_none());
}

#[test]
fn settings_keep_provider_instances_and_usage_sources_whole() {
    let settings: ServerSettings = serde_json::from_value(json!({
        "providerInstances": {
            "codex": { "driver": "codex", "enabled": false, "config": { "binaryPath": "/opt/codex" } }
        },
        "usageLimitSources": {
            "cliproxy-hub": { "kind": "cliproxy", "url": "https://hub", "enabled": true }
        }
    }))
    .unwrap();
    assert_eq!(
        settings.provider_instances["codex"]["config"]["binaryPath"],
        "/opt/codex"
    );
    assert!(settings.usage_limit_sources.contains_key("cliproxy-hub"));
    assert!(ServerSettings::default().provider_instances.is_empty());
}

#[test]
fn rows_list_default_slots_then_extra_instances_then_unknown_drivers() {
    let saved = instances(json!({
        "antigravity": { "driver": "antigravity", "enabled": true },
        "codex_work": { "driver": "codex", "displayName": "Codex Work" },
        "future_1": { "driver": "future" },
        "pi": { "driver": "pi", "enabled": false },
    }));
    let rows = provider_rows(&saved, &snapshots());
    let ids: Vec<&str> = rows.iter().map(|row| row.instance_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "codex",
            "codex_work",
            "claudeAgent",
            "antigravity",
            "pi",
            "future_1"
        ],
        "Grok Build waits for the server to list it; a saved slot shows even when off"
    );
    assert!(rows[0].is_default && !rows[0].is_dirty && rows[0].enabled());
    assert!(!rows[1].is_default && rows[1].name() == "Codex Work");
    assert!(rows[3].is_dirty && rows[3].enabled());
    assert!(!rows[4].enabled(), "pi is saved off");
    assert_eq!(rows[5].driver, "future");
    assert!(
        !instance_enabled(&json!({ "driver": "opencode" })),
        "opencode starts off"
    );
    assert!(!instance_enabled(
        &json!({ "driver": "codex", "config": { "enabled": false } })
    ));
}

#[test]
fn status_lines_use_the_web_wording() {
    let providers = snapshots();
    let claude = provider_status(Some(&providers[0]), true);
    assert_eq!(claude.headline, "Authenticated · Custom API endpoint");
    assert_eq!(claude.key, StatusKey::Ready);
    assert_eq!(
        provider_status(Some(&providers[1]), true).headline,
        "Authenticated · Google account"
    );
    assert_eq!(
        provider_status(Some(&providers[1]), false),
        ProviderStatus {
            key: StatusKey::Disabled,
            headline: "Disabled".into(),
            detail: None
        },
        "the settings' switch wins over the snapshot"
    );
    let missing: Vec<ProviderSummary> = ProviderSummary::list(&[json!({
        "instanceId": "pi", "driver": "pi", "enabled": true, "installed": false,
        "status": "warning", "auth": { "status": "unknown" }, "models": []
    })]);
    let pi = provider_status(Some(&missing[0]), true);
    assert_eq!(pi.headline, "Not found");
    assert_eq!(pi.list_line(), "Not found · CLI not detected on PATH.");
    let none = provider_status(None, true);
    assert_eq!(none.headline, "Checking provider status");
}

#[test]
fn versions_and_updates_read_like_the_web() {
    assert_eq!(version_label(Some("2.1.340")).as_deref(), Some("v2.1.340"));
    assert_eq!(
        version_label(Some("agy_acp_server_20261201_3_rc1")).as_deref(),
        Some("2026-12-01 rc1")
    );
    assert_eq!(version_label(Some("nightly")).as_deref(), Some("nightly"));
    assert_eq!(version_label(None), None);
    let providers = snapshots();
    let advisory = update_advisory(&providers[0]).expect("an update");
    assert_eq!(advisory.detail, "Update available: install v2.1.341.");
    assert!(update_advisory(&providers[1]).is_none());
    assert_eq!(
        update_candidates(&providers),
        [("claudeAgent".to_owned(), "claudeAgent".to_owned())]
    );
    let checked = last_checked_ms(&providers).expect("checked");
    assert_eq!(checked_label(checked, checked + 20_000), "Checked just now");
    assert_eq!(
        checked_label(checked, checked + 5 * 60_000),
        "Checked 5m ago"
    );
}

#[test]
fn edits_build_the_exact_upsert_the_web_sends() {
    let default_slot = json!({ "driver": "codex" });
    assert_eq!(
        upsert("codex", with_enabled(&default_slot, false)),
        json!({
            "operation": "upsert", "instanceId": "codex",
            "instance": { "driver": "codex", "enabled": false }
        })
    );
    let named = with_display_name(&default_slot, "  Codex Work ");
    assert_eq!(
        named,
        json!({ "driver": "codex", "displayName": "Codex Work" })
    );
    assert_eq!(with_display_name(&named, "   "), default_slot);
    assert_eq!(
        with_usage_access(&default_slot, true),
        json!({ "driver": "codex", "usageAccess": "allowed" })
    );
    let binary = &CODEX_FIELDS[0];
    let pinned = with_config_value(&default_slot, binary, "/opt/codex");
    assert_eq!(
        pinned,
        json!({ "driver": "codex", "config": { "binaryPath": "/opt/codex" } })
    );
    assert_eq!(
        with_config_value(&pinned, binary, " "),
        default_slot,
        "an emptied omit field drops the key and the empty config"
    );
    let automatic = &ANTIGRAVITY_FIELDS[4];
    assert_eq!(
        with_config_value(&json!({ "driver": "antigravity" }), automatic, ""),
        json!({ "driver": "antigravity", "config": { "binaryPath": "" } }),
        "a persist field keeps its empty string"
    );
    assert_eq!(
        remove("codex"),
        json!({ "operation": "remove", "instanceId": "codex" })
    );
}

#[test]
fn turning_off_the_text_generation_provider_resets_its_model() {
    let settings = instances(json!({
        "textGenerationModelSelection": { "instanceId": "claudeAgent", "model": "claude-haiku-5-5" }
    }));
    assert!(disable_patch(&settings, "codex").is_empty());
    let patch = disable_patch(&settings, "claudeAgent");
    assert_eq!(
        patch["textGenerationModelSelection"]["instanceId"], "codex",
        "back to the default selection"
    );
    assert!(disable_patch(&Map::new(), "codex").contains_key("textGenerationModelSelection"));
}

#[test]
fn fields_follow_their_controllers_and_local_acp_shows_two() {
    let antigravity = provider_driver("antigravity").expect("known");
    let keys = |instance: Value| -> Vec<&str> {
        visible_fields(antigravity, &instance)
            .iter()
            .map(|field| field.key)
            .collect()
    };
    assert_eq!(
        keys(json!({ "driver": "antigravity" })),
        ["authMethod", "binaryPath"]
    );
    assert_eq!(
        keys(json!({ "driver": "antigravity", "config": { "authMethod": "agent-platform" } })),
        [
            "authMethod",
            "apiKey",
            "gcpProject",
            "gcpLocation",
            "binaryPath"
        ]
    );
    let acp = provider_driver("acpRegistry").expect("known");
    let local = json!({ "driver": "acpRegistry", "config": { "source": "local" } });
    let shown: Vec<&str> = visible_fields(acp, &local)
        .iter()
        .map(|field| field.key)
        .collect();
    assert_eq!(shown, ["source", "commandPath"]);
    assert!(visible_fields(provider_driver("cursor").expect("known"), &json!({})).is_empty());
}

#[test]
fn new_instances_and_usage_sources_take_free_ids() {
    let (id, instance) = new_instance("codex", &["codex", "codex_2"]);
    assert_eq!(id, "codex_3");
    assert_eq!(
        instance,
        json!({ "driver": "codex", "enabled": true, "config": { "setupMode": "existing" } })
    );
    assert_eq!(new_instance("pi", &[]).0, "pi");
    assert_eq!(new_instance("acpRegistry", &[]).0, "acpRegistry_custom");

    let sources = instances(json!({
        "cliproxy-hub.example.ts.net-8318": { "kind": "cliproxy", "url": "https://hub.example.ts.net:8318" },
        "http-quota": { "kind": "http", "url": "https://quota.example.com/v1", "label": "Team quota",
                        "enabled": false },
    }));
    assert_eq!(
        usage_source_id("https://hub.example.ts.net:8318", "cliproxy", &sources),
        "cliproxy-hub.example.ts.net-8318",
        "a saved source keeps its id"
    );
    assert_eq!(
        usage_source_id("https://other.example.com/x", "http", &sources),
        "http-other.example.com"
    );
    let rows = usage_source_rows(&sources);
    assert_eq!(rows[0].title, "https://hub.example.ts.net:8318");
    assert_eq!(rows[0].detail, "CLI Proxy");
    assert_eq!(rows[1].title, "Team quota");
    assert_eq!(
        rows[1].detail,
        "HTTP quota source · Disabled · https://quota.example.com/v1"
    );
}
