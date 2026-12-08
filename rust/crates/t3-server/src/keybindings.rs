//! The keybindings resolver: `packages/shared/src/keybindings.ts` plus the persisted
//! `<stateDir>/keybindings.json` that `apps/server/src/keybindings.ts` reads and rewrites.
//!
//! The default table, the shortcut and `when` parsers, the compiler and the default merge are
//! `export-wave3c-goldens.ts`'s golden functions, so `golden/settings/keybindings.json` decides
//! every spelling. The persisted file is a top-level JSON array of entries; entries this build
//! cannot decode are kept verbatim so editing one shortcut does not drop the others.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use t3_contracts::js::js_trim;
use t3_shared::pure::atomic_write::write_file_string_atomically;

/// `MAX_KEYBINDINGS_COUNT` from `packages/contracts/src/keybindings.ts`.
pub const MAX_KEYBINDINGS_COUNT: usize = 256;
/// `MAX_KEYBINDING_VALUE_LENGTH` from `packages/contracts/src/keybindings.ts`.
pub const MAX_KEYBINDING_VALUE_LENGTH: usize = 64;
/// `MAX_KEYBINDING_WHEN_LENGTH` from `packages/contracts/src/keybindings.ts`.
pub const MAX_KEYBINDING_WHEN_LENGTH: usize = 256;
/// `MAX_WHEN_EXPRESSION_DEPTH` from `packages/shared/src/keybindings.ts`.
const MAX_WHEN_EXPRESSION_DEPTH: usize = 64;
/// The file `deriveServerPaths` names `keybindingsConfigPath`.
pub const KEYBINDINGS_FILE_NAME: &str = "keybindings.json";
/// The lock directory `withLock` creates beside the config file.
const KEYBINDINGS_LOCK_DIR_NAME: &str = ".lock";
/// How long `acquire_lock` waits for another writer before giving up.
const LOCK_ATTEMPTS: usize = 40;
/// The pause between two lock attempts.
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(25);
/// How old a lock directory may get before a writer treats its holder as gone.
const LOCK_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// `STATIC_KEYBINDING_COMMANDS` from `packages/contracts/src/keybindings.ts`.
///
/// `script.<id>.run` is the other half of `KeybindingCommand`; see [`is_keybinding_command`].
#[rustfmt::skip]
pub const STATIC_KEYBINDING_COMMANDS: &[&str] = &[
    "workspace.focusNext", "workspace.focusPrevious", "sidebar.toggle", "navigation.back",
    "navigation.forward", "terminal.toggle", "terminal.split", "terminal.splitVertical",
    "terminal.new", "terminal.close", "terminal.previous", "terminal.next",
    "rightPanel.toggle", "rightPanel.new", "threadPanel.toggle", "rightPanel.toggleMaximized",
    "rightPanel.close", "view.reopenClosed", "pullRequest.copyNumber", "diff.toggle",
    "preview.toggle", "preview.refresh", "preview.focusUrl", "preview.zoomIn",
    "preview.zoomOut", "preview.resetZoom", "preview.find", "commandPalette.toggle",
    "filePicker.toggle", "projectSearch.toggle", "usage.open", "theme.select",
    "appearance.cycle", "themeEditor.toggle", "composer.stash", "composer.sendAlternate",
    "composer.sendBackground", "composer.sendAndNewThread", "composer.dictation", "composer.host",
    "composer.cycleHost", "composer.effort", "composer.increaseEffort", "composer.decreaseEffort",
    "composer.mode", "composer.workspace", "composer.previousWorktree", "composer.branch",
    "chat.new", "chat.newLocal", "chat.newWithoutProject", "chat.find",
    "editor.openFavorite", "usage.cost", "usage.tokens", "usage.limits",
    "usage.period.day", "usage.period.week", "usage.period.month", "usage.period.quarter",
    "modelPicker.toggle", "modelPicker.previousProvider", "modelPicker.nextProvider", "modelPicker.jump.1",
    "modelPicker.jump.2", "modelPicker.jump.3", "modelPicker.jump.4", "modelPicker.jump.5",
    "modelPicker.jump.6", "modelPicker.jump.7", "modelPicker.jump.8", "modelPicker.jump.9",
    "thread.stop", "thread.steerQueuedMessage", "thread.editQueuedMessage", "thread.previous",
    "thread.next", "thread.copyReference", "thread.settle", "thread.pin",
    "thread.regenerateTitle", "thread.undo", "thread.jump.1", "thread.jump.2",
    "thread.jump.3", "thread.jump.4", "thread.jump.5", "thread.jump.6",
    "thread.jump.7", "thread.jump.8", "thread.jump.9",
];
/// `MAX_SCRIPT_ID_LENGTH` from `packages/contracts/src/keybindings.ts`, in UTF-16 units.
pub const MAX_SCRIPT_ID_LENGTH: usize = 24;
/// Whether `command` is a `KeybindingCommand`: a static command or `script.<id>.run`.
#[must_use]
pub fn is_keybinding_command(command: &str) -> bool {
    STATIC_KEYBINDING_COMMANDS.contains(&command)
        || command
            .strip_prefix("script.")
            .and_then(|rest| rest.strip_suffix(".run"))
            .is_some_and(is_script_id)
}

/// `Schema.NonEmptyString` with `MAX_SCRIPT_ID_LENGTH` and `/^[a-z0-9][a-z0-9-]*$/`.
fn is_script_id(id: &str) -> bool {
    id.encode_utf16().count() <= MAX_SCRIPT_ID_LENGTH
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && id
            .as_bytes()
            .first()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
}

/// One raw config entry: `KeybindingRule` from `packages/contracts/src/keybindings.ts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRule {
    /// The shortcut text.
    pub key: String,
    /// The command the shortcut runs.
    pub command: String,
    /// The context expression the shortcut is visible under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// A parsed shortcut, in `parseKeybindingShortcut`'s field order.
// reason: TS spells each modifier as one flag, so this struct mirrors the contract shape.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shortcut {
    /// The key token, with `space` spelled as `" "`.
    pub key: String,
    /// The `meta`/`cmd` modifier.
    pub meta_key: bool,
    /// The `control`/`ctrl` modifier.
    pub ctrl_key: bool,
    /// The `shift` modifier.
    pub shift_key: bool,
    /// The `alt`/`option` modifier.
    pub alt_key: bool,
    /// The `mod` modifier.
    pub mod_key: bool,
}

