//! The keybindings editor: every command's chord, searchable and filtered by category, with
//! conflicts called out, recording a new chord in place, and a broken config file reported
//! without losing the defaults.

use rune::{Cursor, El, ScrollSpec, TextEdit, Transition, col, row, text};

use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{
    self, Badge, Bind, KEYBOARD, Tone, action_button, badge, banner, fade, group, heading,
};
use crate::view::{ButtonLook, glyph, icon_button};
use crate::{icons, motion};

/// A group of commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Every command (a filter only).
    All,
    /// Moving around the app.
    Navigation,
    /// Creating and driving threads.
    Threads,
    /// The terminal drawer.
    Terminal,
    /// The composer and file editors.
    Editor,
    /// Commands the user added.
    Custom,
}

impl Category {
    /// The filter pills, in order.
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Navigation,
        Self::Threads,
        Self::Terminal,
        Self::Editor,
        Self::Custom,
    ];

    /// The pill's word.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Navigation => "Navigation",
            Self::Threads => "Threads",
            Self::Terminal => "Terminal",
            Self::Editor => "Editor",
            Self::Custom => "Custom",
        }
    }
}

/// One command's binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keybinding {
    /// The command id (`thread.new`).
    pub command: String,
    /// Its human title.
    pub title: String,
    /// Its group.
    pub category: Category,
    /// The chord's keys in order (`["⌘", "K"]`); empty when unbound.
    pub keys: Vec<String>,
    /// The chord it ships with.
    pub default_keys: Vec<String>,
    /// The context it applies in (`terminalFocus`, `!terminalFocus`); `None` is everywhere.
    pub when: Option<String>,
}

impl Keybinding {
    /// Whether the user changed it from what it ships with.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.keys != self.default_keys
    }

    /// The chord as one string (`⌘ K`).
    #[must_use]
    pub fn chord(&self) -> String {
        self.keys.join(" ")
    }
}

/// A parsed `when` clause: context keys under `!`, `&&`, `||` and parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
enum When {
    Key(usize),
    Not(Box<When>),
    And(Box<When>, Box<When>),
    Or(Box<When>, Box<When>),
}

impl When {
    fn holds(&self, truth: u32) -> bool {
        match self {
            Self::Key(key) => truth >> key & 1 == 1,
            Self::Not(inner) => !inner.holds(truth),
            Self::And(left, right) => left.holds(truth) && right.holds(truth),
            Self::Or(left, right) => left.holds(truth) || right.holds(truth),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Key(String),
    Not,
    And,
    Or,
    Open,
    Close,
}

fn tokens(source: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = source.trim_start();
    while let Some(next) = rest.chars().next() {
        let (token, length) = match next {
            '!' => (Token::Not, 1),
            '(' => (Token::Open, 1),
            ')' => (Token::Close, 1),
            '&' if rest.starts_with("&&") => (Token::And, 2),
            '|' if rest.starts_with("||") => (Token::Or, 2),
            '&' | '|' => return None,
            _ => {
                let length = rest
                    .find(|c: char| c.is_whitespace() || "!&|()".contains(c))
                    .unwrap_or(rest.len());
                (Token::Key(rest[..length].to_owned()), length)
            }
        };
        tokens.push(token);
        rest = rest[length..].trim_start();
    }
    Some(tokens)
}

/// A recursive-descent parse that numbers context keys in `keys` as it meets them.
struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    keys: &'a mut Vec<String>,
}

impl Parser<'_> {
    fn eat(&mut self, token: &Token) -> bool {
        let found = self.tokens.get(self.at) == Some(token);
        self.at += usize::from(found);
        found
    }

    fn or(&mut self) -> Option<When> {
        let mut left = self.and()?;
        while self.eat(&Token::Or) {
            left = When::Or(Box::new(left), Box::new(self.and()?));
        }
        Some(left)
    }

