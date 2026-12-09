use rune::{Env, Runtime, TextEdit};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::provider_settings as model;
use t3_client_runtime::store::ConnectionStatus;
use tokio::sync::mpsc;

use super::FieldTarget;
use crate::app::{App, Link, Overlay, UiCommand};
use crate::view::settings::SettingsSection;

const NOW: i64 = 1_796_810_430_000; // 2026-12-09T10:00:30Z

fn golden(file: &str, schema: &str, name: &str) -> Value {
    let golden = t3_parity_harness::load_golden_json(file);
    golden["schemas"][schema]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
        .map(|sample| sample["output"].clone())
        .expect("a golden sample")
}

/// The providers Nightly lists: Codex turned off, Claude with an update waiting, Antigravity
/// signed in with Google, Pi and a Devin registry agent.
fn provider_snapshots() -> Value {
    let snapshot = |id: &str, driver: &str, name: &str, version: Value, rest: Value| {
        let mut provider = json!({
            "instanceId": id, "driver": driver, "displayName": name, "enabled": true,
            "installed": true, "version": version, "status": "ready",
            "auth": { "status": "authenticated" }, "checkedAt": "2026-12-09T10:00:12.000Z",
            "models": [],
        });
        for (key, value) in rest.as_object().into_iter().flatten() {
            provider[key] = value.clone();
        }
        provider
    };
    json!([
        snapshot(
            "codex",
            "codex",
            "Codex",
            Value::Null,
            json!({
                "enabled": false, "status": "disabled", "auth": { "status": "unknown" },
            })
        ),
        snapshot(
            "claudeAgent",
            "claudeAgent",
            "Claude",
            json!("2.1.340"),
            json!({
                "auth": { "status": "authenticated", "type": "customEndpoint" },
                "versionAdvisory": {
                    "status": "behind_latest", "currentVersion": "2.1.340", "latestVersion": "2.1.341",
                    "updateCommand": "npm i -g @anthropic-ai/claude-code@latest", "canUpdate": true,
                    "checkedAt": null, "message": null
                },
                "models": [
                    { "slug": "claude-opus-5-5", "name": "Claude Opus 5.5", "isCustom": false, "isDefault": true },
                    { "slug": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5", "isCustom": false },
                    { "slug": "claude-haiku-5-5", "name": "Claude Haiku 5.5", "isCustom": false },
                ],
            })
        ),
        snapshot(
            "antigravity",
            "antigravity",
            "Antigravity",
            json!("1.5.26"),
            json!({
                "auth": { "status": "authenticated", "type": "oauth-personal", "label": "Google account" },
                "setup": { "canAuthenticate": true, "canInstall": true },
            })
        ),
        snapshot(
            "pi",
            "pi",
            "Pi",
            json!("1.8.0"),
            json!({
                "auth": { "status": "authenticated", "label": "pi" },
            })
        ),
        snapshot(
            "acpRegistry_devin",
            "acpRegistry",
            "Devin",
            json!("3000.16.16"),
            json!({
                "iconUrl": "https://cdn.agentclientprotocol.com/registry/v1/latest/devin.svg",
            })
        ),
    ])
}

/// A server as Nightly's Settings → Providers shows one: [`provider_snapshots`], their saved
/// instances, and one usage hub.
pub(crate) fn store() -> StoreHandle {
    let mut config = golden("contracts/auth_server.json", "ServerConfig", "minimal");
    config["providers"] = provider_snapshots();
    config["settings"] = json!({
        "textGenerationModelSelection": { "instanceId": "claudeAgent", "model": "claude-haiku-5-5" },
        "providerInstances": {
            "codex": { "driver": "codex", "enabled": false },
            "antigravity": { "driver": "antigravity", "enabled": true },
            "pi": { "driver": "pi", "enabled": true },
            "acpRegistry_devin": {
                "driver": "acpRegistry", "displayName": "Devin", "enabled": true,
                "config": { "agentId": "devin" }
            },
        },
        "usageLimitSources": {
            "cliproxy-hub.example.ts.net-8318": {
                "kind": "cliproxy", "url": "https://hub.example.ts.net:8318", "label": "Team hub",
                "managementKey": "SECRET_REDACTED", "enabled": true
            },
        },
    });
    let config: t3_contracts::server::ServerConfig =
        serde_json::from_value(config).expect("a server config");
    let mut project = golden(
        "contracts/orchestration_v2.json",
        "OrchestrationProjectShell",
        "sample0",
    );
    project["id"] = json!("p1");
    project["title"] = json!("postplan");
    project["workspaceRoot"] = json!("/w/postplan");
    let snapshot = t3_client_runtime::wire::ShellStreamItem::decode(&json!({
        "kind": "snapshot",
        "snapshot": {
            "schemaVersion": 1, "snapshotSequence": 1, "threads": [],
            "archivedThreads": [], "projects": [project],
        }
    }))
    .expect("a snapshot");
    let store = StoreHandle::new();
    store.update(|state| {
        state.apply_shell_item(snapshot);
        state.set_config(config);
        state.set_connection(ConnectionStatus::Live);
    });
    store
}

/// The settings dialog on Providers over [`store`], `size` large.
pub(crate) fn open(
    size: (f32, f32),
    dark: bool,
) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
    let (commands, received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: std::sync::Arc::default(),
        favicons: None,
        attachment_images: None,
    };
    let store = store();
    let mut runtime = crate::app()
        .init(move || App::new(store, Some(link), NOW))
        .headless_runtime(size, Env::new(dark, 2.0));
    runtime.update(|app, _| {
        app.refresh();
        app.open_overlay(Overlay::Settings);
        app.open_settings_section(SettingsSection::Providers);
    });
    settle(&mut runtime);
    (runtime, received)
}