/// A parsed `when` expression, the AST `parseKeybindingWhenExpression` builds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WhenNode {
    /// An identifier token.
    Identifier {
        /// The identifier text.
        name: String,
    },
    /// A `!` prefix.
    Not {
        /// The negated node.
        node: Box<WhenNode>,
    },
    /// An `&&` conjunction.
    And {
        /// The left operand.
        left: Box<WhenNode>,
        /// The right operand.
        right: Box<WhenNode>,
    },
    /// An `||` disjunction.
    Or {
        /// The left operand.
        left: Box<WhenNode>,
        /// The right operand.
        right: Box<WhenNode>,
    },
}

/// One resolved rule: `ResolvedKeybindingRule`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedRule {
    /// The command the shortcut runs.
    pub command: String,
    /// The parsed shortcut.
    pub shortcut: Shortcut,
    /// The parsed `when` expression, absent when the rule has none.
    #[serde(rename = "whenAst", skip_serializing_if = "Option::is_none")]
    pub when_ast: Option<WhenNode>,
}

/// The resolved keybindings and config issues `server.getConfig` reports.
#[derive(Clone, Debug, PartialEq)]
pub struct KeybindingsState {
    /// The resolved rules, merged with the defaults.
    pub keybindings: Vec<ResolvedRule>,
    /// One issue per entry the config cannot decode.
    pub issues: Vec<Value>,
}

/// The failures of reading or writing the keybindings config.
#[derive(Debug, thiserror::Error)]
pub enum KeybindingsError {
    /// The config file could not be read, or its directory could not be prepared.
    #[error("failed to read keybindings config")]
    Read,
    /// The config file is not a JSON array.
    #[error("expected JSON array")]
    NotAnArray,
    /// The config file could not be written, or the config lock is held elsewhere.
    #[error("failed to write keybindings config")]
    Write,
}

impl KeybindingsError {
    /// The `KeybindingsConfigError` wire object the RPC failure carries.
    #[must_use]
    pub fn to_wire(&self, config_path: &Path) -> Value {
        json!({
            "_tag": "KeybindingsConfigParseError",
            "configPath": config_path.display().to_string(),
            "detail": self.to_string(),
        })
    }
}

/// The default table, `DEFAULT_KEYBINDINGS` from `packages/shared/src/keybindings.ts`.
///
/// `golden/settings/keybindings.json`'s `defaultRules` is this table; the test at the bottom of
/// this file compares them entry by entry.
#[rustfmt::skip]
pub const DEFAULT_RULES: &[(&str, &str, Option<&str>)] = &[
    ("mod+b", "sidebar.toggle", None),
    ("f6", "workspace.focusNext", None),
    ("shift+f6", "workspace.focusPrevious", None),
    ("mod+f6", "workspace.focusNext", None),
    ("mod+shift+f6", "workspace.focusPrevious", None),
    ("mod+[", "navigation.back", Some("!terminalFocus")),
    ("mod+]", "navigation.forward", Some("!terminalFocus")),
    ("mod+j", "terminal.toggle", None),
    ("mod+alt+b", "rightPanel.toggle", None),
    ("mod+alt+e", "rightPanel.toggleMaximized", None),
    ("mod+shift+b", "threadPanel.toggle", Some("!terminalFocus")),
    ("mod+t", "rightPanel.new", Some("rightPanelOpen && !terminalFocus")),
    ("mod+d", "terminal.split", Some("terminalFocus")),
    ("mod+shift+d", "terminal.splitVertical", Some("terminalFocus")),
    ("mod+shift+d", "composer.dictation", Some("!terminalFocus")),
    ("mod+n", "terminal.new", Some("terminalFocus")),
    ("mod+w", "terminal.close", Some("terminalFocus")),
    ("ctrl+alt+[", "terminal.previous", Some("terminalFocus && !isMac")),
    ("ctrl+alt+]", "terminal.next", Some("terminalFocus && !isMac")),
    ("mod+w", "rightPanel.close", Some("!terminalFocus")),
    ("mod+shift+t", "view.reopenClosed", None),
    ("mod+d", "diff.toggle", Some("!terminalFocus")),
    ("mod+shift+j", "preview.toggle", None),
    ("mod+r", "preview.refresh", Some("previewFocus")),
    ("mod+l", "preview.focusUrl", Some("previewFocus")),
    ("mod+=", "preview.zoomIn", Some("previewFocus")),
    ("mod++", "preview.zoomIn", Some("previewFocus")),
    ("mod+-", "preview.zoomOut", Some("previewFocus")),
    ("mod+0", "preview.resetZoom", Some("previewFocus")),
    ("mod+f", "preview.find", Some("previewFocus")),
    ("mod+k", "commandPalette.toggle", Some("!terminalFocus")),
    ("mod+p", "filePicker.toggle", Some("!terminalFocus")),
    ("mod+shift+f", "projectSearch.toggle", Some("!terminalFocus")),
    ("mod+u", "usage.open", Some("!terminalFocus")),
    ("mod+alt+a", "theme.select", Some("!terminalFocus")),
    ("mod+alt+shift+a", "appearance.cycle", Some("!terminalFocus")),
    ("mod+alt+shift+t", "themeEditor.toggle", None),
    ("mod+s", "composer.stash", Some("!terminalFocus")),
    ("mod+shift+enter", "thread.steerQueuedMessage", Some("!terminalFocus")),
    ("alt+arrowup", "thread.editQueuedMessage", Some("composerFocus")),
    ("mod+enter", "composer.sendAlternate", Some("composerFocus && turnRunning")),
    ("mod+enter", "composer.sendBackground", Some("composerFocus && draftThreadRoute")),
    ("mod+alt+enter", "composer.sendBackground", Some("composerFocus && draftThreadRoute")),
    ("mod+alt+enter", "composer.sendAndNewThread", Some("composerFocus && !draftThreadRoute")),
    ("mod+n", "chat.new", Some("!terminalFocus")),
    ("mod+shift+o", "chat.new", Some("!terminalFocus")),
    ("mod+shift+n", "chat.newLocal", Some("!terminalFocus")),
    ("mod+alt+n", "chat.newWithoutProject", Some("!terminalFocus")),
    ("mod+f", "chat.find", Some("!terminalFocus && !previewFocus")),
    ("mod+shift+m", "modelPicker.toggle", Some("!terminalFocus")),
    ("mod+shift+h", "composer.host", Some("!terminalFocus")),
    ("mod+shift+e", "composer.effort", Some("!terminalFocus")),
    ("mod+shift+a", "composer.mode", Some("!terminalFocus")),
    ("mod+shift+x", "composer.workspace", Some("!terminalFocus")),
    ("mod+shift+g", "composer.branch", Some("!terminalFocus")),
    ("mod+shift+l", "composer.previousWorktree", Some("!terminalFocus")),
    ("mod+shift+k", "pullRequest.copyNumber", Some("!terminalFocus")),
    ("mod+shift+arrowup", "modelPicker.previousProvider", Some("modelPickerOpen")),
    ("mod+shift+arrowdown", "modelPicker.nextProvider", Some("modelPickerOpen")),
    ("mod+o", "editor.openFavorite", None),
    ("mod+shift+[", "thread.previous", None),
    ("mod+shift+]", "thread.next", None),
    ("cmd+shift+[", "terminal.previous", Some("terminalFocus && isMac")),
    ("cmd+shift+]", "terminal.next", Some("terminalFocus && isMac")),
    ("mod+shift+c", "thread.copyReference", Some("!terminalFocus")),
    ("mod+shift+s", "thread.settle", Some("!terminalFocus")),
    ("mod+shift+p", "thread.pin", Some("!terminalFocus")),
    ("mod+z", "thread.undo", Some("!terminalFocus && !editableFocus")),
    ("mod+1", "thread.jump.1", Some("!modelPickerOpen && isDesktop")),
    ("mod+2", "thread.jump.2", Some("!modelPickerOpen && isDesktop")),
    ("mod+3", "thread.jump.3", Some("!modelPickerOpen && isDesktop")),
    ("mod+4", "thread.jump.4", Some("!modelPickerOpen && isDesktop")),
    ("mod+5", "thread.jump.5", Some("!modelPickerOpen && isDesktop")),
    ("mod+6", "thread.jump.6", Some("!modelPickerOpen && isDesktop")),
    ("mod+7", "thread.jump.7", Some("!modelPickerOpen && isDesktop")),
    ("mod+8", "thread.jump.8", Some("!modelPickerOpen && isDesktop")),
    ("mod+9", "thread.jump.9", Some("!modelPickerOpen && isDesktop")),
    ("mod+1", "modelPicker.jump.1", Some("modelPickerOpen && isDesktop")),
    ("mod+2", "modelPicker.jump.2", Some("modelPickerOpen && isDesktop")),
    ("mod+3", "modelPicker.jump.3", Some("modelPickerOpen && isDesktop")),
    ("mod+4", "modelPicker.jump.4", Some("modelPickerOpen && isDesktop")),
    ("mod+5", "modelPicker.jump.5", Some("modelPickerOpen && isDesktop")),
    ("mod+6", "modelPicker.jump.6", Some("modelPickerOpen && isDesktop")),
    ("mod+7", "modelPicker.jump.7", Some("modelPickerOpen && isDesktop")),
    ("mod+8", "modelPicker.jump.8", Some("modelPickerOpen && isDesktop")),
    ("mod+9", "modelPicker.jump.9", Some("modelPickerOpen && isDesktop")),
    ("c", "usage.cost", Some("usagePageOpen")),
    ("t", "usage.tokens", Some("usagePageOpen")),
    ("l", "usage.limits", Some("usagePageOpen")),
    ("mod+shift+1", "usage.period.day", Some("usagePageOpen")),
    ("mod+shift+2", "usage.period.week", Some("usagePageOpen")),
    ("mod+shift+3", "usage.period.month", Some("usagePageOpen")),
    ("mod+shift+4", "usage.period.quarter", Some("usagePageOpen")),
];