    fn and(&mut self) -> Option<When> {
        let mut left = self.not()?;
        while self.eat(&Token::And) {
            left = When::And(Box::new(left), Box::new(self.not()?));
        }
        Some(left)
    }

    fn not(&mut self) -> Option<When> {
        if self.eat(&Token::Not) {
            return Some(When::Not(Box::new(self.not()?)));
        }
        if self.eat(&Token::Open) {
            let inner = self.or()?;
            return self.eat(&Token::Close).then_some(inner);
        }
        let Some(Token::Key(key)) = self.tokens.get(self.at) else {
            return None;
        };
        self.at += 1;
        let index = self.keys.iter().position(|known| known == key);
        Some(When::Key(index.unwrap_or_else(|| {
            self.keys.push(key.clone());
            self.keys.len() - 1
        })))
    }
}

fn parse_when(source: &str, keys: &mut Vec<String>) -> Option<When> {
    let tokens = tokens(source)?;
    let mut parser = Parser {
        tokens: &tokens,
        at: 0,
        keys,
    };
    let when = parser.or()?;
    (parser.at == tokens.len()).then_some(when)
}

/// The most context keys checked exhaustively; past it (or past a clause that does not parse)
/// two contexts are taken to overlap, the safe answer for a conflict warning.
const MAX_CONTEXT_KEYS: usize = 16;

/// Whether two `when` contexts can hold at once: everywhere overlaps everything, and two clauses
/// overlap when some truth of their context keys satisfies both (`a` and `b && !a` never do).
#[must_use]
pub fn contexts_overlap(left: Option<&str>, right: Option<&str>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return true;
    };
    let mut keys = Vec::new();
    let (Some(left), Some(right)) = (parse_when(left, &mut keys), parse_when(right, &mut keys))
    else {
        return true;
    };
    if keys.len() > MAX_CONTEXT_KEYS {
        return true;
    }
    (0..1_u32 << keys.len()).any(|truth| left.holds(truth) && right.holds(truth))
}

/// A chord in one spelling: modifiers in a fixed order, keys lowercased, blank keys dropped
/// (`["K", "⌘", "⇧"]` and `["shift", "cmd", "k"]` are the same chord).
#[must_use]
pub fn normalize_chord(keys: &[String]) -> Vec<String> {
    const MODIFIERS: [(&str, &[&str]); 4] = [
        ("ctrl", &["⌃", "ctrl", "control"]),
        ("alt", &["⌥", "alt", "option", "opt"]),
        ("shift", &["⇧", "shift"]),
        ("cmd", &["⌘", "cmd", "command", "meta", "super"]),
    ];
    let mut held = [false; MODIFIERS.len()];
    let mut rest = Vec::new();
    for key in keys {
        let key = key.trim().to_lowercase();
        if key.is_empty() {
            continue;
        }
        match MODIFIERS
            .iter()
            .position(|(_, spellings)| spellings.contains(&key.as_str()))
        {
            Some(modifier) => held[modifier] = true,
            None => rest.push(key),
        }
    }
    MODIFIERS
        .iter()
        .zip(held)
        .filter(|(_, held)| *held)
        .map(|((name, _), _)| (*name).to_owned())
        .chain(rest)
        .collect()
}

/// Bindings on the same chord where their contexts overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The shared chord, as the first of them spells it.
    pub chord: String,
    /// The commands that share it, each once.
    pub commands: Vec<String>,
    /// The indexes of the bindings that share it, in [`KeybindingsPanel::bindings`].
    pub bindings: Vec<usize>,
}

/// A chord being recorded for one binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    /// The binding's index in [`KeybindingsPanel::bindings`]: a command bound in several
    /// contexts has one row per `when`.
    pub index: usize,
    /// The command being bound.
    pub command: String,
    /// The keys pressed so far.
    pub captured: Vec<String>,
}