fn settle(runtime: &mut Runtime<App>) {
    for _ in 0..30 {
        runtime.frame(1.0 / 60.0);
    }
}

fn drain(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
    std::iter::from_fn(|| commands.try_recv().ok()).collect()
}

fn saved(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> (Value, Option<Value>) {
    let sent = drain(commands);
    let [
        UiCommand::SaveSettings {
            patch,
            provider_instance,
        },
    ] = sent.as_slice()
    else {
        panic!("one save: {sent:?}");
    };
    (Value::Object(patch.clone()), provider_instance.clone())
}

#[test]
fn the_list_shows_each_instance_and_selecting_one_shows_it_in_the_editor() {
    let (mut runtime, _commands) = open((1440.0, 900.0), false);
    for key in [
        "settings/scope",
        "settings/scope-project",
        "settings/scope-environment",
        "settings/add-provider",
        "settings/refresh-providers",
        "settings/providers/update-all",
        "settings/providers/list",
        "settings/provider/codex",
        "settings/provider/claudeAgent/update",
        "settings/provider/antigravity",
        "settings/provider/pi",
        "settings/provider/acpRegistry_devin",
        "settings/add-provider-row",
        "settings/row/usage-providers",
        "settings/usage-source/cliproxy-hub.example.ts.net-8318",
    ] {
        assert!(runtime.presented(key).is_some(), "{key} shows");
    }
    let rows = model::provider_rows(
        &runtime.state.provider_instances(),
        &runtime.state.vm.settings.providers,
    );
    let ids: Vec<&str> = rows.iter().map(|row| row.instance_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "codex",
            "claudeAgent",
            "antigravity",
            "pi",
            "acpRegistry_devin"
        ]
    );
    let top = |runtime: &Runtime<App>, key: &str| runtime.presented(key).expect(key).0[1];
    assert!(
        top(&runtime, "settings/provider/codex") < top(&runtime, "settings/provider/claudeAgent")
    );
    assert!(
        runtime
            .presented("settings/provider-detail/field/shadowHomePath")
            .is_some(),
        "the first instance, Codex, opens in the editor"
    );
    assert!(
        runtime
            .presented("settings/provider-detail/usage-access")
            .is_some()
    );

    runtime.click("settings/provider/claudeAgent");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.settings_ui.providers.selected.as_deref(),
        Some("claudeAgent")
    );
    assert!(
        runtime
            .presented("settings/provider-detail/field/autoCompactWindow")
            .is_some()
    );
    assert!(
        runtime
            .presented("settings/provider-detail/field/shadowHomePath")
            .is_none()
    );
    assert!(
        runtime
            .presented("settings/provider/claudeAgent/update-now")
            .is_some()
    );

    runtime.click("settings/provider/antigravity");
    settle(&mut runtime);
    for key in [
        "settings/provider-detail/setup/environment",
        "settings/provider-detail/setup/runtime",
        "settings/provider-detail/setup/account",
        "settings/provider-field/antigravity/binaryPath",
    ] {
        assert!(
            runtime.presented(key).is_some(),
            "{key} shows for Antigravity"
        );
    }
}

