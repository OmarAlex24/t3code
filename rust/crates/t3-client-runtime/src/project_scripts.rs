//! Project scripts as `Add Action` saves them (`projectScripts.ts`, `useProjectScriptEditing`):
//! the next free id, the script record, the roles a new setup or settle script takes over, and
//! the `server.updateSettings` patch that stores the project's list.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::store::ClientStore;
use crate::view_model::resolve_project_scripts;

/// `MAX_SCRIPT_ID_LENGTH`.
pub const MAX_SCRIPT_ID_LENGTH: usize = 24;

/// The icons a script can show (`ProjectScriptIcon`), in the picker's order, with their names.
pub const SCRIPT_ICONS: [(&str, &str); 6] = [
    ("play", "Play"),
    ("test", "Test"),
    ("lint", "Lint"),
    ("configure", "Configure"),
    ("build", "Build"),
    ("debug", "Debug"),
];

/// What the dialog saves (`NewProjectScriptInput`).
// One field per switch of the dialog, as the web's input names them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScriptInput {
    /// The name, trimmed.
    pub name: String,
    /// The command, trimmed.
    pub command: String,
    /// One of [`SCRIPT_ICONS`].
    pub icon: String,
    /// Runs when a worktree is created.
    pub run_on_worktree_create: bool,
    /// The agent waits for the setup script to finish.
    pub wait_for_setup: bool,
    /// Runs in the thread's worktree when the thread settles.
    pub run_on_settle: bool,
    /// Stops when the thread settles.
    pub stop_on_settle: bool,
    /// The URL the in-app preview opens when it runs.
    pub preview_url: Option<String>,
    /// Whether the preview opens on its own.
    pub auto_open_preview: bool,
}

fn normalize_script_id(value: &str) -> String {
    let lower = value.trim().to_lowercase();
    let mut cleaned = String::new();
    let mut dash = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !cleaned.is_empty() {
                cleaned.push('-');
            }
            dash = false;
            cleaned.push(c);
        } else {
            dash = true;
        }
    }
    if cleaned.is_empty() {
        return "script".to_owned();
    }
    if cleaned.len() <= MAX_SCRIPT_ID_LENGTH {
        return cleaned;
    }
    let cut = cleaned[..MAX_SCRIPT_ID_LENGTH].trim_end_matches('-');
    if cut.is_empty() {
        "script".to_owned()
    } else {
        cut.to_owned()
    }
}

/// `nextProjectScriptId`: the name as an id, numbered past the ones `taken`.
#[must_use]
pub fn next_project_script_id<S: std::hash::BuildHasher>(
    name: &str,
    taken: &HashSet<String, S>,
) -> String {
    let base = normalize_script_id(name);
    if !taken.contains(&base) {
        return base;
    }
    for suffix in 2..10_000_u32 {
        let candidate = format!("{base}-{suffix}");
        let safe = if candidate.len() <= MAX_SCRIPT_ID_LENGTH {
            candidate
        } else {
            let keep = MAX_SCRIPT_ID_LENGTH
                .saturating_sub(suffix.to_string().len() + 1)
                .max(1);
            format!("{}-{suffix}", &base[..keep.min(base.len())])
        };
        if !taken.contains(&safe) {
            return safe;
        }
    }
    base
}

/// `buildProjectScript`: the stored record, its optional keys only when set.
#[must_use]
pub fn build_project_script(id: &str, input: &ProjectScriptInput) -> Value {
    let mut script = json!({
        "id": id,
        "name": input.name,
        "command": input.command,
        "icon": input.icon,
        "runOnWorktreeCreate": input.run_on_worktree_create,
    });
    if input.run_on_worktree_create && input.wait_for_setup {
        script["async"] = json!(false);
    }
    if input.run_on_settle {
        script["runOnSettle"] = json!(true);
    }
    if input.stop_on_settle {
        script["stopOnSettle"] = json!(true);
    }
    if let Some(url) = &input.preview_url {
        script["previewUrl"] = json!(url);
        script["autoOpenPreview"] = json!(input.auto_open_preview);
    }
    script
}

/// `releaseClaimedRoles`: another script gives up running on worktree creation or on settle
/// when the saved one takes that role.
#[must_use]
pub fn release_claimed_roles(script: &Value, saved: &ProjectScriptInput) -> Value {
    let flag = |key: &str| script.get(key).and_then(Value::as_bool) == Some(true);
    let release_setup = saved.run_on_worktree_create && flag("runOnWorktreeCreate");
    let release_settle = saved.run_on_settle && flag("runOnSettle");
    let mut script = script.clone();
    if release_setup {
        script["runOnWorktreeCreate"] = json!(false);
    }
    if release_settle {
        script["runOnSettle"] = json!(false);
    }
    script
}

fn ids(scripts: &[Value]) -> impl Iterator<Item = String> + '_ {
    scripts
        .iter()
        .filter_map(|script| script.get("id")?.as_str().map(str::to_owned))
}