/// The panel's model.
#[derive(Debug, Clone)]
pub struct KeybindingsPanel {
    /// Every command's binding.
    pub bindings: Vec<Keybinding>,
    /// The search.
    pub filter: TextEdit,
    /// The category shown.
    pub category: Category,
    /// The chord being recorded.
    pub recording: Option<Recording>,
    /// Why the config file could not be read; the defaults stay in force.
    pub config_error: Option<String>,
}

impl Default for KeybindingsPanel {
    fn default() -> Self {
        Self {
            bindings: Vec::new(),
            filter: TextEdit::default(),
            category: Category::All,
            recording: None,
            config_error: None,
        }
    }
}

/// What the panel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeybindingAction {
    /// Show one category.
    SelectCategory(Category),
    /// Start recording a chord for the binding at this index.
    Record(usize),
    /// Stop recording without saving.
    CancelRecording,
    /// Bind the binding at this index to these keys, keeping its `when`.
    Save(usize, Vec<String>),
    /// Restore the default chords of the binding's command at this index.
    Reset(usize),
    /// Open the config file.
    OpenConfig,
}

impl KeybindingsPanel {
    /// Every conflict, chords in the order they first appear.
    #[must_use]
    pub fn conflicts(&self) -> Vec<Conflict> {
        let chords: Vec<Vec<String>> = self
            .bindings
            .iter()
            .map(|binding| normalize_chord(&binding.keys))
            .collect();
        let mut found: Vec<(&[String], Conflict)> = Vec::new();
        for (index, binding) in self.bindings.iter().enumerate() {
            if chords[index].is_empty() {
                continue;
            }
            for (other_index, other) in self.bindings.iter().enumerate().skip(index + 1) {
                if chords[other_index] != chords[index]
                    || !contexts_overlap(binding.when.as_deref(), other.when.as_deref())
                {
                    continue;
                }
                let at = found
                    .iter()
                    .position(|(chord, _)| *chord == chords[index].as_slice())
                    .unwrap_or_else(|| {
                        found.push((
                            &chords[index],
                            Conflict {
                                chord: binding.chord(),
                                commands: Vec::new(),
                                bindings: Vec::new(),
                            },
                        ));
                        found.len() - 1
                    });
                let conflict = &mut found[at].1;
                for (at, command) in [(index, &binding.command), (other_index, &other.command)] {
                    if !conflict.bindings.contains(&at) {
                        conflict.bindings.push(at);
                    }
                    if !conflict.commands.contains(command) {
                        conflict.commands.push(command.clone());
                    }
                }
            }
        }
        found.into_iter().map(|(_, conflict)| conflict).collect()
    }

    /// The bindings the search and category leave, with their indexes in [`Self::bindings`].
    #[must_use]
    pub fn visible(&self) -> Vec<(usize, &Keybinding)> {
        let needle = parts::query(&self.filter);
        self.bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| {
                self.category == Category::All || binding.category == self.category
            })
            .filter(|(_, binding)| {
                parts::matches(
                    &needle,
                    &[&binding.title, &binding.command, &binding.chord()],
                )
            })
            .collect()
    }

    /// Applies what the panel handles itself; returns whether the host has work to do.
    pub fn reduce(&mut self, action: &KeybindingAction) -> bool {
        match action {
            KeybindingAction::SelectCategory(category) => {
                self.category = *category;
                false
            }
            KeybindingAction::Record(index) => {
                let Some(binding) = self.bindings.get(*index) else {
                    return false;
                };
                self.recording = Some(Recording {
                    index: *index,
                    command: binding.command.clone(),
                    captured: Vec::new(),
                });
                false
            }
            KeybindingAction::CancelRecording => {
                self.recording = None;
                false
            }
            KeybindingAction::Save(..) => {
                self.recording = None;
                true
            }
            KeybindingAction::Reset(_) | KeybindingAction::OpenConfig => true,
        }
    }
}