#[test]
fn toggling_a_provider_saves_its_instance_as_the_web_does() {
    let (mut runtime, mut commands) = open((1440.0, 900.0), false);
    drain(&mut commands);
    runtime.click("settings/provider/codex/enabled");
    settle(&mut runtime);
    let (patch, mutation) = saved(&mut commands);
    assert_eq!(patch, json!({}), "Codex does not write titles here");
    assert_eq!(
        mutation,
        Some(json!({
            "operation": "upsert", "instanceId": "codex",
            "instance": { "driver": "codex", "enabled": true }
        }))
    );
    assert!(
        model::instance_enabled(&runtime.state.provider_instances()["codex"]),
        "the switch shows the new state at once"
    );

    runtime.click("settings/provider/claudeAgent/enabled");
    settle(&mut runtime);
    let (patch, mutation) = saved(&mut commands);
    assert_eq!(
        patch["textGenerationModelSelection"]["instanceId"], "codex",
        "turning off the title writer moves titles back to the default model"
    );
    assert_eq!(
        mutation,
        Some(json!({
            "operation": "upsert", "instanceId": "claudeAgent",
            "instance": { "driver": "claudeAgent", "enabled": false }
        }))
    );
}

#[test]
fn editor_fields_save_display_name_binary_path_and_usage_access() {
    let (mut runtime, mut commands) = open((1440.0, 900.0), true);
    drain(&mut commands);
    runtime.update(|app, _| {
        app.settings_ui
            .providers
            .fields
            .insert("codex/displayName".into(), TextEdit::new(" Codex Work "));
        app.commit_provider_field("codex", "codex", FieldTarget::DisplayName);
    });
    let (_, mutation) = saved(&mut commands);
    assert_eq!(
        mutation,
        Some(json!({
            "operation": "upsert", "instanceId": "codex",
            "instance": { "driver": "codex", "enabled": false, "displayName": "Codex Work" }
        }))
    );

    let binary = &model::provider_driver("codex").expect("codex").fields[0];
    runtime.update(|app, _| {
        app.settings_ui.providers.fields.insert(
            "codex/binaryPath".into(),
            TextEdit::new("/opt/codex/bin/codex"),
        );
        app.commit_provider_field("codex", "codex", FieldTarget::Config(binary));
    });
    let (_, mutation) = saved(&mut commands);
    assert_eq!(
        mutation.expect("an upsert")["instance"]["config"],
        json!({ "binaryPath": "/opt/codex/bin/codex" })
    );
    runtime.update(|app, _| {
        app.settings_ui.providers.fields.insert(
            "codex/binaryPath".into(),
            TextEdit::new("/opt/codex/bin/codex"),
        );
        app.commit_provider_field("codex", "codex", FieldTarget::Config(binary));
    });
    assert!(
        drain(&mut commands).is_empty(),
        "an unchanged field saves nothing"
    );

    settle(&mut runtime);
    runtime.click("settings/provider-detail/usage-access/switch");
    settle(&mut runtime);
    let (_, mutation) = saved(&mut commands);
    assert_eq!(
        mutation.expect("an upsert")["instance"]["usageAccess"],
        "allowed"
    );
}

