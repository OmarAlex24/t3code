//! Settings → Providers → `Advanced` (`ProviderSettingsPanel`'s last section): how often the
//! server re-checks its providers in the background (`providerHealthRefreshInterval`, kept in
//! `backgroundActivity` as `backgroundActivityOverrideSettings` writes it) and when it compacts an
//! idle thread (`CompactIdleThreadsRow`).

use rune::{Cursor, El, row, text};
use serde_json::{Map, Value, json};

use super::super::controls::{self, group, highlighted, mono_chip, reset_button, row_reset};
use super::super::sections::COMPACT_IDLE;
use super::super::state::Scope;
use crate::app::App;
use crate::icons;
use crate::theme::{Palette, type_};

/// The interval field's step (`PROVIDER_HEALTH_INTERVAL_STEP_SECONDS`).
const STEP_SECONDS: i64 = 30;

/// The fields a background activity profile sets (`ResolvedBackgroundActivitySettings`), in
/// milliseconds or as switches, by profile (`PRESET_SETTINGS`).
fn preset(profile: &str) -> Map<String, Value> {
    let (git, health, active, idle, battery_saver, performance) = match profile {
        "performance" => (15_000, 60_000, 30_000, 120_000, false, true),
        "battery-saver" => (0, 900_000, 60_000, 600_000, true, false),
        _ => (30_000, 300_000, 30_000, 300_000, false, false),
    };
    let mut fields = Map::new();
    for (key, value) in [
        ("automaticGitFetchInterval", json!(git)),
        ("providerHealthRefreshInterval", json!(health)),
        ("hostPowerMonitorActiveInterval", json!(active)),
        ("hostPowerMonitorIdleInterval", json!(idle)),
        ("pauseWhenHostLocked", json!(true)),
        ("pauseWhenHostLowPower", json!(!performance)),
        ("pauseWhenClientLowPower", json!(!performance)),
        ("pauseWhenOnBattery", json!(battery_saver)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    fields
}

/// `resolveServerBackgroundActivitySettings`: the base profile and every field it resolves to,
/// the legacy top-level intervals standing in while `backgroundActivity` is untouched.
fn resolved(app: &App) -> (String, Map<String, Value>) {
    let activity = app.setting("backgroundActivity", Scope::Server, &Value::Null);
    let profile = activity
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("balanced");
    let base = activity
        .get("baseProfile")
        .and_then(Value::as_str)
        .filter(|_| profile == "custom")
        .unwrap_or(if profile == "custom" {
            "balanced"
        } else {
            profile
        })
        .to_owned();
    let overrides = activity
        .get("overrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let untouched = profile == "balanced" && overrides.is_empty();
    if untouched {
        let legacy_profile = app.setting(
            "backgroundActivityProfile",
            Scope::Server,
            &json!("balanced"),
        );
        let legacy_profile = legacy_profile.as_str().unwrap_or("balanced").to_owned();
        let mut fields = preset(&legacy_profile);
        for key in ["automaticGitFetchInterval", "providerHealthRefreshInterval"] {
            let legacy = app.setting(key, Scope::Server, &Value::Null);
            if legacy.is_number() {
                fields.insert(key.to_owned(), legacy);
            }
        }
        return (legacy_profile, fields);
    }
    let mut fields = preset(&base);
    if profile == "custom" {
        fields.extend(overrides);
    }
    (base, fields)
}

/// The resolved health check interval and its profile's own, in whole seconds.
fn health_seconds(app: &App) -> (i64, i64) {
    let (base, fields) = resolved(app);
    let seconds = |fields: &Map<String, Value>| {
        fields
            .get("providerHealthRefreshInterval")
            .and_then(Value::as_i64)
            .unwrap_or_default()
            / 1_000
    };
    (seconds(&fields), seconds(&preset(&base)))
}

impl App {
    /// `backgroundActivityOverrideSettings`: every resolved field pinned as a custom override,
    /// the health check interval set to `seconds` (`None` drops it back to the profile's).
    fn save_health_interval(&mut self, seconds: Option<i64>) {
        let (base, mut overrides) = resolved(self);
        match seconds {
            Some(seconds) => {
                overrides.insert(
                    "providerHealthRefreshInterval".to_owned(),
                    json!(seconds.max(0) * 1_000),
                );
            }
            None => {
                overrides.remove("providerHealthRefreshInterval");
            }
        }
        let activity = json!({
            "schemaVersion": 1,
            "profile": "custom",
            "baseProfile": base,
            "overrides": overrides,
        });
        self.set_setting("backgroundActivity", Scope::Server, activity, &Value::Null);
    }
}

/// `Health check interval`: the seconds between background provider probes, stepped by 30, with
/// a reset to the profile's while it differs.
fn health_interval(app: &App, palette: &Palette) -> El {
    let (seconds, default) = health_seconds(app);
    let step = |key: &str, label: &str, icon: &'static rune::Icon, next: i64| {
        let button = crate::view::icon_button(key, label, icon, palette).cursor(Cursor::Pointer);
        if next == seconds {
            button.disabled(true).opacity(0.5)
        } else {
            button.on_press(move |app: &mut App| app.save_health_interval(Some(next)))
        }
    };
    let control = row()
        .gap(6.0)
        .center_y()
        .child(step(
            "settings/provider-health-check-interval/decrease",
            "Decrease provider health check interval",
            &icons::MINUS,
            (seconds - STEP_SECONDS).max(0),
        ))
        .child(mono_chip(seconds.to_string(), palette).min_w(56.0))
        .child(step(
            "settings/provider-health-check-interval/increase",
            "Increase provider health check interval",
            &icons::PLUS,
            seconds + STEP_SECONDS,
        ))
        .child(
            text("seconds")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted),
        );
    let reset = (seconds != default).then(|| {
        reset_button(
            "settings/provider-health-check-interval/reset",
            "Reset provider health check interval to default",
            palette,
        )
        .on_press(|app: &mut App| app.save_health_interval(None))
    });
    highlighted(
        app,
        "provider-health-check-interval",
        row_reset(
            "settings/row/provider-health-check-interval".to_owned(),
            "Health check interval",
            reset,
            "Refresh provider status, versions, and models in the background. Set to 0 to disable.",
            Some(control),
            palette,
        ),
        palette,
    )
}

/// `Advanced`'s rows: the health check interval, then idle compaction.
pub fn body(app: &App, palette: &Palette) -> El {
    if app.server_settings_ready() {
        group(
            vec![
                health_interval(app, palette),
                controls::setting_row(app, &COMPACT_IDLE, palette),
            ],
            palette,
        )
    } else {
        controls::server_pending(app, palette)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::open;
    use crate::app::UiCommand;

    #[test]
    fn advanced_steps_the_health_check_interval_as_a_custom_override() {
        let (mut runtime, mut commands) = open((1440.0, 900.0), false);
        runtime.update(|app, _| {
            let settings = t3_client_runtime::wire::ServerSettings::default();
            app.settings_draft = Some(t3_client_runtime::settings::SettingsDraft::from_settings(
                &settings,
            ));
        });
        runtime.update(|_, tx| tx.scroll_into_view("settings/row/providers-advanced"));
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime
                .presented("settings/row/compact-idle-threads")
                .is_some()
        );
        std::iter::from_fn(|| commands.try_recv().ok()).for_each(drop);
        runtime.click("settings/provider-health-check-interval/increase");
        runtime.frame(1.0 / 60.0);
        let sent: Vec<UiCommand> = std::iter::from_fn(|| commands.try_recv().ok()).collect();
        let [UiCommand::SaveSettings { patch, .. }] = sent.as_slice() else {
            panic!("one save: {sent:?}");
        };
        let activity = &patch["backgroundActivity"];
        assert_eq!(activity["profile"], json!("custom"));
        assert_eq!(activity["baseProfile"], json!("balanced"));
        assert_eq!(
            activity["overrides"]["providerHealthRefreshInterval"],
            json!(330_000),
            "five minutes and one step"
        );
        assert_eq!(
            activity["overrides"]["automaticGitFetchInterval"],
            json!(30_000),
            "the rest of the profile is pinned alongside"
        );
        assert_eq!(super::health_seconds(&runtime.state), (330, 300));
        runtime.update(|app, _| app.save_health_interval(None));
        assert_eq!(
            super::health_seconds(&runtime.state),
            (300, 300),
            "reset drops the override"
        );
    }
}