/// One key cap (`⌘`), as the web's `Kbd` draws it.
pub fn key_cap(key: &str, palette: &Palette) -> El {
    row()
        .min_w(20.0)
        .h(20.0)
        .px(4.0)
        .center()
        .radius(4.0)
        .fill(palette.foreground.alpha(0.07))
        .child(
            text(key.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted),
        )
}

/// A key being pressed, as `Kbd variant="outline"` draws a physical key (a deeper bottom edge)
/// so it stands apart inside the capture banner; each one pops in as it is pressed.
fn pressed_cap(index: usize, key: &str, palette: &Palette) -> El {
    row()
        .key(format!("keys/recording/key/{index}"))
        .min_w(20.0)
        .h(20.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .fill(palette.background)
        .border_sides([1.0, 1.0, 2.0, 1.0], palette.foreground.alpha(0.15))
        .transition(
            Transition::scale(0.8)
                .allow_small_scale()
                .combined(Transition::opacity()),
        )
        .transition_motion(motion::SLIDE, motion::TRANSITION)
        .child(
            text(key.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
}

fn chord(key: String, keys: &[String], palette: &Palette) -> El {
    let mut caps = row()
        .key(key)
        .min_w(0.0)
        .shrink()
        .flex_wrap()
        .gaps(4.0, 4.0)
        .center_y()
        .clip_rounded(0.0);
    if keys.is_empty() {
        return caps.child(
            text("Unassigned")
                .font(type_::SMALL)
                .color(palette.secondary),
        );
    }
    for key in keys {
        caps = caps.child(key_cap(key, palette));
    }
    caps
}

/// The category filter as a segmented control: neutral, the chosen one raised on a pill that
/// slides from the segment it leaves to the one picked (one matched element, so it flies).
fn category_pills<S: 'static>(
    model: &KeybindingsPanel,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let mut segments = row()
        .key("keys/categories")
        .role("radiogroup")
        .h(32.0)
        .padding(2.0)
        .gap(2.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .fill(if palette.dark {
            fade(palette.input, 0.32)
        } else {
            palette.accent
        })
        .border(1.0, fade(palette.border, 0.6));
    for category in Category::ALL {
        let selected = model.category == category;
        let label = text(category.label().to_owned())
            .font(type_::SMALL_MEDIUM)
            .color(if selected {
                palette.foreground
            } else {
                palette.muted
            });
        let face = row().h(26.0).px(10.0).center().radius(6.0);
        let face = if selected {
            face.key("keys/category/pill")
                .matched("keys/category/pill")
                .matched_motion(motion::SLIDE)
                .fill(if palette.dark {
                    palette.foreground.alpha(0.1)
                } else {
                    palette.card
                })
                .shadow(0.0, 1.0, rune::Color::BLACK.alpha(0.08))
        } else {
            face.group_fill(fade(palette.accent, 0.8))
        };
        let mut item = row()
            .key(format!("keys/category/{}", category.label()))
            .role("radio")
            .checked(selected)
            .label(category.label().to_owned())
            .h(26.0)
            .radius(6.0)
            .child(face.child(label));
        if !selected {
            item = item
                .hover_group()
                .cursor(Cursor::Pointer)
                .on_press(bind.send(KeybindingAction::SelectCategory(category)));
        }
        segments = segments.child(item);
    }
    segments
}

/// The inline capture state under the row it records for.
fn recording_card<S: 'static>(
    recording: &Recording,
    title: &str,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let captured = if recording.captured.is_empty() {
        row().h(20.0).center_y().child(
            text("Press keys to bind…")
                .font(type_::SMALL)
                .color(palette.muted),
        )
    } else {
        row()
            .key("keys/recording/chord")
            .min_w(0.0)
            .flex_wrap()
            .gaps(4.0, 4.0)
            .center_y()
            .children(
                recording
                    .captured
                    .iter()
                    .enumerate()
                    .map(|(index, key)| pressed_cap(index, key, palette)),
            )
    };
    motion::fold(row())
        .key("keys/recording")
        .role("status")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(
            palette
                .primary
                .alpha(if palette.dark { 0.08 } else { 0.05 }),
        )
        .child(glyph(&KEYBOARD, 16.0, palette.primary))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(
                    text(format!("Recording a shortcut for {title}"))
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(captured),
        )
        .child(action_button(
            "keys/recording/cancel",
            "Cancel",
            ButtonLook::Ghost,
            true,
            bind.send(KeybindingAction::CancelRecording),
            palette,
        ))
        .child(action_button(
            "keys/recording/save",
            "Save",
            ButtonLook::Primary,
            !recording.captured.is_empty(),
            bind.send(KeybindingAction::Save(
                recording.index,
                recording.captured.clone(),
            )),
            palette,
        ))
}

/// `When terminalFocus`, or `Always`, under the command's title.
fn when_line(key: &str, binding: &Keybinding, palette: &Palette) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text("When")
                .font(type_::SMALL)
                .color(fade(palette.muted, 0.7)),
        )
        .child(match &binding.when {
            Some(when) => text(when.clone())
                .key(format!("{key}/when"))
                .font(type_::MONO_SMALL)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
            None => text("Always").font(type_::SMALL).color(palette.muted),
        })
}