#[test]
fn reset_removes_saved_settings_after_a_confirmation() {
    let (mut runtime, mut commands) = open((1440.0, 900.0), false);
    drain(&mut commands);
    runtime.click("settings/provider-detail/reset");
    settle(&mut runtime);
    assert!(
        drain(&mut commands).is_empty(),
        "nothing is removed before confirming"
    );
    assert!(
        runtime
            .presented("settings/provider-detail/confirm")
            .is_some()
    );
    runtime.click("settings/provider-detail/confirm/accept");
    settle(&mut runtime);
    let (patch, mutation) = saved(&mut commands);
    assert_eq!(patch, json!({}));
    assert_eq!(
        mutation,
        Some(json!({ "operation": "remove", "instanceId": "codex" }))
    );
    assert!(
        runtime
            .presented("settings/provider-detail/reset")
            .is_none()
    );
}

#[test]
fn add_provider_and_usage_sources_save_through_the_settings_patch() {
    let (mut runtime, mut commands) = open((1440.0, 900.0), false);
    drain(&mut commands);
    runtime.click("settings/add-provider-row");
    settle(&mut runtime);
    runtime.click("settings/add-provider-row/opencode");
    settle(&mut runtime);
    let (_, mutation) = saved(&mut commands);
    assert_eq!(
        mutation,
        Some(json!({
            "operation": "create", "instanceId": "opencode",
            "instance": { "driver": "opencode", "enabled": true }
        }))
    );
    assert_eq!(
        runtime.state.settings_ui.providers.selected.as_deref(),
        Some("opencode")
    );
    assert!(runtime.presented("settings/provider/opencode").is_some());

    runtime.update(|_, tx| tx.scroll_into_view("settings/row/usage-providers"));
    settle(&mut runtime);
    runtime.click("settings/usage-source/cliproxy-hub.example.ts.net-8318/ask");
    settle(&mut runtime);
    runtime.click("settings/usage-source/cliproxy-hub.example.ts.net-8318/remove");
    settle(&mut runtime);
    let (patch, mutation) = saved(&mut commands);
    assert_eq!(
        patch,
        json!({ "usageLimitSources": { "cliproxy-hub.example.ts.net-8318": null } })
    );
    assert!(mutation.is_none());

    runtime.click("settings/usage-providers/add-http");
    settle(&mut runtime);
    runtime.update(|app, _| {
        let form = app
            .settings_ui
            .providers
            .source_form
            .as_mut()
            .expect("a form");
        form.url = TextEdit::new("https://quota.example.com/v1");
        app.submit_usage_source();
    });
    let (patch, _) = saved(&mut commands);
    assert_eq!(
        patch,
        json!({ "usageLimitSources": { "http-quota.example.com": {
            "kind": "http", "url": "https://quota.example.com/v1", "managementKey": "", "enabled": true
        } } })
    );
}

#[test]
fn the_page_lays_out_cleanly_in_light_and_dark() {
    for dark in [false, true] {
        let (mut runtime, _commands) = open((1440.0, 900.0), dark);
        for selected in ["codex", "claudeAgent", "antigravity", "acpRegistry_devin"] {
            runtime
                .update(move |app, _| app.settings_ui.providers.selected = Some(selected.into()));
            settle(&mut runtime);
            let (_, mut problems) = crate::audit::audit_within(
                &runtime,
                (1440.0, 900.0),
                &["settings"],
                Some("settings/layer"),
            );
            // An empty kit text field draws its caret line without height.
            problems.retain(|problem| {
                !(problem.contains("/value/") && problem.ends_with(", 2.0, 0.0]"))
            });
            assert!(problems.is_empty(), "{selected} dark={dark}: {problems:#?}");
        }
        let card = runtime
            .presented("settings/providers/card")
            .expect("the card")
            .0;
        let list = runtime
            .presented("settings/providers/list")
            .expect("the list")
            .0;
        assert_eq!(card[3], 704.0, "h-[min(44rem,calc(100dvh-11rem))]");
        assert_eq!(list[2], 272.0, "17rem");
    }
}
