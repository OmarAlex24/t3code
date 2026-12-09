//! The editors `shell.openInEditor` opens a checkout in (`packages/contracts/src/editor.ts`'s
//! `EDITORS`), the order the web's Open in picker lists them (`editorIconOptions`) and the one
//! it opens by default (`usePreferredEditor`).

pub use t3_contracts::server::EditorId;

/// Every editor in `EDITORS` order, the order a default is picked in.
pub const EDITORS: [EditorId; 22] = [
    EditorId::Cursor,
    EditorId::Trae,
    EditorId::Kiro,
    EditorId::Vscode,
    EditorId::VscodeInsiders,
    EditorId::Vscodium,
    EditorId::Zed,
    EditorId::Antigravity,
    EditorId::Idea,
    EditorId::Aqua,
    EditorId::Clion,
    EditorId::Datagrip,
    EditorId::Dataspell,
    EditorId::Goland,
    EditorId::Phpstorm,
    EditorId::Pycharm,
    EditorId::Rider,
    EditorId::Rubymine,
    EditorId::Rustrover,
    EditorId::Webstorm,
    EditorId::FileManager,
    EditorId::Devin,
];

/// The Open in picker's order (`editorIconOptions`): Devin follows Antigravity and the file
/// manager comes last.
pub const PICKER_ORDER: [EditorId; 22] = [
    EditorId::Cursor,
    EditorId::Trae,
    EditorId::Kiro,
    EditorId::Vscode,
    EditorId::VscodeInsiders,
    EditorId::Vscodium,
    EditorId::Zed,
    EditorId::Antigravity,
    EditorId::Devin,
    EditorId::Idea,
    EditorId::Aqua,
    EditorId::Clion,
    EditorId::Datagrip,
    EditorId::Dataspell,
    EditorId::Goland,
    EditorId::Phpstorm,
    EditorId::Pycharm,
    EditorId::Rider,
    EditorId::Rubymine,
    EditorId::Rustrover,
    EditorId::Webstorm,
    EditorId::FileManager,
];

/// The id `shell.openInEditor` and `availableEditors` spell (`zed`, `vscode-insiders`).
#[must_use]
pub fn wire_id(editor: EditorId) -> &'static str {
    match editor {
        EditorId::Cursor => "cursor",
        EditorId::Trae => "trae",
        EditorId::Kiro => "kiro",
        EditorId::Vscode => "vscode",
        EditorId::VscodeInsiders => "vscode-insiders",
        EditorId::Vscodium => "vscodium",
        EditorId::Zed => "zed",
        EditorId::Antigravity => "antigravity",
        EditorId::Idea => "idea",
        EditorId::Aqua => "aqua",
        EditorId::Clion => "clion",
        EditorId::Datagrip => "datagrip",
        EditorId::Dataspell => "dataspell",
        EditorId::Goland => "goland",
        EditorId::Phpstorm => "phpstorm",
        EditorId::Pycharm => "pycharm",
        EditorId::Rider => "rider",
        EditorId::Rubymine => "rubymine",
        EditorId::Rustrover => "rustrover",
        EditorId::Webstorm => "webstorm",
        EditorId::FileManager => "file-manager",
        EditorId::Devin => "devin",
    }
}

/// The editor `id` names, if it is one.
#[must_use]
pub fn from_wire_id(id: &str) -> Option<EditorId> {
    EDITORS.into_iter().find(|editor| wire_id(*editor) == id)
}

