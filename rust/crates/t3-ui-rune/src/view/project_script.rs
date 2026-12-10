//! `ProjectScriptEditorDialog`: `Add Action` (the details card's `+ Add project script`) and
//! `Edit Action`. Name with its icon picker, a captured keybinding, the command, an optional
//! preview URL and the five role switches; Save writes the project's script list with
//! `server.updateSettings` (and the shortcut with `server.upsertKeybinding`), shown at once.

use rune::{Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{TextArea, TextInput};
use t3_client_runtime::project_scripts::{
    ProjectScriptInput, SCRIPT_ICONS, next_scripts, run_command, scripts_patch,
};
use t3_client_runtime::view_model::keybindings::key_cap;

use crate::app::{App, Overlay, UiCommand};
use crate::icons;
use crate::motion;
use crate::theme::{Palette, metrics, type_};
use crate::view::overlays::DIALOG_TITLE;
use crate::view::{ButtonLook, button, glyph};

/// The dialog's width (`sm:max-w-lg`).
const DIALOG_WIDTH: f32 = 512.0;

/// The dialog's fields while it is open.
// One field per switch of the dialog, as the web's form state names them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default)]
pub struct ProjectScriptForm {
    /// The project whose scripts it edits.
    pub project_id: String,
    /// The edited script; `None` adds one.
    pub script_id: Option<String>,
    /// `Name`.
    pub name: TextEdit,
    /// `Command`.
    pub command: TextEdit,
    /// `Preview URL (optional)`.
    pub preview_url: TextEdit,
    /// The icon (`play`, `test`, ...).
    pub icon: String,
    /// Whether the icon picker is open.
    pub icon_picker_open: bool,
    /// The captured shortcut as the config spells it (`mod+shift+t`).
    pub keybinding: Option<String>,
    /// The shortcut's key caps.
    pub keybinding_caps: Vec<String>,
    /// Whether the next chord goes to `Keybinding` (`Press shortcut`).
    pub capturing: bool,
    /// `Run automatically on worktree creation`.
    pub run_on_worktree_create: bool,
    /// `Wait for it to finish before the agent starts`.
    pub wait_for_setup: bool,
    /// `Run in the thread's worktree when the thread settles`.
    pub run_on_settle: bool,
    /// `Stop this action when the thread settles`.
    pub stop_on_settle: bool,
    /// `Open preview automatically when this action runs`.
    pub auto_open_preview: bool,
    /// Why Save was refused.
    pub error: Option<String>,
}

impl ProjectScriptForm {
    /// What Save sends, once the name and command are filled in.
    pub fn input(&self) -> Result<ProjectScriptInput, &'static str> {
        let name = self.name.text.trim();
        let command = self.command.text.trim();
        if name.is_empty() {
            return Err("Name is required.");
        }
        if command.is_empty() {
            return Err("Command is required.");
        }
        let preview_url =
            Some(self.preview_url.text.trim().to_owned()).filter(|url| !url.is_empty());
        Ok(ProjectScriptInput {
            name: name.to_owned(),
            command: command.to_owned(),
            icon: self.icon.clone(),
            run_on_worktree_create: self.run_on_worktree_create,
            wait_for_setup: self.run_on_worktree_create && self.wait_for_setup,
            run_on_settle: self.run_on_settle,
            stop_on_settle: self.stop_on_settle,
            auto_open_preview: preview_url.is_some() && self.auto_open_preview,
            preview_url,
        })
    }
}