/// The default table as rules.
#[must_use]
pub fn default_rules() -> Vec<RawRule> {
    DEFAULT_RULES
        .iter()
        .map(|(key, command, when)| RawRule {
            key: (*key).to_owned(),
            command: (*command).to_owned(),
            when: when.map(str::to_owned),
        })
        .collect()
}

/// `DEFAULT_RESOLVED_KEYBINDINGS`: every default rule compiled.
#[must_use]
pub fn default_resolved() -> Vec<ResolvedRule> {
    compile_config(&default_rules())
}

/// `parseKeybindingShortcut`: `null` for a text no shortcut can carry.
#[must_use]
pub fn parse_shortcut(value: &str) -> Option<Shortcut> {
    let lowered = value.to_lowercase();
    let mut tokens: Vec<String> = lowered.split('+').map(js_trim).map(String::from).collect();
    let mut trailing_empty = 0usize;
    while tokens.last().is_some_and(String::is_empty) {
        tokens.pop();
        trailing_empty += 1;
    }
    if trailing_empty == 2 {
        tokens.push(String::from("+"));
    } else if trailing_empty != 0 {
        return None;
    }
    if tokens.is_empty() || tokens.iter().any(String::is_empty) {
        return None;
    }

    let mut key: Option<String> = None;
    let mut meta_key = false;
    let mut ctrl_key = false;
    let mut shift_key = false;
    let mut alt_key = false;
    let mut mod_key = false;
    for token in &tokens {
        match token.as_str() {
            "cmd" | "meta" => meta_key = true,
            "ctrl" | "control" => ctrl_key = true,
            "shift" => shift_key = true,
            "alt" | "option" => alt_key = true,
            "mod" => mod_key = true,
            other => {
                if key.is_some() || other.chars().any(is_js_whitespace) {
                    return None;
                }
                key = Some(normalize_key_token(other));
            }
        }
    }
    Some(Shortcut {
        key: key?,
        meta_key,
        ctrl_key,
        shift_key,
        alt_key,
        mod_key,
    })
}

/// `normalizeKeyToken`.
fn normalize_key_token(token: &str) -> String {
    match token {
        "space" => String::from(" "),
        "esc" => String::from("escape"),
        other => other.to_owned(),
    }
}

/// Whether a character matches the JS `/\s/` class closely enough for these parsers.
fn is_js_whitespace(candidate: char) -> bool {
    matches!(
        candidate,
        '\u{0009}'..='\u{000D}' | '\u{0020}' | '\u{0085}' | '\u{00A0}' | '\u{1680}'
    ) || char::is_whitespace(candidate)
        || matches!(
            candidate,
            '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
}

/// `parseKeybindingWhenExpression`: `null` for an expression the grammar cannot carry.
#[must_use]
pub fn parse_when(expression: &str) -> Option<WhenNode> {
    if expression.encode_utf16().count() > MAX_KEYBINDING_WHEN_LENGTH {
        return None;
    }
    let tokens = tokenize_when(expression)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = WhenParser { tokens, index: 0 };
    let ast = parser.parse_or(0)?;
    if parser.index != parser.tokens.len() {
        return None;
    }
    Some(ast)
}

/// One `when` token.
#[derive(Clone, Debug, PartialEq, Eq)]
enum WhenToken {
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `!`.
    Not,
    /// `(`.
    LeftParen,
    /// `)`.
    RightParen,
    /// An identifier.
    Identifier(String),
}

/// `tokenizeWhenExpression`: `null` for a character no token can start.
fn tokenize_when(expression: &str) -> Option<Vec<WhenToken>> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens: Vec<WhenToken> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let current = chars[index];
        if is_js_whitespace(current) {
            index += 1;
            continue;
        }
        if current == '&' && chars.get(index + 1) == Some(&'&') {
            tokens.push(WhenToken::And);
            index += 2;
            continue;
        }
        if current == '|' && chars.get(index + 1) == Some(&'|') {
            tokens.push(WhenToken::Or);
            index += 2;
            continue;
        }
        match current {
            '!' => {
                tokens.push(WhenToken::Not);
                index += 1;
            }
            '(' => {
                tokens.push(WhenToken::LeftParen);
                index += 1;
            }
            ')' => {
                tokens.push(WhenToken::RightParen);
                index += 1;
            }
            _ => {
                let name = read_identifier(&chars[index..])?;
                index += name.chars().count();
                tokens.push(WhenToken::Identifier(name));
            }
        }
    }
    Some(tokens)
}