/// `projectScriptIdsInEnvironment`: every script id the environment's settings and projects
/// use, since shortcuts are keyed by script id environment-wide.
#[must_use]
pub fn script_ids_in_environment(store: &ClientStore) -> HashSet<String> {
    let empty = Map::new();
    let settings = store.config().map_or(&empty, |config| &config.settings);
    let list = |value: Option<&Value>| value.and_then(Value::as_array).cloned().unwrap_or_default();
    let mut taken: HashSet<String> = ids(&list(settings.get("defaultProjectScripts"))).collect();
    for entry in settings
        .get("projectSettingsOverrides")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(_, entry)| entry)
    {
        taken.extend(ids(&list(entry.get("defaultProjectScripts"))));
    }
    for project in store.projects() {
        taken.extend(ids(&resolve_project_scripts(store, project.id.as_ref())));
    }
    taken
}

/// The patch that stores `scripts` as `project_id`'s list: in its `projectSettingsOverrides`
/// entry where the server has them, else the legacy `projectScriptOverrides`.
#[must_use]
pub fn scripts_patch(
    store: &ClientStore,
    project_id: &str,
    scripts: Vec<Value>,
) -> Map<String, Value> {
    let config = store.config();
    let overrides = config.is_some_and(|config| {
        config.environment.capabilities.project_settings_overrides == Some(true)
    });
    let mut patch = Map::new();
    if overrides {
        let mut entry = config
            .and_then(|config| config.settings.get("projectSettingsOverrides"))
            .and_then(|overrides| overrides.get(project_id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        entry.insert("defaultProjectScripts".to_owned(), Value::Array(scripts));
        let mut record = Map::new();
        record.insert(project_id.to_owned(), Value::Object(entry));
        patch.insert("projectSettingsOverrides".to_owned(), Value::Object(record));
    } else {
        let mut record = Map::new();
        record.insert(project_id.to_owned(), Value::Array(scripts));
        patch.insert("projectScriptOverrides".to_owned(), Value::Object(record));
    }
    patch
}

/// `saveProjectScript` / `updateProjectScript`: the project's next list with `input` added as a
/// new script (or replacing `script_id`), and the new script's id.
#[must_use]
pub fn next_scripts(
    store: &ClientStore,
    project_id: &str,
    script_id: Option<&str>,
    input: &ProjectScriptInput,
) -> (String, Vec<Value>) {
    let scripts = resolve_project_scripts(store, project_id);
    let id = script_id.map_or_else(
        || {
            let mut taken = script_ids_in_environment(store);
            taken.extend(ids(&scripts));
            next_project_script_id(&input.name, &taken)
        },
        str::to_owned,
    );
    let script = build_project_script(&id, input);
    let mut replaced = false;
    let mut next: Vec<Value> = scripts
        .iter()
        .map(|existing| {
            if existing.get("id").and_then(Value::as_str) == Some(id.as_str()) {
                replaced = true;
                script.clone()
            } else {
                release_claimed_roles(existing, input)
            }
        })
        .collect();
    if !replaced {
        next.push(script);
    }
    (id, next)
}

/// `commandForProjectScript`: the keybinding command that runs it.
#[must_use]
pub fn run_command(script_id: &str) -> String {
    format!("script.{script_id}.run")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str) -> ProjectScriptInput {
        ProjectScriptInput {
            name: name.to_owned(),
            command: "bun test".to_owned(),
            icon: "test".to_owned(),
            run_on_worktree_create: true,
            wait_for_setup: true,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            auto_open_preview: false,
        }
    }

    #[test]
    fn ids_follow_the_name_and_number_past_taken_ones() {
        let taken: HashSet<String> = ["test".to_owned()].into();
        assert_eq!(next_project_script_id("Test", &HashSet::new()), "test");
        assert_eq!(next_project_script_id("Test", &taken), "test-2");
        assert_eq!(next_project_script_id("  ¿?  ", &HashSet::new()), "script");
        let long: HashSet<String> = ["run-the-whole-parity-sui".to_owned()].into();
        let id = next_project_script_id("Run the whole parity suite now", &long);
        assert_eq!(id, "run-the-whole-parity-s-2");
        assert!(id.len() <= MAX_SCRIPT_ID_LENGTH);
    }

    #[test]
    fn a_script_keeps_only_the_keys_it_sets_and_takes_over_the_setup_role() {
        let script = build_project_script("test", &input("Test"));
        assert_eq!(
            script,
            json!({ "id": "test", "name": "Test", "command": "bun test", "icon": "test",
                    "runOnWorktreeCreate": true, "async": false })
        );
        let other = json!({ "id": "setup", "name": "Setup", "command": "bun i", "icon": "play",
                            "runOnWorktreeCreate": true });
        assert_eq!(
            release_claimed_roles(&other, &input("Test"))["runOnWorktreeCreate"],
            json!(false)
        );
        assert_eq!(run_command("test"), "script.test.run");
    }
}
