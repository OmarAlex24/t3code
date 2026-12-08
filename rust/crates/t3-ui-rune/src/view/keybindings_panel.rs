//! The keybindings editor: every command's chord, searchable and filtered by category, with
//! conflicts called out, recording a new chord in place, and a broken config file reported
//! without losing the defaults.

use rune::{El, ScrollSpec, TextEdit, col, el, row, text};

use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{self, Bind, KEYBOARD, Tone, action_button, banner, dot, tag};
use crate::view::{ButtonLook, glyph, icon_button};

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

/// Whether two `when` contexts can hold at once: everywhere overlaps everything, and two
/// contexts overlap unless one is the other's negation.
#[must_use]
pub fn contexts_overlap(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            let (left, right) = (left.trim(), right.trim());
            left.strip_prefix('!').map(str::trim) != Some(right)
                && right.strip_prefix('!').map(str::trim) != Some(left)
        }
        _ => true,
    }
}

/// Commands bound to the same chord where their contexts overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The shared chord.
    pub chord: String,
    /// The commands that share it.
    pub commands: Vec<String>,
}

/// A chord being recorded for a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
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
    /// Start recording a chord for this command.
    Record(String),
    /// Stop recording without saving.
    CancelRecording,
    /// Bind this command to these keys.
    Save(String, Vec<String>),
    /// Restore this command's default chord.
    Reset(String),
    /// Open the config file.
    OpenConfig,
}