/// `/^[A-Za-z_][A-Za-z0-9_.-]*/` anchored at the head of `chars`.
fn read_identifier(chars: &[char]) -> Option<String> {
    let head = *chars.first()?;
    if !head.is_ascii_alphabetic() && head != '_' {
        return None;
    }
    let mut name = String::new();
    for candidate in chars {
        if candidate.is_ascii_alphanumeric() || matches!(candidate, '_' | '.' | '-') {
            name.push(*candidate);
        } else {
            break;
        }
    }
    Some(name)
}

/// The recursive-descent half of `parseKeybindingWhenExpression`.
struct WhenParser {
    tokens: Vec<WhenToken>,
    index: usize,
}

impl WhenParser {
    /// The token at the cursor, if there is one.
    fn peek(&self) -> Option<&WhenToken> {
        self.tokens.get(self.index)
    }

    /// `parseOr`.
    fn parse_or(&mut self, depth: usize) -> Option<WhenNode> {
        let mut left = self.parse_and(depth)?;
        while self.peek() == Some(&WhenToken::Or) {
            self.index += 1;
            let right = self.parse_and(depth)?;
            left = WhenNode::Or {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    /// `parseAnd`.
    fn parse_and(&mut self, depth: usize) -> Option<WhenNode> {
        let mut left = self.parse_unary(depth)?;
        while self.peek() == Some(&WhenToken::And) {
            self.index += 1;
            let right = self.parse_unary(depth)?;
            left = WhenNode::And {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    /// `parseUnary`: the leading `!` tokens, then the operand.
    fn parse_unary(&mut self, depth: usize) -> Option<WhenNode> {
        let mut not_count = 0usize;
        while self.peek() == Some(&WhenToken::Not) {
            self.index += 1;
            not_count += 1;
            if not_count > MAX_WHEN_EXPRESSION_DEPTH {
                return None;
            }
        }
        let mut node = self.parse_primary(depth)?;
        for _ in 0..not_count {
            node = WhenNode::Not {
                node: Box::new(node),
            };
        }
        Some(node)
    }

    /// `parsePrimary`: an identifier or a parenthesized expression.
    fn parse_primary(&mut self, depth: usize) -> Option<WhenNode> {
        if depth > MAX_WHEN_EXPRESSION_DEPTH {
            return None;
        }
        match self.peek()?.clone() {
            WhenToken::Identifier(name) => {
                self.index += 1;
                Some(WhenNode::Identifier { name: name.clone() })
            }
            WhenToken::LeftParen => {
                self.index += 1;
                let inner = self.parse_or(depth + 1)?;
                if self.peek() != Some(&WhenToken::RightParen) {
                    return None;
                }
                self.index += 1;
                Some(inner)
            }
            _ => None,
        }
    }
}

/// `encodeShortcut`: `None` for a key no key string can carry.
#[must_use]
pub fn encode_shortcut(shortcut: &Shortcut) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if shortcut.mod_key {
        parts.push(String::from("mod"));
    }
    if shortcut.meta_key {
        parts.push(String::from("meta"));
    }
    if shortcut.ctrl_key {
        parts.push(String::from("ctrl"));
    }
    if shortcut.alt_key {
        parts.push(String::from("alt"));
    }
    if shortcut.shift_key {
        parts.push(String::from("shift"));
    }
    if shortcut.key.is_empty() {
        return None;
    }
    if shortcut.key != "+" && shortcut.key.contains('+') {
        return None;
    }
    parts.push(if shortcut.key == " " {
        String::from("space")
    } else {
        shortcut.key.clone()
    });
    Some(parts.join("+"))
}

/// `encodeWhenAst`.
#[must_use]
pub fn encode_when(node: &WhenNode) -> String {
    match node {
        WhenNode::Identifier { name } => name.clone(),
        WhenNode::Not { node: inner } => format!("!({})", encode_when(inner)),
        WhenNode::And { left, right } => {
            format!("({} && {})", encode_when(left), encode_when(right))
        }
        WhenNode::Or { left, right } => {
            format!("({} || {})", encode_when(left), encode_when(right))
        }
    }
}

/// `keybindingRuleIdentity`: two spellings of the same rule share one identity, so a
/// `replace` target found in a hand-edited file still matches the saved entry.
#[must_use]
pub fn rule_identity(rule: &RawRule) -> String {
    let key = parse_shortcut(&rule.key)
        .and_then(|shortcut| encode_shortcut(&shortcut))
        .unwrap_or_else(|| rule.key.clone());
    let when = rule
        .when
        .as_ref()
        .map(|when| parse_when(when).map_or_else(|| when.clone(), |node| encode_when(&node)));
    json!([rule.command, key, when]).to_string()
}

/// Whether two rules are the same rule.
#[must_use]
pub fn is_same_rule(left: &RawRule, right: &RawRule) -> bool {
    rule_identity(left) == rule_identity(right)
}

/// `compileResolvedKeybindingRule`: `None` when the key or the `when` cannot be parsed.
#[must_use]
pub fn compile_rule(rule: &RawRule) -> Option<ResolvedRule> {
    let shortcut = parse_shortcut(&rule.key)?;
    match &rule.when {
        Some(when) => Some(ResolvedRule {
            command: rule.command.clone(),
            shortcut,
            when_ast: Some(parse_when(when)?),
        }),
        None => Some(ResolvedRule {
            command: rule.command.clone(),
            shortcut,
            when_ast: None,
        }),
    }
}

/// `compileResolvedKeybindingsConfig`: the decodable rules, the last `MAX_KEYBINDINGS_COUNT`.
#[must_use]
pub fn compile_config(rules: &[RawRule]) -> Vec<ResolvedRule> {
    let compiled: Vec<ResolvedRule> = rules.iter().filter_map(compile_rule).collect();
    let skipped = compiled.len().saturating_sub(MAX_KEYBINDINGS_COUNT);
    compiled[skipped..].to_vec()
}

/// `mergeWithDefaultKeybindings`: a custom rule replaces every inherited default for its command.
#[must_use]
pub fn merge_with_defaults(custom: &[ResolvedRule]) -> Vec<ResolvedRule> {
    if custom.is_empty() {
        return default_resolved();
    }
    let overridden: Vec<&str> = custom.iter().map(|rule| rule.command.as_str()).collect();
    let mut merged: Vec<ResolvedRule> = default_resolved()
        .into_iter()
        .filter(|rule| !overridden.contains(&rule.command.as_str()))
        .chain(custom.iter().cloned())
        .collect();
    let skipped = merged.len().saturating_sub(MAX_KEYBINDINGS_COUNT);
    if skipped > 0 {
        merged = merged.split_off(skipped);
    }
    merged
}

/// One entry of the config file, kept verbatim so an undecodable entry survives an edit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// The JSON value as written.
    value: Value,
    /// The decoded rule, when the entry is one this build understands.
    rule: Option<RawRule>,
}

/// `decodeKeybindingRuleExit` plus `decodeResolvedKeybindingFromConfigExit`, as the writable
/// loader uses them: an entry only counts when both succeed.
fn decode_entry(entry: &Value) -> Option<RawRule> {
    let object = entry.as_object()?;
    let key = decode_key(object.get("key")?, MAX_KEYBINDING_VALUE_LENGTH)?;
    let command = decode_key(object.get("command")?, MAX_KEYBINDING_VALUE_LENGTH)?;
    let when = match object.get("when") {
        None | Some(Value::Null) => None,
        Some(Value::String(when)) => Some(decode_key_text(when, MAX_KEYBINDING_WHEN_LENGTH)?),
        Some(_) => return None,
    };
    let rule = RawRule { key, command, when };
    compile_rule(&rule)?;
    Some(rule)
}

/// A non-empty string of at most `limit` UTF-16 units, trimmed like `TrimmedString` decodes it.
fn decode_key(value: &Value, limit: usize) -> Option<String> {
    decode_key_text(value.as_str()?, limit)
}

/// The same check over an already-unwrapped string.
fn decode_key_text(text: &str, limit: usize) -> Option<String> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() || trimmed.encode_utf16().count() > limit {
        return None;
    }
    Some(String::from(trimmed))
}

/// What reading the config file found.
pub(crate) enum ConfigRead {
    /// No file yet: an empty config.
    Missing,
    /// A file that is not a JSON array.
    Malformed,
    /// The entries the file holds.
    Entries(Vec<Entry>),
}

/// Reads `<stateDir>/keybindings.json` into entries.
fn read_config(path: &Path) -> ConfigRead {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return ConfigRead::Missing,
        Err(_) => return ConfigRead::Malformed,
    };
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(_) => return ConfigRead::Malformed,
    };
    match parsed.as_array() {
        Some(entries) => ConfigRead::Entries(
            entries
                .iter()
                .map(|value| Entry {
                    rule: decode_entry(value),
                    value: value.clone(),
                })
                .collect(),
        ),
        None => ConfigRead::Malformed,
    }
}

/// The entries a write starts from: a missing file is empty, a malformed one is an error.
fn read_entries(path: &Path) -> Result<Vec<Entry>, KeybindingsError> {
    match read_config(path) {
        ConfigRead::Missing => Ok(Vec::new()),
        ConfigRead::Malformed => Err(KeybindingsError::NotAnArray),
        ConfigRead::Entries(entries) => Ok(entries),
    }
}

/// Writes `entries` to `path` as pretty JSON, atomically; the caller holds the config lock.
fn write_entries_locked(path: &Path, entries: &[Entry]) -> Result<(), KeybindingsError> {
    let values: Vec<&Value> = entries.iter().map(|entry| &entry.value).collect();
    let encoded = serde_json::to_string_pretty(&values).map_err(|_| KeybindingsError::Write)?;
    write_file_string_atomically(path, &format!("{encoded}\n")).map_err(|_| KeybindingsError::Write)
}

/// The `<config>.lock` path `FileSystem.withLock` creates beside the file.
fn lock_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}{KEYBINDINGS_LOCK_DIR_NAME}", path.display()))
}