/// Opens the dialog for the open thread's project: empty to add, or filled from `script_id`.
pub fn open(app: &mut App, script_id: Option<&str>) {
    let Some(project_id) = app.store.read(|state| {
        app.ui
            .selected_thread
            .as_deref()
            .and_then(|thread_id| state.thread_or_archived(thread_id))
            .map(|thread| thread.project_id.to_string())
    }) else {
        return;
    };
    let mut form = ProjectScriptForm {
        project_id: project_id.clone(),
        icon: "play".to_owned(),
        ..ProjectScriptForm::default()
    };
    if let Some(script_id) = script_id {
        let script = app.store.read(|state| {
            t3_client_runtime::view_model::resolve_project_scripts(state, &project_id)
                .into_iter()
                .find(|script| {
                    script.get("id").and_then(serde_json::Value::as_str) == Some(script_id)
                })
        });
        let Some(script) = script else {
            return;
        };
        let text_of = |key: &str| {
            script
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let flag = |key: &str| script.get(key).and_then(serde_json::Value::as_bool) == Some(true);
        form.script_id = Some(script_id.to_owned());
        form.name = TextEdit::new(text_of("name"));
        form.command = TextEdit::new(text_of("command"));
        form.preview_url = TextEdit::new(text_of("previewUrl"));
        form.icon = Some(text_of("icon"))
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| "play".into());
        form.run_on_worktree_create = flag("runOnWorktreeCreate");
        form.wait_for_setup = form.run_on_worktree_create
            && script.get("async").and_then(serde_json::Value::as_bool) == Some(false);
        form.run_on_settle = flag("runOnSettle");
        form.stop_on_settle = flag("stopOnSettle");
        form.auto_open_preview = flag("autoOpenPreview");
    }
    app.script_form = Some(form);
    app.open_overlay(Overlay::ProjectScript);
}

/// Saves the form: the project's next script list with it, at once on screen, and its shortcut.
pub fn save(app: &mut App) {
    let Some(form) = app.script_form.as_mut() else {
        return;
    };
    let input = match form.input() {
        Ok(input) => input,
        Err(problem) => {
            form.error = Some(problem.to_owned());
            return;
        }
    };
    let (project_id, script_id, keybinding) = (
        form.project_id.clone(),
        form.script_id.clone(),
        form.keybinding.clone(),
    );
    let (id, scripts) = app
        .store
        .read(|state| next_scripts(state, &project_id, script_id.as_deref(), &input));
    let patch = app
        .store
        .read(|state| scripts_patch(state, &project_id, scripts));
    app.store
        .update(|state| state.merge_config_settings(&patch));
    app.send(UiCommand::SaveSettings {
        patch,
        provider_instance: None,
    });
    if let Some(key) = keybinding {
        app.send(UiCommand::SaveKeybinding {
            command: run_command(&id),
            key,
            when: None,
            replace: None,
        });
    }
    app.close_overlay();
    app.refresh();
}

/// Records the chord pressed into `Keybinding`: Backspace clears it, Escape stops listening, a
/// modifier alone waits for its key.
pub fn capture(app: &mut App, event: &KeyEvent) -> bool {
    let mac = app.mac;
    let Some(form) = app.script_form.as_mut() else {
        return false;
    };
    let mods = event.mods;
    let modified = mods.cmd || mods.ctrl || mods.alt || mods.shift;
    let key = match &event.key {
        Key::Escape if !modified => {
            form.capturing = false;
            return true;
        }
        Key::Backspace if !modified => {
            form.keybinding = None;
            form.keybinding_caps.clear();
            form.capturing = false;
            return true;
        }
        Key::Tab => return false,
        Key::Command(letter) => letter.to_ascii_lowercase().to_string(),
        Key::Text(typed) => typed.to_lowercase(),
        Key::Enter => "enter".to_owned(),
        Key::Up => "arrowup".to_owned(),
        Key::Down => "arrowdown".to_owned(),
        Key::Left => "arrowleft".to_owned(),
        Key::Right => "arrowright".to_owned(),
        _ => return true,
    };
    let mut tokens: Vec<&str> = Vec::new();
    if mods.cmd {
        tokens.push("mod");
    }
    if mac && mods.ctrl {
        tokens.push("ctrl");
    }
    if mods.alt {
        tokens.push("alt");
    }
    if mods.shift {
        tokens.push("shift");
    }
    let mut spelled: Vec<String> = tokens.iter().map(|token| (*token).to_owned()).collect();
    spelled.push(key.clone());
    form.keybinding_caps = tokens
        .iter()
        .map(|token| key_cap(token, mac))
        .chain(std::iter::once(key_cap(&key, mac)))
        .collect();
    form.keybinding = Some(spelled.join("+"));
    form.capturing = false;
    true
}