/// `editorLabelForPlatform`: the editor's name, the file manager named as `mac` / `windows`
/// call theirs.
#[must_use]
pub fn label(editor: EditorId, mac: bool, windows: bool) -> &'static str {
    match editor {
        EditorId::Cursor => "Cursor",
        EditorId::Trae => "Trae",
        EditorId::Kiro => "Kiro",
        EditorId::Vscode => "VS Code",
        EditorId::VscodeInsiders => "VS Code Insiders",
        EditorId::Vscodium => "VSCodium",
        EditorId::Zed => "Zed",
        EditorId::Antigravity => "Antigravity",
        EditorId::Idea => "IntelliJ IDEA",
        EditorId::Aqua => "Aqua",
        EditorId::Clion => "CLion",
        EditorId::Datagrip => "DataGrip",
        EditorId::Dataspell => "DataSpell",
        EditorId::Goland => "GoLand",
        EditorId::Phpstorm => "PhpStorm",
        EditorId::Pycharm => "PyCharm",
        EditorId::Rider => "Rider",
        EditorId::Rubymine => "RubyMine",
        EditorId::Rustrover => "RustRover",
        EditorId::Webstorm => "WebStorm",
        EditorId::FileManager if mac => "Finder",
        EditorId::FileManager if windows => "File Explorer",
        EditorId::FileManager => "Files",
        EditorId::Devin => "Devin",
    }
}

/// The available editors in the picker's order.
#[must_use]
pub fn picker_options(available: &[EditorId]) -> Vec<EditorId> {
    PICKER_ORDER
        .into_iter()
        .filter(|editor| available.contains(editor))
        .collect()
}

/// `usePreferredEditor`: the saved editor while it is available, else the first available one
/// in `EDITORS` order.
#[must_use]
pub fn preferred(available: &[EditorId], saved: Option<&str>) -> Option<EditorId> {
    saved
        .and_then(from_wire_id)
        .filter(|editor| available.contains(editor))
        .or_else(|| {
            EDITORS
                .into_iter()
                .find(|editor| available.contains(editor))
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use t3_contracts::server::EditorId;

    use super::{EDITORS, PICKER_ORDER, from_wire_id, label, picker_options, preferred, wire_id};

    #[test]
    fn wire_ids_match_the_contract_spelling() {
        for editor in EDITORS {
            assert_eq!(
                serde_json::to_value(editor).unwrap(),
                json!(wire_id(editor)),
                "case {editor:?}"
            );
            assert_eq!(from_wire_id(wire_id(editor)), Some(editor));
        }
        assert_eq!(from_wire_id("notepad"), None);
        let mut sorted = PICKER_ORDER.to_vec();
        sorted.sort_by_key(|editor| wire_id(*editor));
        let mut all = EDITORS.to_vec();
        all.sort_by_key(|editor| wire_id(*editor));
        assert_eq!(sorted, all, "the picker lists every editor once");
    }

    #[test]
    fn the_saved_editor_wins_while_it_is_available() {
        let available = [EditorId::FileManager, EditorId::Zed, EditorId::Vscode];
        assert_eq!(preferred(&available, Some("zed")), Some(EditorId::Zed));
        assert_eq!(
            preferred(&available, Some("cursor")),
            Some(EditorId::Vscode),
            "a saved editor that is gone falls back to EDITORS order"
        );
        assert_eq!(preferred(&available, None), Some(EditorId::Vscode));
        assert_eq!(preferred(&[], Some("zed")), None);
        assert_eq!(
            picker_options(&[EditorId::FileManager, EditorId::Devin, EditorId::Zed]),
            [EditorId::Zed, EditorId::Devin, EditorId::FileManager]
        );
        assert_eq!(label(EditorId::FileManager, true, false), "Finder");
        assert_eq!(label(EditorId::FileManager, false, true), "File Explorer");
        assert_eq!(label(EditorId::FileManager, false, false), "Files");
    }

    #[test]
    fn server_config_available_editors_drop_ids_this_client_does_not_know() {
        let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
        let mut config = golden["schemas"]["ServerConfig"]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
            .map(|sample| sample["output"].clone())
            .expect("a server config sample");
        config["availableEditors"] = json!(["zed", "notepad-plus-plus", "vscode", "file-manager"]);
        let config: t3_contracts::server::ServerConfig =
            serde_json::from_value(config).expect("a newer editor does not fail the config");
        assert_eq!(
            config.available_editors,
            [EditorId::Zed, EditorId::Vscode, EditorId::FileManager]
        );
        assert_eq!(
            picker_options(&config.available_editors),
            [EditorId::Vscode, EditorId::Zed, EditorId::FileManager]
        );
        assert_eq!(
            preferred(&config.available_editors, None),
            Some(EditorId::Vscode)
        );
    }
}