/// The `<config>.lock` directory held for the whole read-modify-write of one config edit.
///
/// A directory left behind by a writer that died is removed once it is older than
/// [`LOCK_STALE_AFTER`], so a crash cannot wedge the config forever.
struct ConfigLock {
    /// The lock directory the guard removes when it drops.
    path: PathBuf,
}

impl ConfigLock {
    /// Creates the lock directory, waiting for a live holder and recovering a stale one.
    fn acquire(path: &Path) -> Result<Self, KeybindingsError> {
        // The lock directory is created before the file, so the config's directory has to exist.
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or(KeybindingsError::Write)?;
        std::fs::create_dir_all(directory).map_err(|_| KeybindingsError::Write)?;
        let lock_path = lock_path(path);
        let mut recovered = false;
        for _ in 0..LOCK_ATTEMPTS {
            // `create_dir` (not `_all`) fails when another holder already made the directory.
            match std::fs::create_dir(&lock_path) {
                Ok(()) => return Ok(Self { path: lock_path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !recovered && is_stale_lock(&lock_path) && remove_stale_lock(&lock_path) {
                        recovered = true;
                        continue;
                    }
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(_) => return Err(KeybindingsError::Write),
            }
        }
        Err(KeybindingsError::Write)
    }
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

/// Whether the lock directory has not been touched for [`LOCK_STALE_AFTER`].
fn is_stale_lock(lock_path: &Path) -> bool {
    std::fs::metadata(lock_path).is_ok_and(|metadata| {
        metadata.modified().is_ok_and(|modified| {
            std::time::SystemTime::now()
                .duration_since(modified)
                .is_ok_and(|age| age > LOCK_STALE_AFTER)
        })
    })
}

/// Removes a stale lock directory, answering whether it was removed.
fn remove_stale_lock(lock_path: &Path) -> bool {
    std::fs::remove_dir(lock_path).is_ok()
}

/// The `server.upsertKeybinding` / `server.removeKeybinding` store over one config file.
///
/// One async mutex serializes two concurrent upserts, the way `upsertSemaphore.withPermits(1)`
/// does; the lock directory beside the file covers a second server process.
#[derive(Clone)]
pub struct KeybindingsStore {
    path: PathBuf,
    write: Arc<tokio::sync::Mutex<()>>,
}

impl KeybindingsStore {
    /// Builds a store over `<stateDir>/keybindings.json`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            write: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// The config file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The resolved state `server.getConfig` reports: a broken config is one issue, so it can
    /// never take the server's config down.
    #[must_use]
    pub fn state(&self) -> KeybindingsState {
        state_from_config(read_config(&self.path))
    }

    /// Replaces the entry with `replace`'s identity or the incoming rule's, then appends the
    /// incoming rule; the result is what `server.upsertKeybinding` answers with.
    ///
    /// # Errors
    /// [`KeybindingsError`] when the config is malformed, or the file or lock cannot be written.
    pub async fn upsert(
        &self,
        rule: &RawRule,
        replace: Option<&RawRule>,
    ) -> Result<KeybindingsState, KeybindingsError> {
        let _guard = self.write.lock().await;
        let rule = rule.clone();
        let identity = rule_identity(&rule);
        let replaced = replace.map(rule_identity);
        edit_locked(self.path.clone(), move |path, entries| {
            let mut retained: Vec<Entry> = entries
                .into_iter()
                .filter(|entry| match &entry.rule {
                    None => true,
                    Some(existing) => {
                        replaced.as_ref() != Some(&rule_identity(existing))
                            && rule_identity(existing) != identity
                    }
                })
                .collect();
            let skipped = retained
                .len()
                .saturating_sub(MAX_KEYBINDINGS_COUNT.saturating_sub(1));
            if skipped > 0 {
                retained = retained.split_off(skipped);
            }
            retained.push(Entry {
                rule: Some(rule.clone()),
                value: json!(rule),
            });
            write_entries_locked(path, &retained)?;
            Ok(state_from_entries(&retained))
        })
        .await
    }

    /// Drops the entry with `target`'s identity, keeping every entry the build cannot decode.
    ///
    /// # Errors
    /// [`KeybindingsError`] when the config is malformed, or the file or lock cannot be written.
    pub async fn remove(&self, target: &RawRule) -> Result<KeybindingsState, KeybindingsError> {
        let _guard = self.write.lock().await;
        let identity = rule_identity(target);
        edit_locked(self.path.clone(), move |path, entries| {
            let retained: Vec<Entry> = entries
                .into_iter()
                .filter(|entry| match &entry.rule {
                    None => true,
                    Some(existing) => rule_identity(existing) != identity,
                })
                .collect();
            write_entries_locked(path, &retained)?;
            Ok(state_from_entries(&retained))
        })
        .await
    }
}

/// The whole lock, read, modify and write of one config edit, off the async runtime.
async fn edit_locked(
    path: PathBuf,
    edit: impl FnOnce(&Path, Vec<Entry>) -> Result<KeybindingsState, KeybindingsError> + Send + 'static,
) -> Result<KeybindingsState, KeybindingsError> {
    match tokio::task::spawn_blocking(move || {
        let _lock = ConfigLock::acquire(&path)?;
        edit(&path, read_entries(&path)?)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => Err(KeybindingsError::Write),
    }
}

/// The resolved state `loadRuntimeCustomKeybindingsConfig` reports for `entries`.
#[must_use]
fn state_from_entries(entries: &[Entry]) -> KeybindingsState {
    let mut issues: Vec<Value> = Vec::new();
    let mut rules: Vec<RawRule> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match &entry.rule {
            Some(rule) => rules.push(rule.clone()),
            None => issues.push(json!({
                "kind": "keybindings.invalid-entry",
                "index": index,
                "message": "The configured keybinding entry is invalid.",
            })),
        }
    }
    KeybindingsState {
        keybindings: merge_with_defaults(&compile_config(&rules)),
        issues,
    }
}

/// The resolved state `loadRuntimeCustomKeybindingsConfig` reports for what the file holds:
/// a malformed config falls back to the defaults plus one issue, never an empty table.
#[must_use]
pub(crate) fn state_from_config(read: ConfigRead) -> KeybindingsState {
    match read {
        ConfigRead::Missing => KeybindingsState {
            keybindings: default_resolved(),
            issues: Vec::new(),
        },
        ConfigRead::Malformed => KeybindingsState {
            keybindings: default_resolved(),
            issues: vec![json!({
                "kind": "keybindings.malformed-config",
                "message": "expected JSON array",
            })],
        },
        ConfigRead::Entries(entries) => state_from_entries(&entries),
    }
}

/// The resolved state of a config file, for `server.getConfig`.
#[must_use]
pub fn read_state(path: &Path) -> KeybindingsState {
    state_from_config(read_config(path))
}

/// The resolved rules and the config issues as wire values, in `server.getConfig`'s field order.
#[must_use]
pub fn state_wire(state: &KeybindingsState) -> (Vec<Value>, Vec<Value>) {
    (
        state
            .keybindings
            .iter()
            .filter_map(|rule| serde_json::to_value(rule).ok())
            .collect(),
        state.issues.clone(),
    )
}

#[cfg(test)]
mod tests {
    // reason: the golden fixture is the spec; a mismatch must panic with the case in the message.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{
        KeybindingsStore, MAX_KEYBINDINGS_COUNT, RawRule, STATIC_KEYBINDING_COMMANDS, Shortcut,
        WhenNode, compile_config, compile_rule, default_resolved, default_rules, encode_shortcut,
        encode_when, is_keybinding_command, is_same_rule, is_stale_lock, lock_path,
        merge_with_defaults, parse_shortcut, parse_when, rule_identity,
    };
    use serde_json::{Value, json};

    /// `golden/settings/keybindings.json`, exported by `export-wave3c-goldens.ts`.
    const FIXTURE: &str = include_str!("../../../golden/settings/keybindings.json");

    /// The fixture as a parsed value.
    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("the keybindings golden fixture parses")
    }

    /// The wire value of the default table, in the fixture's key order.
    fn wire_default_rules() -> Value {
        serde_json::to_value(default_rules()).expect("the default rules serialize")
    }

    /// A fixture output as an `Option`: JSON `null` means the parser returned `null`.
    fn non_null(value: &Value) -> Option<Value> {
        if value.is_null() {
            None
        } else {
            Some(value.clone())
        }
    }

    /// Every `shortcuts` case of the fixture reproduces byte for byte, with the case in the
    /// message.
    #[test]
    fn every_shortcut_case_matches_the_fixture() {
        let fixture = fixture();
        let cases = fixture["shortcuts"].as_array().expect("shortcut cases");
        assert!(!cases.is_empty(), "the fixture has shortcut cases");
        for case in cases {
            let input = case["input"].as_str().expect("a shortcut input");
            let expected = &case["output"];
            let parsed = parse_shortcut(input).map(|shortcut| json!(shortcut));
            assert_eq!(
                parsed,
                non_null(expected),
                "shortcut case {input:?} must match the fixture"
            );
        }
    }

    /// Every `whens` case of the fixture reproduces byte for byte.
    #[test]
    fn every_when_case_matches_the_fixture() {
        let fixture = fixture();
        let cases = fixture["whens"].as_array().expect("when cases");
        assert!(!cases.is_empty(), "the fixture has when cases");
        for case in cases {
            let input = case["input"].as_str().expect("a when input");
            let expected = &case["output"];
            let parsed = parse_when(input).map(|node| json!(node));
            assert_eq!(
                parsed,
                non_null(expected),
                "when case {input:?} must match the fixture"
            );
        }
    }

    /// Every `rules` case of the fixture reproduces byte for byte.
    #[test]
    fn every_rule_case_matches_the_fixture() {
        let fixture = fixture();
        let cases = fixture["rules"].as_array().expect("rule cases");
        assert!(!cases.is_empty(), "the fixture has rule cases");
        for case in cases {
            let input = case["input"].as_object().expect("a rule input");
            let rule = RawRule {
                key: input["key"].as_str().expect("a rule key").to_owned(),
                command: input["command"]
                    .as_str()
                    .expect("a rule command")
                    .to_owned(),
                when: input.get("when").and_then(Value::as_str).map(String::from),
            };
            let expected = &case["output"];
            let parsed = compile_rule(&rule).map(|compiled| json!(compiled));
            assert_eq!(
                parsed,
                non_null(expected),
                "rule case {:?} must match the fixture",
                case["input"]
            );
        }
    }

    /// The embedded default table equals the fixture's `defaultRules`, entry for entry.
    #[test]
    fn default_rules_match_the_fixture() {
        let fixture = fixture();
        let expected = wire_default_rules();
        assert_eq!(expected, fixture["defaultRules"], "the default rules table");
        assert_eq!(
            fixture["defaultRules"]
                .as_array()
                .expect("default rules")
                .len(),
            default_rules().len(),
            "the default rule count"
        );
        assert_eq!(
            fixture["maxKeybindingsCount"]
                .as_u64()
                .expect("a max count"),
            MAX_KEYBINDINGS_COUNT as u64,
            "the max keybinding count"
        );
    }

    /// Compiling the default table reproduces the fixture's `defaultResolved`.
    #[test]
    fn default_resolved_matches_the_fixture() {
        let fixture = fixture();
        assert_eq!(
            json!(default_resolved()),
            fixture["defaultResolved"],
            "the resolved default table"
        );
    }

    /// Every `merges` case reproduces the fixture's resolved rules and merged output.
    #[test]
    fn every_merge_case_matches_the_fixture() {
        let fixture = fixture();
        let cases = fixture["merges"].as_array().expect("merge cases");
        assert!(!cases.is_empty(), "the fixture has merge cases");
        for case in cases {
            let input = case["input"].as_array().expect("a merge input");
            let rules: Vec<RawRule> = input
                .iter()
                .map(|entry| RawRule {
                    key: entry["key"].as_str().expect("a merge key").to_owned(),
                    command: entry["command"]
                        .as_str()
                        .expect("a merge command")
                        .to_owned(),
                    when: entry.get("when").and_then(Value::as_str).map(String::from),
                })
                .collect();
            let resolved = compile_config(&rules);
            assert_eq!(
                json!(resolved),
                case["resolved"],
                "merge case {input:?} resolves like the fixture"
            );
            assert_eq!(
                json!(merge_with_defaults(&resolved)),
                case["output"],
                "merge case {input:?} merges like the fixture"
            );
        }
    }

    /// Two spellings of one rule share an identity; a different `when` does not.
    #[test]
    fn rule_identity_compares_parsed_forms() {
        let left = RawRule {
            key: String::from("cmd+k"),
            command: String::from("commandPalette.toggle"),
            when: None,
        };
        let right = RawRule {
            key: String::from("meta+k"),
            command: String::from("commandPalette.toggle"),
            when: None,
        };
        assert!(is_same_rule(&left, &right), "cmd+k and meta+k are one rule");
        let spaced = RawRule {
            key: String::from("mod+shift+a"),
            command: String::from("terminal.toggle"),
            when: Some(String::from("a&&b")),
        };
        let spaced_right = RawRule {
            key: String::from("MOD+SHIFT+A"),
            command: String::from("terminal.toggle"),
            when: Some(String::from("a && b")),
        };
        assert!(
            is_same_rule(&spaced, &spaced_right),
            "the encoded shortcut and when decide the identity"
        );
        assert_eq!(
            rule_identity(&spaced),
            String::from("[\"terminal.toggle\",\"mod+shift+a\",\"(a && b)\"]"),
            "the identity spelling"
        );
        assert_eq!(
            encode_shortcut(&Shortcut {
                key: String::from(" "),
                meta_key: false,
                ctrl_key: false,
                shift_key: true,
                alt_key: false,
                mod_key: true,
            })
            .as_deref(),
            Some("mod+shift+space"),
            "the space key encodes as space"
        );
        assert_eq!(
            encode_when(&WhenNode::Not {
                node: Box::new(WhenNode::Identifier {
                    name: String::from("terminalFocus"),
                }),
            }),
            String::from("!(terminalFocus)"),
            "a negation encodes with parentheses"
        );
    }

    /// An entry that is not a string key with a non-empty command is reported at its index, and
    /// an undecodable entry survives a rewrite of another shortcut.
    #[tokio::test]
    async fn an_invalid_entry_is_reported_and_kept_on_rewrite() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let path = dir.path().join("keybindings.json");
        std::fs::write(
            &path,
            r#"[{"key":"mod+k","command":"commandPalette.toggle"},{"command":"no.key"},{"key":"","command":"x"}]"#,
        )
        .expect("the config is written");
        let state = KeybindingsStore::new(path.clone()).state();
        assert_eq!(
            state.issues.len(),
            2,
            "both undecodable entries are reported: {:?}",
            state.issues
        );
        assert_eq!(state.issues[0]["kind"], json!("keybindings.invalid-entry"));
        assert_eq!(state.issues[0]["index"], json!(1), "the first bad index");
        assert_eq!(state.issues[1]["index"], json!(2), "the second bad index");
        assert_eq!(
            state
                .keybindings
                .iter()
                .filter(|rule| rule.command == "commandPalette.toggle")
                .count(),
            1,
            "the decodable entry resolves"
        );

        let updated = KeybindingsStore::new(path.clone())
            .upsert(
                &RawRule {
                    key: String::from("mod+shift+l"),
                    command: String::from("logs.toggle"),
                    when: None,
                },
                None,
            )
            .await
            .expect("the upsert writes");
        assert!(
            updated
                .keybindings
                .iter()
                .any(|rule| rule.command == "logs.toggle"),
            "the new rule resolves"
        );
        let written = std::fs::read_to_string(&path).expect("the config was rewritten");
        assert!(
            written.contains("\"command\": \"no.key\""),
            "the undecodable entry is kept verbatim: {written}"
        );
        assert!(written.ends_with("]\n"), "pretty JSON ends with a newline");

        let removed = KeybindingsStore::new(path.clone())
            .remove(&RawRule {
                key: String::from("shift+mod+l"),
                command: String::from("logs.toggle"),
                when: None,
            })
            .await
            .expect("the remove writes");
        assert!(
            !removed
                .keybindings
                .iter()
                .any(|rule| rule.command == "logs.toggle"),
            "the rule is gone after a remove"
        );
        let written = std::fs::read_to_string(&path).expect("the config was rewritten");
        assert!(
            !written.contains("logs.toggle"),
            "the removed entry is off disk: {written}"
        );
    }