fn binding_row<S: 'static>(
    index: usize,
    binding: &Keybinding,
    conflicted: bool,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let key = format!("keys/row/{index}/{}", binding.command);
    let modified = binding.is_modified();
    let mut title = row().w_full().gap(8.0).center_y().child(
        text(binding.title.clone())
            .font(type_::BODY_MEDIUM)
            .color(palette.foreground)
            .help(binding.command.clone())
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    if modified {
        title = title.child(badge(
            Some(format!("{key}/modified")),
            "Modified",
            Badge::Outline,
            palette,
        ));
    }
    let mut reset = icon_button(
        &format!("{key}/reset"),
        &format!("Reset {}", binding.title),
        &icons::REPLAY,
        palette,
    );
    reset = if modified {
        reset.on_press(bind.send(KeybindingAction::Reset(index)))
    } else {
        reset.disabled(true).opacity(0.35)
    };
    let mut controls = row().min_w(0.0).shrink().gap(6.0).center_y();
    if conflicted {
        controls = controls.child(
            glyph(&parts::TRIANGLE_ALERT, 14.0, palette.warning)
                .key(format!("{key}/conflict"))
                .help("Another command uses this shortcut in the same context"),
        );
    }
    controls = controls
        .child(chord(format!("{key}/chord"), &binding.keys, palette))
        .child(
            row().gap(2.0).center_y().child(reset).child(
                icon_button(
                    &format!("{key}/edit"),
                    &format!("Change {}", binding.title),
                    &icons::SQUARE_PEN,
                    palette,
                )
                .on_press(bind.send(KeybindingAction::Record(index))),
            ),
        );
    row()
        .key(key.clone())
        .label(binding.title.clone())
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(title)
                .child(when_line(&key, binding, palette)),
        )
        .child(controls)
}

fn banners(model: &KeybindingsPanel, conflicts: &[Conflict], palette: &Palette) -> Vec<El> {
    let mut banners = Vec::new();
    if let Some(error) = &model.config_error {
        banners.push(banner(
            "keys/config-error",
            Tone::Warning,
            "keybindings.json could not be read. The defaults below stay in force.",
            error,
            palette,
        ));
    }
    if !conflicts.is_empty() {
        let detail = conflicts
            .iter()
            .map(|conflict| format!("{} → {}", conflict.chord, conflict.commands.join(", ")))
            .collect::<Vec<_>>()
            .join(" · ");
        banners.push(banner(
            "keys/conflicts",
            Tone::Warning,
            &format!(
                "{} chord{} bound twice in the same context",
                conflicts.len(),
                if conflicts.len() == 1 { " is" } else { "s are" }
            ),
            &detail,
            palette,
        ));
    }
    banners
}

