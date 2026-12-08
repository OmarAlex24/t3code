//! The keybindings a client lists: the server's resolved rules (the defaults, with every command
//! the user rebound replaced by their own rules) as chords and `when` clauses, each beside the
//! default it replaces, and the way back from a recorded chord to the `key` the server stores.

use serde_json::Value;
use t3_contracts::keybindings::DEFAULT_RULES;

/// The modifiers in the order a chord spells them.
const MODIFIERS: [&str; 5] = ["mod", "meta", "ctrl", "alt", "shift"];

/// One resolved rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingRow {
    /// The command it runs.
    pub command: String,
    /// Its chord as wire tokens: modifiers in [`MODIFIERS`] order, then the key (`["mod", "k"]`).
    pub keys: Vec<String>,
    /// The default chord of the same command, empty for a command with no default.
    pub default_keys: Vec<String>,
    /// Its `when` clause.
    pub when: Option<String>,
}

/// The tokens of a `key` the way the server's config spells it (`mod+shift+g`, `mod++`).
#[must_use]
pub fn parse_key(key: &str) -> Vec<String> {
    let key = key.trim().to_lowercase();
    let (modifiers, last) = match key.strip_suffix("++") {
        Some(rest) => (rest, "+".to_owned()),
        None => match key.rsplit_once('+') {
            Some((rest, last)) => (rest, last.to_owned()),
            None => ("", key.clone()),
        },
    };
    let held: Vec<&str> = modifiers.split('+').map(str::trim).collect();
    let mut tokens: Vec<String> = MODIFIERS
        .iter()
        .filter(|modifier| {
            held.iter()
                .any(|held| modifier_name(held) == Some(**modifier))
        })
        .map(|modifier| (*modifier).to_owned())
        .collect();
    tokens.push(if last == "space" {
        " ".to_owned()
    } else {
        last
    });
    tokens
}

fn modifier_name(token: &str) -> Option<&'static str> {
    match token {
        "mod" => Some("mod"),
        "meta" | "cmd" | "command" | "super" => Some("meta"),
        "ctrl" | "control" => Some("ctrl"),
        "alt" | "option" | "opt" => Some("alt"),
        "shift" => Some("shift"),
        _ => None,
    }
}

/// Whether `command` has a default binding.
#[must_use]
pub fn is_default_command(command: &str) -> bool {
    DEFAULT_RULES
        .iter()
        .any(|(_, default, _)| *default == command)
}

/// The `key` the server stores for `tokens`.
#[must_use]
pub fn key_text(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if token == " " {
                "space"
            } else {
                token.as_str()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn shortcut_tokens(shortcut: &Value) -> Option<Vec<String>> {
    let held = |field: &str| shortcut.get(field).and_then(Value::as_bool) == Some(true);
    let mut tokens: Vec<String> = [
        ("mod", "modKey"),
        ("meta", "metaKey"),
        ("ctrl", "ctrlKey"),
        ("alt", "altKey"),
        ("shift", "shiftKey"),
    ]
    .iter()
    .filter(|(_, field)| held(field))
    .map(|(name, _)| (*name).to_owned())
    .collect();
    tokens.push(shortcut.get("key")?.as_str()?.to_lowercase());
    Some(tokens)
}

/// A `when` AST (`{ type: "identifier" | "not" | "and" | "or", ... }`) as text, parenthesised
/// only where precedence needs it.
#[must_use]
pub fn when_text(node: &Value) -> Option<String> {
    fn encode(node: &Value, parent: u8) -> Option<String> {
        let (text, own) = match node.get("type")?.as_str()? {
            "identifier" => (node.get("name")?.as_str()?.to_owned(), 3),
            "not" => (format!("!{}", encode(node.get("node")?, 3)?), 3),
            kind @ ("and" | "or") => {
                let (operator, own) = if kind == "and" { ("&&", 2) } else { ("||", 1) };
                let left = encode(node.get("left")?, own)?;
                let right = encode(node.get("right")?, own)?;
                (format!("{left} {operator} {right}"), own)
            }
            _ => return None,
        };
        Some(if own < parent && parent != 0 {
            format!("({text})")
        } else {
            text
        })
    }
    encode(node, 0)
}

/// The rows of `server.getConfig`'s `keybindings`, in the server's order. A row's default is the
/// same command's default at the same position among that command's rules, else its first.
#[must_use]
pub fn keybinding_rows(resolved: &[Value]) -> Vec<KeybindingRow> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    resolved
        .iter()
        .filter_map(|rule| {
            let command = rule.get("command")?.as_str()?.to_owned();
            let keys = shortcut_tokens(rule.get("shortcut")?)?;
            let when = rule.get("whenAst").and_then(when_text);
            let position =
                if let Some((_, count)) = seen.iter_mut().find(|(seen, _)| *seen == command) {
                    *count += 1;
                    *count - 1
                } else {
                    seen.push((command.clone(), 1));
                    0
                };
            let defaults: Vec<Vec<String>> = DEFAULT_RULES
                .iter()
                .filter(|(_, default_command, _)| *default_command == command)
                .map(|(key, _, _)| parse_key(key))
                .collect();
            let default_keys = defaults
                .get(position)
                .or_else(|| defaults.first())
                .cloned()
                .unwrap_or_default();
            Some(KeybindingRow {
                command,
                keys,
                default_keys,
                when,
            })
        })
        .collect()
}

/// A wire token as a key cap: `mod` is ⌘ on macOS and Ctrl elsewhere.
#[must_use]
pub fn key_cap(token: &str, mac: bool) -> String {
    let named = match (token, mac) {
        ("mod" | "meta", true) => "⌘",
        ("ctrl", true) => "⌃",
        ("alt", true) => "⌥",
        ("shift", true) => "⇧",
        ("mod" | "ctrl", false) => "Ctrl",
        ("meta", false) => "Super",
        ("alt", false) => "Alt",
        ("shift", false) => "Shift",
        (" " | "space", _) => "Space",
        ("enter", _) => "↵",
        ("escape", _) => "Esc",
        ("arrowup", _) => "↑",
        ("arrowdown", _) => "↓",
        ("arrowleft", _) => "←",
        ("arrowright", _) => "→",
        ("backspace", _) => "⌫",
        ("tab", _) => "Tab",
        _ => {
            let mut chars = token.chars();
            return chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            });
        }
    };
    named.to_owned()
}