    /// A `replace` target drops the entry its parsed identity names; a different one appends.
    #[tokio::test]
    async fn an_upsert_replaces_by_identity() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let path = dir.path().join("keybindings.json");
        std::fs::write(&path, r#"[{"key":"cmd+j","command":"terminal.toggle"}]"#)
            .expect("the config is written");
        let store = KeybindingsStore::new(path.clone());
        let incoming = || RawRule {
            key: String::from("mod+shift+j"),
            command: String::from("terminal.toggle"),
            when: None,
        };
        let target = |key: &str| RawRule {
            key: key.to_owned(),
            command: String::from("terminal.toggle"),
            when: None,
        };

        // A replace target that is another rule leaves the saved entry alone.
        let appended = store
            .upsert(&incoming(), Some(&target("ctrl+j")))
            .await
            .expect("the upsert writes");
        assert_eq!(
            appended
                .keybindings
                .iter()
                .filter(|rule| rule.command == "terminal.toggle")
                .count(),
            2,
            "the saved rule and the new one both resolve"
        );

        // `meta+j` is another spelling of the saved `cmd+j`, so it drops it even though the new
        // rule carries a different shortcut.
        let replaced = store
            .upsert(&incoming(), Some(&target("meta+j")))
            .await
            .expect("the upsert writes");
        assert_eq!(
            replaced
                .keybindings
                .iter()
                .filter(|rule| rule.command == "terminal.toggle")
                .count(),
            1,
            "the replaced rule is gone"
        );
        let written = std::fs::read_to_string(&path).expect("the config was rewritten");
        assert_eq!(
            written.matches("terminal.toggle").count(),
            1,
            "the replaced entry is off disk: {written}"
        );
        assert!(
            written.contains("mod+shift+j"),
            "the incoming rule is the one saved: {written}"
        );
    }