/// One category's rows under its heading, the recording inline under the row it is for.
fn category_section<S: 'static>(
    category: Category,
    rows: &[(usize, &Keybinding)],
    model: &KeybindingsPanel,
    conflicts: &[Conflict],
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let mut items = Vec::new();
    for &(index, binding) in rows {
        let conflicted = conflicts
            .iter()
            .any(|conflict| conflict.bindings.contains(&index));
        items.push(binding_row(index, binding, conflicted, bind, palette));
        if let Some(recording) = model
            .recording
            .as_ref()
            .filter(|recording| recording.index == index)
        {
            items.push(recording_card(recording, &binding.title, bind, palette));
        }
    }
    col()
        .key(format!("keys/section/{}", category.label()))
        .w_full()
        .gap(8.0)
        .child(heading(
            category.label(),
            None,
            Some(badge(
                None,
                &rows.len().to_string(),
                Badge::Tint(palette.muted),
                palette,
            )),
            palette,
        ))
        .child(group(
            format!("keys/group/{}", category.label()),
            items,
            palette,
        ))
}

fn sections<S: 'static>(
    model: &KeybindingsPanel,
    conflicts: &[Conflict],
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> Vec<El> {
    let shown = model.visible();
    let mut sections = Vec::new();
    let recording_shown = model
        .recording
        .as_ref()
        .is_some_and(|recording| shown.iter().any(|(index, _)| *index == recording.index));
    if let Some(recording) = model.recording.as_ref().filter(|_| !recording_shown) {
        let title = model
            .bindings
            .get(recording.index)
            .map_or(recording.command.as_str(), |binding| binding.title.as_str());
        sections.push(group(
            "keys/recording-group".to_owned(),
            vec![recording_card(recording, title, bind, palette)],
            palette,
        ));
    }
    if shown.is_empty() {
        sections.push(group(
            "keys/table".to_owned(),
            vec![
                text("No command matches the search.")
                    .key("keys/no-match")
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .padding(16.0),
            ],
            palette,
        ));
        return sections;
    }
    for category in Category::ALL.into_iter().skip(1) {
        let rows: Vec<(usize, &Keybinding)> = shown
            .iter()
            .copied()
            .filter(|(_, binding)| binding.category == category)
            .collect();
        if !rows.is_empty() {
            sections.push(category_section(
                category, &rows, model, conflicts, bind, palette,
            ));
        }
    }
    sections
}

/// The panel, filling its parent.
pub fn render<S: 'static>(
    model: &KeybindingsPanel,
    palette: &Palette,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
) -> El {
    let conflicts = model.conflicts();
    let modified = model
        .bindings
        .iter()
        .filter(|binding| binding.is_modified())
        .count();
    let search = bind
        .field(
            &model.filter,
            |model| &mut model.filter,
            "Search commands or keys",
            "Search keybindings",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
    let list = col()
        .key("keys/list")
        .w_full()
        .max_w(920.0)
        .px(20.0)
        .py(16.0)
        .gap(20.0)
        .children(banners(model, &conflicts, palette))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gaps(10.0, 10.0)
                .center_y()
                .child(
                    row()
                        .key("keys/search")
                        .grow(1.0)
                        .min_w(240.0)
                        .child(search),
                )
                .child(category_pills(model, bind, palette)),
        )
        .children(sections(model, &conflicts, bind, palette));
    col()
        .key("keys")
        .role("region")
        .label("Keybindings")
        .w_full()
        .h_full()
        .fill(palette.background)
        .child(parts::header(
            "keys/header",
            &KEYBOARD,
            "Keybindings",
            &format!("{} commands · {modified} changed", model.bindings.len()),
            vec![action_button(
                "keys/open-config",
                "Open keybindings.json",
                ButtonLook::Outline,
                true,
                bind.send(KeybindingAction::OpenConfig),
                palette,
            )],
            palette,
        ))
        .child(
            col()
                .key("keys/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .scroll(ScrollSpec::default())
                .child(list),
        )
}