impl KeybindingsPanel {
    /// Every conflict, chords in the order they first appear.
    #[must_use]
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut conflicts: Vec<Conflict> = Vec::new();
        for (index, binding) in self.bindings.iter().enumerate() {
            if binding.keys.is_empty() {
                continue;
            }
            for other in &self.bindings[index + 1..] {
                if other.keys != binding.keys
                    || !contexts_overlap(binding.when.as_deref(), other.when.as_deref())
                {
                    continue;
                }
                let chord = binding.chord();
                let at = conflicts
                    .iter()
                    .position(|found| found.chord == chord)
                    .unwrap_or_else(|| {
                        conflicts.push(Conflict {
                            chord,
                            commands: Vec::new(),
                        });
                        conflicts.len() - 1
                    });
                let conflict = &mut conflicts[at];
                for command in [&binding.command, &other.command] {
                    if !conflict.commands.contains(command) {
                        conflict.commands.push(command.clone());
                    }
                }
            }
        }
        conflicts
    }

    /// The bindings the search and category leave.
    #[must_use]
    pub fn visible(&self) -> Vec<&Keybinding> {
        let needle = parts::query(&self.filter);
        self.bindings
            .iter()
            .filter(|binding| self.category == Category::All || binding.category == self.category)
            .filter(|binding| {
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
            KeybindingAction::Record(command) => {
                self.recording = Some(Recording {
                    command: command.clone(),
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

/// One key cap (`⌘`).
pub fn key_cap(key: &str, palette: &Palette) -> El {
    row()
        .min_w(22.0)
        .h(22.0)
        .px(6.0)
        .center()
        .radius(5.0)
        .fill(if palette.dark {
            palette.foreground.alpha(0.06)
        } else {
            palette.card
        })
        .border(
            1.0,
            if palette.dark {
                palette.input
            } else {
                palette.border
            },
        )
        .shadow(
            0.0,
            1.0,
            rune::Color::BLACK.alpha(if palette.dark { 0.4 } else { 0.06 }),
        )
        .child(
            text(key.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
}

fn chord(key: String, keys: &[String], palette: &Palette) -> El {
    let mut caps = row().key(key).gap(3.0).center_y();
    if keys.is_empty() {
        return caps.child(text("Unbound").font(type_::SMALL).color(palette.secondary));
    }
    for key in keys {
        caps = caps.child(key_cap(key, palette));
    }
    caps
}

fn category_pills<S: 'static>(
    model: &KeybindingsPanel,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let mut pills = row()
        .key("keys/categories")
        .role("radiogroup")
        .gap(6.0)
        .center_y();
    for category in Category::ALL {
        let selected = model.category == category;
        let mut item = row()
            .key(format!("keys/category/{}", category.label()))
            .role("radio")
            .checked(selected)
            .label(category.label().to_owned())
            .h(28.0)
            .px(12.0)
            .center()
            .radius(14.0)
            .on_press(bind.send(KeybindingAction::SelectCategory(category)))
            .child(
                text(category.label().to_owned())
                    .font(type_::SMALL_MEDIUM)
                    .color(if selected {
                        palette.primary_foreground
                    } else {
                        palette.muted
                    }),
            );
        item = if selected {
            item.fill(palette.primary)
        } else {
            item.border(1.0, palette.border).hover(palette.accent)
        };
        pills = pills.child(item);
    }
    pills
}

fn recording_card<S: 'static>(
    recording: &Recording,
    title: &str,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let captured = if recording.captured.is_empty() {
        row().child(
            text("Press keys to bind…")
                .font(type_::BODY)
                .color(palette.muted),
        )
    } else {
        chord(
            "keys/recording/chord".to_owned(),
            &recording.captured,
            palette,
        )
    };
    row()
        .key("keys/recording")
        .role("status")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .radius(metrics::RADIUS_LG)
        .fill(
            palette
                .primary
                .alpha(if palette.dark { 0.10 } else { 0.06 }),
        )
        .border(1.0, palette.primary.alpha(0.45))
        .child(glyph(&KEYBOARD, 18.0, palette.primary))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(
                    text(format!("Recording a chord for {title}"))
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
                recording.command.clone(),
                recording.captured.clone(),
            )),
            palette,
        ))
}

fn binding_row<S: 'static>(
    binding: &Keybinding,
    conflicted: bool,
    recording: bool,
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let key = format!("keys/row/{}", binding.command);
    let modified = binding.is_modified();
    let mut state = row().w(16.0).h(16.0).center();
    if modified {
        state = state
            .key(format!("{key}/modified"))
            .label("Modified".to_owned())
            .child(dot(palette.primary));
    } else {
        state = state.child(dot(palette.foreground.alpha(0.16)));
    }
    let mut reset = icon_button(
        &format!("{key}/reset"),
        &format!("Reset {}", binding.title),
        &icons::REPLAY,
        palette,
    );
    reset = if modified {
        reset.on_press(bind.send(KeybindingAction::Reset(binding.command.clone())))
    } else {
        reset.disabled(true).opacity(0.35)
    };
    let mut item = row()
        .key(key.clone())
        .w_full()
        .h(52.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(state)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(binding.title.clone())
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(
                    text(binding.command.clone())
                        .font(type_::MONO_SMALL)
                        .color(palette.secondary)
                        .truncate(),
                ),
        )
        .child(
            row().w(150.0).child(match &binding.when {
                Some(when) => tag(when, true, palette).key(format!("{key}/when")),
                None => text("Everywhere")
                    .font(type_::SMALL)
                    .color(palette.secondary),
            }),
        )
        .child(
            row()
                .w(132.0)
                .gap(6.0)
                .center_y()
                .child(chord(format!("{key}/chord"), &binding.keys, palette))
                .child(if conflicted {
                    glyph(&parts::TRIANGLE_ALERT, 13.0, palette.warning)
                        .key(format!("{key}/conflict"))
                } else {
                    el().size(13.0, 13.0)
                }),
        )
        .child(
            row().gap(2.0).center_y().child(reset).child(
                icon_button(
                    &format!("{key}/edit"),
                    &format!("Change {}", binding.title),
                    &icons::SQUARE_PEN,
                    palette,
                )
                .on_press(bind.send(KeybindingAction::Record(binding.command.clone()))),
            ),
        );
    if recording {
        item = item.fill(palette.primary.alpha(0.06));
    }
    item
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

fn table<S: 'static>(
    model: &KeybindingsPanel,
    conflicts: &[Conflict],
    bind: Bind<S, KeybindingsPanel, KeybindingAction>,
    palette: &Palette,
) -> El {
    let shown = model.visible();
    let mut table = parts::card("keys/table".to_owned(), palette).clip_rounded(metrics::RADIUS_LG);
    if shown.is_empty() {
        table = table.child(
            text("No command matches the search.")
                .key("keys/no-match")
                .font(type_::SMALL)
                .color(palette.muted)
                .padding(14.0),
        );
    }
    for binding in shown {
        let conflicted = conflicts
            .iter()
            .any(|conflict| conflict.commands.contains(&binding.command));
        let recording = model
            .recording
            .as_ref()
            .is_some_and(|recording| recording.command == binding.command);
        table = table.child(binding_row(binding, conflicted, recording, bind, palette));
    }
    table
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
    let mut list = col()
        .key("keys/list")
        .w_full()
        .max_w(920.0)
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .children(banners(model, &conflicts, palette));
    let search = bind
        .field(
            &model.filter,
            |model| &mut model.filter,
            "Search commands or keys",
            "Search keybindings",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
    list = list.child(
        col()
            .w_full()
            .gap(10.0)
            .child(row().key("keys/search").w_full().child(search))
            .child(category_pills(model, bind, palette)),
    );
    if let Some(recording) = &model.recording {
        let title = model
            .bindings
            .iter()
            .find(|binding| binding.command == recording.command)
            .map_or(recording.command.as_str(), |binding| binding.title.as_str());
        list = list.child(recording_card(recording, title, bind, palette));
    }
    list = list.child(table(model, &conflicts, bind, palette));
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