/// The wire token a key cap stands for (the inverse of [`key_cap`], except that off macOS the
/// one Ctrl cap reads as `mod`, the modifier a recorded Ctrl chord holds).
#[must_use]
pub fn cap_token(cap: &str, mac: bool) -> String {
    let token = match (cap, mac) {
        ("⌘", true) | ("Ctrl", false) => "mod",
        ("⌘" | "Super", false) => "meta",
        ("⌃", _) | ("Ctrl", true) => "ctrl",
        ("⌥" | "Alt", _) => "alt",
        ("⇧" | "Shift", _) => "shift",
        ("Space", _) => " ",
        ("↵", _) => "enter",
        ("Esc", _) => "escape",
        ("↑", _) => "arrowup",
        ("↓", _) => "arrowdown",
        ("←", _) => "arrowleft",
        ("→", _) => "arrowright",
        ("⌫", _) => "backspace",
        _ => return cap.to_lowercase(),
    };
    token.to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tokens(list: &[&str]) -> Vec<String> {
        list.iter().map(|token| (*token).to_owned()).collect()
    }

    #[test]
    fn keys_parse_in_one_order_and_round_trip() {
        assert_eq!(parse_key("shift+mod+G"), tokens(&["mod", "shift", "g"]));
        assert_eq!(parse_key("mod++"), tokens(&["mod", "+"]));
        assert_eq!(parse_key("mod+="), tokens(&["mod", "="]));
        assert_eq!(parse_key("f6"), tokens(&["f6"]));
        assert_eq!(key_text(&parse_key("mod+shift+space")), "mod+shift+space");
        assert_eq!(
            key_cap("ctrl", false),
            key_cap("mod", false),
            "one Ctrl off macOS"
        );
        for mac in [true, false] {
            for token in ["mod", "alt", "shift", "enter", "arrowup", "k", " "] {
                assert_eq!(
                    cap_token(&key_cap(token, mac), mac),
                    token,
                    "{token} on mac={mac}"
                );
            }
        }
    }

    #[test]
    fn when_clauses_parenthesise_only_where_needed() {
        let id = |name: &str| json!({"type": "identifier", "name": name});
        let and = json!({"type": "and", "left": id("terminalFocus"), "right": {"type": "not", "node": id("isMac")}});
        assert_eq!(when_text(&and).as_deref(), Some("terminalFocus && !isMac"));
        let or = json!({"type": "or", "left": and, "right": id("a")});
        assert_eq!(
            when_text(&or).as_deref(),
            Some("terminalFocus && !isMac || a")
        );
        let nested = json!({"type": "and", "left": or, "right": id("b")});
        assert_eq!(
            when_text(&nested).as_deref(),
            Some("(terminalFocus && !isMac || a) && b")
        );
        let not = json!({"type": "not", "node": {"type": "or", "left": id("a"), "right": id("b")}});
        assert_eq!(when_text(&not).as_deref(), Some("!(a || b)"));
    }

    #[test]
    fn rows_pair_each_rule_with_its_default() {
        let rule = |command: &str, key: &str, modifiers: &[&str]| {
            let mut shortcut = json!({"key": key, "metaKey": false, "ctrlKey": false,
                "shiftKey": false, "altKey": false, "modKey": false});
            for modifier in modifiers {
                shortcut[format!("{modifier}Key")] = json!(true);
            }
            json!({"command": command, "shortcut": shortcut})
        };
        let rows = keybinding_rows(&[
            rule("sidebar.toggle", "b", &["mod"]),
            rule("chat.new", "n", &["mod"]),
            rule("chat.new", "o", &["mod", "shift"]),
            rule("terminal.toggle", "t", &["mod", "alt"]),
            rule("my.command", "x", &["ctrl"]),
        ]);
        assert_eq!(
            rows[0].keys, rows[0].default_keys,
            "a default stays a default"
        );
        assert_eq!(
            rows[2].default_keys,
            tokens(&["mod", "shift", "o"]),
            "by position"
        );
        assert_eq!(rows[3].keys, tokens(&["mod", "alt", "t"]));
        assert_eq!(
            rows[3].default_keys,
            tokens(&["mod", "j"]),
            "a rebound command"
        );
        assert!(rows[4].default_keys.is_empty(), "a command with no default");
    }
}