/// `ScriptIcon`.
#[must_use]
pub fn script_icon(icon: &str) -> &'static rune::Icon {
    match icon {
        "test" => &icons::FLASK,
        "lint" => &icons::LIST_CHECKS,
        "configure" => &icons::WRENCH,
        "build" => &icons::HAMMER,
        "debug" => &icons::BUG,
        _ => &icons::PLAY,
    }
}

/// A field's label (`Label`: `text-sm font-medium`).
fn label(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(type_::BODY_MEDIUM)
        .color(palette.foreground)
}

/// A field's help line (`text-xs text-muted-foreground`).
fn help(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(type_::SMALL)
        .color(palette.muted)
        .wrap()
}

/// One `label` switch row: bordered, `px-3 py-2`, dimmed while `enabled` is false.
fn switch_row(
    key: &str,
    words: &str,
    checked: bool,
    enabled: bool,
    flip: fn(&mut ProjectScriptForm),
    palette: &Palette,
) -> El {
    let mut line = row()
        .key(key.to_owned())
        .role("switch")
        .label(words.to_owned())
        .checked(checked)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .child(
            text(words.to_owned())
                .font(type_::BODY)
                .color(palette.foreground)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(crate::view::parts::small_switch(
            &format!("{key}/switch"),
            checked,
            palette,
        ));
    line = if palette.dark {
        line.fill(palette.foreground.alpha(0.035))
    } else {
        line.border(1.0, palette.border.alpha(0.7))
    };
    if enabled {
        line.cursor(Cursor::Pointer).on_press(move |app: &mut App| {
            if let Some(form) = app.script_form.as_mut() {
                flip(form);
            }
        })
    } else {
        line.disabled(true).opacity(0.6)
    }
}

/// The icon picker beside the name: the icon in a 36-point outline button.
fn icon_button(form: &ProjectScriptForm, palette: &Palette) -> El {
    crate::view::button_chrome(
        el().key("project-script/icon")
            .role("button")
            .label("Choose icon")
            .help("Choose icon")
            .expanded(form.icon_picker_open)
            .size(36.0, 36.0)
            .center()
            .radius(metrics::RADIUS_MD)
            .on_press(|app: &mut App| {
                if let Some(form) = app.script_form.as_mut() {
                    form.icon_picker_open = !form.icon_picker_open;
                }
            })
            .child(glyph(script_icon(&form.icon), 18.0, palette.foreground)),
        ButtonLook::Outline,
        palette,
    )
}

/// The icon picker's grid (`grid-cols-3 gap-2`).
fn icon_picker(form: &ProjectScriptForm, palette: &Palette) -> El {
    let cell = |(id, name): (&'static str, &'static str)| {
        let selected = form.icon == id;
        let mut option = col()
            .key(format!("project-script/icon/{id}"))
            .role("option")
            .label(name)
            .checked(selected)
            .w(88.0)
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .items_center()
            .radius(metrics::RADIUS_MD)
            .cursor(Cursor::Pointer)
            .on_press(move |app: &mut App| {
                if let Some(form) = app.script_form.as_mut() {
                    id.clone_into(&mut form.icon);
                    form.icon_picker_open = false;
                }
            })
            .child(glyph(script_icon(id), 16.0, palette.foreground))
            .child(text(name).font(type_::SMALL).color(palette.foreground));
        option = if selected {
            option
                .fill(palette.primary.alpha(0.1))
                .border(1.0, palette.primary.alpha(0.7))
        } else {
            option
                .border(1.0, palette.border.alpha(0.7))
                .hover_fill(palette.accent.alpha(0.6))
        };
        option
    };
    let rows: Vec<El> = SCRIPT_ICONS
        .chunks(3)
        .map(|chunk| row().gap(8.0).children(chunk.iter().copied().map(cell)))
        .collect();
    palette
        .popover(
            col()
                .key("project-script/icon-picker")
                .role("listbox")
                .label("Choose icon")
                .padding(8.0)
                .gap(8.0),
        )
        .radius(metrics::CONTROL_RADIUS)
        .modal(true, |app: &mut App| {
            if let Some(form) = app.script_form.as_mut() {
                form.icon_picker_open = false;
            }
        })
        .raise()
        .anchored_fit(
            "project-script/icon",
            rune::Side::Bottom,
            rune::Align::Start,
            4.0,
        )
        .children(rows)
}

/// The keybinding field: `Press shortcut` until a chord is captured.
fn keybinding_field(form: &ProjectScriptForm, palette: &Palette) -> El {
    let (words, ink) = if form.capturing {
        ("Press shortcut".to_owned(), palette.muted)
    } else if form.keybinding_caps.is_empty() {
        ("Press shortcut".to_owned(), palette.muted.alpha(0.8))
    } else {
        (form.keybinding_caps.join(" "), palette.foreground)
    };
    let field = row()
        .key("project-script/keybinding")
        .role("textbox")
        .label("Keybinding")
        .w_full()
        .h(32.0)
        .px(12.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .border(
            1.0,
            if form.capturing {
                palette.ring
            } else {
                palette.input
            },
        )
        .cursor(Cursor::Text)
        .on_press(|app: &mut App| {
            if let Some(form) = app.script_form.as_mut() {
                form.capturing = true;
            }
        })
        .child(text(words).font(type_::BODY).color(ink).truncate());
    if palette.dark {
        field.fill(palette.input.alpha(0.32))
    } else {
        field
    }
}

/// The five role switches; each one's dependent switch dims while it cannot apply.
fn switches(form: &ProjectScriptForm, palette: &Palette) -> Vec<El> {
    let has_preview = !form.preview_url.text.trim().is_empty();
    vec![
        switch_row(
            "project-script/run-on-worktree-create",
            "Run automatically on worktree creation",
            form.run_on_worktree_create,
            true,
            |form| form.run_on_worktree_create = !form.run_on_worktree_create,
            palette,
        ),
        switch_row(
            "project-script/wait-for-setup",
            "Wait for it to finish before the agent starts",
            form.wait_for_setup,
            form.run_on_worktree_create,
            |form| form.wait_for_setup = !form.wait_for_setup,
            palette,
        ),
        switch_row(
            "project-script/run-on-settle",
            "Run in the thread's worktree when the thread settles",
            form.run_on_settle,
            true,
            |form| form.run_on_settle = !form.run_on_settle,
            palette,
        ),
        switch_row(
            "project-script/stop-on-settle",
            "Stop this action when the thread settles",
            form.stop_on_settle,
            true,
            |form| form.stop_on_settle = !form.stop_on_settle,
            palette,
        ),
        switch_row(
            "project-script/auto-open-preview",
            "Open preview automatically when this action runs",
            form.auto_open_preview,
            has_preview,
            |form| form.auto_open_preview = !form.auto_open_preview,
            palette,
        ),
    ]
}

/// The form's fields: name with its icon, keybinding, command, preview URL and the switches.
fn fields(form: &ProjectScriptForm, palette: &Palette) -> El {
    let kit = palette.kit();
    let name = TextInput::new(&form.name)
        .placeholder("Test")
        .label("Name")
        .autofocus()
        .width(None)
        .on_edit(|app: &mut App| &mut app.script_form.get_or_insert_with(Default::default).name)
        .on_submit(|app: &mut App, _: &mut Tx| save(app))
        .build(&kit);
    let command = TextArea::new(&form.command)
        .placeholder("bun test")
        .label("Command")
        .width(None)
        .auto_grow(3, 6)
        .on_edit(|app: &mut App| &mut app.script_form.get_or_insert_with(Default::default).command)
        .build(&kit);
    let preview = TextInput::new(&form.preview_url)
        .placeholder("http://localhost:5173")
        .label("Preview URL (optional)")
        .width(None)
        .on_edit(|app: &mut App| {
            &mut app
                .script_form
                .get_or_insert_with(Default::default)
                .preview_url
        })
        .build(&kit);
    let mut fields = col()
        .key("project-script/fields")
        .w_full()
        .gap(16.0)
        .child(
            col().w_full().gap(6.0).child(label("Name", palette)).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon_button(form, palette))
                    .child(
                        el().key("project-script/name")
                            .grow(1.0)
                            .min_w(0.0)
                            .child(name),
                    ),
            ),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(label("Keybinding", palette))
                .child(keybinding_field(form, palette))
                .child(help(
                    "Press a shortcut. Use Backspace to clear. Shortcuts are environment-wide. \
                     Projects using the same action share its shortcut.",
                    palette,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(label("Command", palette))
                .child(el().key("project-script/command").w_full().child(command)),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(label("Preview URL (optional)", palette))
                .child(
                    el().key("project-script/preview-url")
                        .w_full()
                        .child(preview),
                )
                .child(help(
                    "Open this URL in the in-app preview when this action runs.",
                    palette,
                )),
        )
        .children(switches(form, palette));
    if let Some(error) = &form.error {
        fields = fields.child(
            text(error.clone())
                .key("project-script/error")
                .role("alert")
                .font(type_::BODY)
                .color(palette.error)
                .wrap(),
        );
    }
    fields
}

/// The dialog's layers: its scrim, the dialog, and the open icon picker.
pub fn dialog(app: &App, palette: &Palette, window_height: f32) -> Vec<El> {
    let Some(form) = app.script_form.as_ref() else {
        return Vec::new();
    };
    let editing = form.script_id.is_some();
    let fields = fields(form, palette);
    let footer = row()
        .key("project-script/footer")
        .w_full()
        .px(24.0)
        .pt(12.0)
        .pb(24.0)
        .gap(8.0)
        .justify_end()
        .child(
            button(
                "project-script/cancel",
                "Cancel",
                ButtonLook::Outline,
                palette,
            )
            .on_press(App::close_overlay),
        )
        .child(
            button(
                "project-script/save",
                if editing {
                    "Save changes"
                } else {
                    "Save action"
                },
                ButtonLook::Primary,
                palette,
            )
            .on_press(save),
        );
    let dialog = palette
        .dialog(
            col()
                .key("project-script")
                .role("dialog")
                .label(if editing { "Edit Action" } else { "Add Action" })
                .w_full()
                .max_w(DIALOG_WIDTH)
                .max_h((window_height - 32.0).max(0.0))
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, App::close_overlay)
        .child(
            col()
                .key("project-script/header")
                .w_full()
                .px(24.0)
                .pt(24.0)
                .pb(12.0)
                .gap(6.0)
                .child(
                    text(if editing { "Edit Action" } else { "Add Action" })
                        .key("project-script/title")
                        .font(DIALOG_TITLE)
                        .color(palette.foreground),
                )
                .child(
                    text("Actions are project-scoped commands you can run from the top bar or keybindings.")
                        .font(type_::BODY)
                        .color(palette.muted)
                        .wrap(),
                ),
        )
        .child(
            col()
                .key("project-script/panel")
                .w_full()
                .px(24.0)
                .py(4.0)
                .scroll(ScrollSpec::default())
                .shrink()
                .min_h(0.0)
                .child(fields),
        )
        .child(footer);
    let mut layers = vec![
        motion::dialog_backdrop(palette.backdrop("project-script/scrim")),
        motion::dialog_surface(
            col()
                .key("project-script/layer")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(16.0)
                .child(dialog),
        ),
    ];
    if form.icon_picker_open {
        layers.push(icon_picker(form, palette));
    }
    layers
}

#[cfg(test)]
mod tests {
    use super::ProjectScriptForm;
    use rune::TextEdit;

    #[test]
    fn the_form_needs_a_name_and_a_command() {
        let mut form = ProjectScriptForm {
            icon: "play".into(),
            ..ProjectScriptForm::default()
        };
        assert_eq!(form.input(), Err("Name is required."));
        form.name = TextEdit::new("Test");
        assert_eq!(form.input(), Err("Command is required."));
        form.command = TextEdit::new(" bun test ");
        form.wait_for_setup = true;
        form.auto_open_preview = true;
        let input = form.input().expect("valid");
        assert_eq!(input.command, "bun test");
        assert!(!input.wait_for_setup, "only with worktree creation on");
        assert!(!input.auto_open_preview, "only with a preview URL");
    }
}