    /// A config that is not an array is one malformed-config issue over the full default table,
    /// while a missing one resolves to the defaults with no issue.
    #[tokio::test]
    async fn a_non_array_config_is_one_malformed_issue() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let path = dir.path().join("keybindings.json");
        let store = KeybindingsStore::new(path.clone());
        assert_eq!(
            store.state().keybindings.len(),
            default_resolved().len(),
            "a missing config resolves to the defaults"
        );
        assert!(
            store.state().issues.is_empty(),
            "a missing config raises no issue"
        );
        std::fs::write(&path, r#"{"rules":[]}"#).expect("the config is written");
        let state = store.state();
        assert_eq!(
            state.keybindings,
            default_resolved(),
            "a malformed config falls back to every default binding"
        );
        assert_eq!(
            state.issues,
            vec![json!({
                "kind": "keybindings.malformed-config",
                "message": "expected JSON array",
            })],
            "the malformed config is one issue"
        );
        assert!(
            store
                .upsert(
                    &RawRule {
                        key: String::from("mod+k"),
                        command: String::from("commandPalette.toggle"),
                        when: None,
                    },
                    None,
                )
                .await
                .is_err(),
            "a malformed config refuses a rewrite"
        );
    }

    /// A config that is not JSON at all is the same one malformed-config issue over the defaults.
    #[tokio::test]
    async fn a_config_that_is_not_json_is_one_malformed_issue_over_the_defaults() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let path = dir.path().join("keybindings.json");
        std::fs::write(&path, "not json at all").expect("the config is written");
        let state = KeybindingsStore::new(path.clone()).state();
        assert_eq!(
            state.keybindings.len(),
            93,
            "every default binding survives a malformed config"
        );
        assert_eq!(
            state.issues,
            vec![json!({
                "kind": "keybindings.malformed-config",
                "message": "expected JSON array",
            })],
            "one malformed-config issue"
        );
    }

    /// A lock directory left behind by a writer that died is recovered, and the upsert succeeds.
    #[tokio::test]
    async fn a_stale_lock_directory_is_recovered() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let path = dir.path().join("keybindings.json");
        let held = lock_path(&path);
        std::fs::create_dir(&held).expect("the stale lock");
        assert!(
            !is_stale_lock(&held),
            "a lock taken a moment ago is not stale"
        );
        let stale = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(60))
            .expect("a time in the past");
        std::fs::File::open(&held)
            .expect("the lock directory")
            .set_modified(stale)
            .expect("the stale lock mtime");
        assert!(is_stale_lock(&held), "a lock aged 60s is stale");
        let recovered = KeybindingsStore::new(path.clone())
            .upsert(
                &RawRule {
                    key: String::from("mod+k"),
                    command: String::from("commandPalette.toggle"),
                    when: None,
                },
                None,
            )
            .await
            .expect("a stale lock does not wedge the config");
        assert_eq!(
            recovered
                .keybindings
                .iter()
                .filter(|rule| rule.command == "commandPalette.toggle")
                .count(),
            1,
            "the saved rule replaces its inherited default"
        );
        assert!(!held.exists(), "the recovered lock is dropped again");
    }

    /// Every `KeybindingCommand` the contract accepts is one this build accepts too.
    #[test]
    fn every_static_command_and_script_run_is_a_valid_command() {
        let mut checked = 0usize;
        for command in STATIC_KEYBINDING_COMMANDS {
            assert!(
                is_keybinding_command(command),
                "the static command {command}"
            );
            checked += 1;
        }
        for command in ["script.build-1.run", "script.a.run"] {
            assert!(
                is_keybinding_command(command),
                "the script command {command}"
            );
            checked += 1;
        }
        assert_eq!(checked, STATIC_KEYBINDING_COMMANDS.len() + 2);
        for command in [
            "totally.fake.command",
            "",
            "script..run",
            "script.Build.run",
            "script.build.run.run",
            "script.",
            &format!("script.{}.run", "a".repeat(25)),
        ] {
            assert!(
                !is_keybinding_command(command),
                "{command} is not a command this build knows"
            );
        }
    }
}
