//! The workspace shell's views: pure functions of the [`crate::app::App`] state.

pub mod composer;
pub mod composer_mentions;
pub mod diff;
pub mod files_surface;
pub mod git_panel;
pub mod inspector;
pub mod issues_panel;
pub mod keybindings_panel;
pub mod linked_thread_pane;
pub mod links;
pub mod mcp_panel;
pub mod minimap;
pub mod model_picker;
pub mod onboarding;
pub mod overlays;
pub mod parts;
pub mod project_script;
pub mod pull_requests_panel;
pub mod settings;
pub mod side_chat;
pub mod sidebar;
pub mod stage_backdrop;
pub mod surfaces;
pub mod syntax;
pub mod terminal;
pub mod timeline;
pub mod usage_modal;
pub mod workspace;

use rune::{Anim, Color, Cursor, Cx, Edge, El, Icon, Shadow, col, el, icon, row, text};
use t3_client_runtime::view_model::{ProjectBadge, RowStatus};

use crate::app::{App, Overlay};
use crate::theme::{Palette, metrics, type_};
use crate::{icons, motion};

/// The window: sidebar and workspace (the details card floats on its canvas), with the open
/// overlay above them.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    web_cursors(cx);
    let palette = app.palette(cx.system_dark());
    let (width, height) = cx.window_size();
    app.window_width.set(width);
    let sidebar_visible = app.sidebar_visible(width);
    let titlebar_inset = cx.titlebar_inset();
    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(palette.background);
    let sidebar_width = if sidebar_visible {
        shell = shell.child(motion::panel_slide(
            sidebar::sidebar(app, &palette, titlebar_inset),
            Edge::Leading,
        ));
        app.sidebar_width()
    } else {
        0.0
    };
    let workspace_width = width - sidebar_width;
    // The canvas below the topbar, as last laid out; the first frame settles on it.
    let canvas = cx.layout_size(workspace::CANVAS).map_or(
        (workspace_width, height - metrics::TOPBAR_HEIGHT),
        |[w, h]| (w, h),
    );
    app.canvas.set(canvas);
    let minimap = app
        .vm
        .conversation
        .as_ref()
        .filter(|_| app.panel.is_none())
        .map(|conversation| minimap::measure(cx, &conversation.entries))
        .unwrap_or_default();
    app.minimap.replace(minimap);
    shell = shell.child(motion::layout_glide(workspace::workspace(
        app,
        &palette,
        sidebar_visible,
        titlebar_inset,
        workspace_width,
    )));
    let mut layers = vec![shell];
    // The row's rect only while its hover card shows, so the view re-runs on scroll then alone.
    if sidebar_visible
        && let Some(preview) = app.sidebar_ui.preview.as_deref()
        && let Some(rect) = cx.window_layout(&format!("thread/{preview}"))
    {
        layers.extend(
            sidebar::hover_card(app, rect, &palette)
                .into_iter()
                .flatten(),
        );
    }
    if let Some(model) = app.vm.inspector.as_ref().filter(|_| app.panel.is_none()) {
        let inline = app.details_inline();
        if !inline && app.ui.inspector_popover {
            layers.push(inspector::popover(app, model, &palette, height));
        }
        if app.details_open() {
            layers.extend(inspector::menu(
                app,
                model,
                &palette,
                inspector::row_width(inline),
            ));
        }
    }
    match app.overlay {
        Overlay::None => {}
        Overlay::Palette => layers.extend(overlays::palette(app, &palette, height)),
        Overlay::Settings => layers.extend(settings::settings(app, &palette, (width, height))),
        Overlay::ModelPicker => layers.push(model_picker::model_picker(app, &palette)),
        Overlay::RuntimeMode => layers.push(model_picker::mode_menu(app, &palette)),
        Overlay::AddProject => layers.push(overlays::add_project(app, &palette)),
        Overlay::Usage => layers.extend(usage_modal::modal(app, &palette, (width, height))),
        Overlay::BackgroundWork => layers.extend(overlays::background_work(app, &palette, height)),
        Overlay::ProjectScript => layers.extend(project_script::dialog(app, &palette, height)),
        Overlay::NewThread => layers.extend(overlays::new_thread_picker(app, &palette, height)),
    }
    layers.extend(
        linked_thread_pane::pane(app, &palette, (width, height))
            .into_iter()
            .flatten(),
    );
    if let Some(toast) = overlays::notice(app, &palette) {
        layers.push(toast);
    }
    // Last, so it floats over every overlay; only while its control is still on screen.
    if let Some(tip) = app
        .tooltip
        .as_ref()
        .filter(|tip| cx.window_layout(&tip.target).is_some())
    {
        layers.push(parts::tooltip_layer(tip, &palette));
    }
    // Hover and every other change land the way CSS does by default; surfaces that transition
    // on the web set their own curves (`crate::motion`).
    el().key("root")
        .w_full()
        .h_full()
        .motion(motion::SPRING)
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .children(layers)
}

/// `AppRouteModal`'s largest size (`sm:max-w-[80rem] sm:max-h-[60rem]`).
const ROUTE_MODAL_MAX: (f32, f32) = (1280.0, 960.0);

/// The space `AppRouteModal`'s viewport keeps around the dialog in a window `width` points wide:
/// `lg:p-10`, `sm:p-6`, and none below `sm`, where the dialog fills the window.
#[must_use]
pub fn dialog_inset(width: f32) -> f32 {
    if width >= 1024.0 {
        40.0
    } else if width >= 640.0 {
        24.0
    } else {
        0.0
    }
}

/// The route modal's size in a window `window` points large: what the inset and the size caps
/// leave.
#[must_use]
pub fn dialog_size(window: (f32, f32)) -> (f32, f32) {
    let inset = 2.0 * dialog_inset(window.0);
    (
        ROUTE_MODAL_MAX.0.min(window.0 - inset).max(0.0),
        ROUTE_MODAL_MAX.1.min(window.1 - inset).max(0.0),
    )
}

/// `AppRouteModal`, the Settings and Usage routes' large modal: `dialog` (keyed `key`) on the
/// background, centred in the whole window over its dimmed backdrop inside [`dialog_inset`], so
/// it is [`dialog_size`] large, with 16-point corners; below `sm` it fills the window, square.
/// Escape or a press outside closes it. Returns the backdrop, then the layer.
pub fn route_modal(key: &str, dialog: El, palette: &Palette, window_width: f32) -> [El; 2] {
    let inset = dialog_inset(window_width);
    let mut dialog = dialog
        .role("dialog")
        .w_full()
        .max_w(ROUTE_MODAL_MAX.0)
        .h_full()
        .max_h(ROUTE_MODAL_MAX.1)
        .fill(palette.background);
    if inset > 0.0 {
        dialog = dialog
            .radius(metrics::RADIUS_DIALOG)
            .clip_rounded(metrics::RADIUS_DIALOG)
            .padding(1.0)
            .border(1.0, palette.border)
            // `shadow-2xl/40`.
            .box_shadow(Shadow {
                y: 25.0,
                blur: 50.0,
                spread: -12.0,
                color: Color::BLACK.alpha(if palette.dark { 0.6 } else { 0.4 }),
                ..Shadow::default()
            });
    }
    [
        motion::dialog_backdrop(palette.backdrop(&format!("{key}/scrim"))),
        motion::route_modal_surface(
            col()
                .key(format!("{key}/layer"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(inset)
                .child(dialog.modal(true, App::close_overlay)),
        ),
    ]
}

/// The web's cursors on every view: the pointing hand over anything pressable (`cursor-pointer`
/// on its controls and rows) and `not-allowed` over a disabled control. Set on every run.
pub fn web_cursors<S>(cx: &mut Cx<S>) {
    cx.press_cursor(Cursor::Pointer);
    cx.disabled_cursor(Cursor::NotAllowed);
}

/// A control's interaction as `ui/button.tsx` has it: hover colours land and leave at once (it
/// transitions only its shadow and scale), and the press scales to 97% and back over 150 ms.
pub fn control_feel(control: El) -> El {
    control
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .press_scale(0.97)
        .press_motion(motion::TRANSITION, motion::TRANSITION)
}

/// The leading padding of a top bar that starts at the window's left edge: Rune Kit's 8 points
/// past the macOS traffic lights (`Cx::titlebar_inset`), or `base` where none are drawn there.
#[must_use]
pub fn titlebar_lead(titlebar_inset: f32, base: f32) -> f32 {
    if titlebar_inset > 0.0 {
        base.max(titlebar_inset + 8.0)
    } else {
        base
    }
}

/// A 16-point project monogram tile: the colour's ink at 14% behind the ink itself.
pub fn monogram(badge: &ProjectBadge, palette: &Palette) -> El {
    monogram_at(badge, 16.0, palette)
}

/// [`monogram`] in a `size`-point tile, its type scaled with it.
pub fn monogram_at(badge: &ProjectBadge, size: f32, palette: &Palette) -> El {
    let ink = palette.project_ink(badge.color);
    let scale = size / 16.0;
    let font = type_::MONOGRAM;
    el().size(size, size)
        .radius(size / 4.0)
        .fill(ink.alpha(0.14))
        .center()
        .child(
            text(badge.monogram.clone())
                .font(rune::tok::TextStyle {
                    size: font.size * scale,
                    line_height: font.line_height * scale,
                    ..font
                })
                .color(ink),
        )
}

/// An icon at `size` in `color`.
pub fn glyph(glyph: &'static Icon, size: f32, color: Color) -> El {
    icon(glyph, size).color(color)
}

/// A square, borderless icon button (the web's `ghost` `icon-sm`: 28pt, `--control-radius`).
pub fn icon_button(key: &str, label: &str, glyph_icon: &'static Icon, palette: &Palette) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(metrics::CONTROL_HEIGHT_SM, metrics::CONTROL_HEIGHT_SM)
        .radius(metrics::CONTROL_RADIUS)
        .center()
        .child(glyph(glyph_icon, 16.0, palette.icon_muted));
    button_chrome(control, ButtonLook::Ghost, palette)
}

/// How a text button looks (`ui/button.tsx`'s variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonLook {
    /// `default`: the theme's action colour, with the control highlight on top.
    Primary,
    /// `outline`: the popover fill inside an `--input` hairline.
    Outline,
    /// `ghost`: no chrome until hovered.
    Ghost,
    /// `secondary`: a quiet filled button.
    Secondary,
    /// `destructive-outline`: an outlined button in the destructive ink, tinted when hovered.
    Destructive,
}

/// A text button: `size="sm"` (28pt, `--control-radius`, `text-sm` medium).
pub fn button(key: &str, label: &str, look: ButtonLook, palette: &Palette) -> El {
    let ink = match look {
        ButtonLook::Primary => palette.primary_foreground,
        ButtonLook::Destructive => palette.error,
        ButtonLook::Secondary => palette.secondary_foreground,
        ButtonLook::Outline | ButtonLook::Ghost => palette.foreground,
    };
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(10.0)
        .gap(6.0)
        .center()
        .radius(metrics::CONTROL_RADIUS)
        .child(text(label.to_owned()).font(type_::BODY_MEDIUM).color(ink));
    button_chrome(button, look, palette)
}

/// The fill, outline and states of `look` on `control`, with the web control's feel
/// ([`control_feel`]).
pub fn button_chrome(control: El, look: ButtonLook, palette: &Palette) -> El {
    let control = control_feel(control);
    match look {
        ButtonLook::Primary => control
            .fill(palette.primary)
            .border(1.0, palette.primary)
            .hover_fill(palette.primary.alpha(0.9))
            .box_shadow(Shadow {
                y: 1.0,
                color: Color::WHITE.alpha(0.16),
                inset: true,
                ..Shadow::default()
            })
            .shadow(1.0, 2.0, palette.primary.alpha(0.24)),
        ButtonLook::Outline | ButtonLook::Destructive => {
            let fill = if palette.dark {
                palette.input.alpha(palette.input.a * 0.32)
            } else {
                palette.popover
            };
            let hover = match (look, palette.dark) {
                (ButtonLook::Destructive, _) => palette.destructive.alpha(0.04),
                (_, true) => palette.input.alpha(palette.input.a * 0.64),
                (_, false) => palette.accent.alpha(palette.accent.a * 0.5),
            };
            let control = control
                .fill(fill)
                .border(1.0, palette.input)
                .hover_fill(hover)
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
            if look == ButtonLook::Destructive {
                control.hover_border(palette.destructive.alpha(0.32))
            } else {
                control
            }
        }
        ButtonLook::Ghost => control
            .hover_fill(palette.accent)
            .press_fill(palette.accent),
        ButtonLook::Secondary => {
            let fill = palette.surface_secondary;
            control
                .fill(fill)
                .hover_fill(fill.alpha(fill.a * 0.9))
                .press_fill(fill.alpha(fill.a * 0.8))
        }
    }
}

/// A thread status: its glyph, colour and words, or `None` when the row shows its age.
pub fn status_style(status: RowStatus, palette: &Palette) -> Option<(&'static Icon, Color)> {
    match status {
        RowStatus::Working => Some((&icons::LOADER, palette.info)),
        RowStatus::Waiting => Some((&icons::CIRCLE_DASHED, palette.muted)),
        RowStatus::Approval => Some((&icons::SHIELD_ALERT, palette.warning)),
        RowStatus::Done => Some((&icons::CIRCLE_CHECK, palette.success)),
        RowStatus::Failed => Some((&icons::CIRCLE_X, palette.error)),
        RowStatus::Idle => None,
    }
}

/// The status slot of a row: a coloured glyph and word, or the muted age.
pub fn status_badge(status: RowStatus, meta: &str, palette: &Palette) -> El {
    match status_style(status, palette) {
        Some((glyph_icon, color)) => row()
            .gap(4.0)
            .center_y()
            .child(glyph(glyph_icon, 13.0, color))
            .child(text(meta.to_owned()).font(type_::SMALL_MEDIUM).color(color)),
        None => text(meta.to_owned())
            .font(type_::SMALL)
            .color(palette.secondary),
    }
}

/// Whether key caps read the macOS way (`⌘K`, not `Ctrl+K`).
pub const MAC: bool = cfg!(target_os = "macos");

/// A shortcut written the portable way (`Ctrl K`, `Ctrl+Shift+G`, `Mod+,`) as this platform
/// shows it (`formatShortcutLabel`): `⌘⇧G` on macOS, where `Ctrl`/`Mod` is the command key,
/// and `Ctrl+Shift+G` elsewhere. Anything that is not a chord (`Enter`, `↑↓`) passes through.
#[must_use]
pub fn shortcut_label(spec: &str, mac: bool) -> String {
    let parts: Vec<&str> = spec
        .split(|c: char| c.is_whitespace() || c == '+')
        .filter(|part| !part.is_empty())
        .collect();
    let modifier = |part: &str| {
        let lower = part.to_ascii_lowercase();
        let named = match lower.as_str() {
            "ctrl" | "control" | "mod" | "cmd" | "command" | "meta" | "⌘" => ("⌘", "Ctrl"),
            "shift" | "⇧" => ("⇧", "Shift"),
            "alt" | "option" | "opt" | "⌥" => ("⌥", "Alt"),
            _ => return None,
        };
        Some(if mac { named.0 } else { named.1 })
    };
    if parts.len() < 2 || modifier(parts[0]).is_none() {
        return spec.to_owned();
    }
    let keys: Vec<String> = parts
        .iter()
        .map(|part| {
            modifier(part).map_or_else(
                || {
                    if part.chars().count() == 1 {
                        part.to_uppercase()
                    } else {
                        (*part).to_owned()
                    }
                },
                str::to_owned,
            )
        })
        .collect();
    keys.join(if mac { "" } else { "+" })
}

/// The primary modifier with `key`: `⌘K` on macOS, `Ctrl+K` elsewhere.
#[must_use]
pub fn mod_key(key: &str) -> String {
    shortcut_label(&format!("Ctrl {key}"), MAC)
}

/// A keyboard hint chip (`ui/kbd.tsx`): 20pt, `rounded-sm`, the foreground's 7% wash. The keys
/// read as this platform writes them ([`shortcut_label`]).
pub fn kbd(keys: &str, palette: &Palette) -> El {
    el().px(4.0)
        .h(20.0)
        .min_w(20.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .fill(palette.wash(0.07))
        .child(
            text(shortcut_label(keys, MAC))
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::shortcut_label;
    use crate::app::{App, Overlay};
    use crate::view::settings::SettingsSection;

    const DT: f64 = 1.0 / 60.0;

    fn window() -> Runtime<App> {
        let mut runtime = crate::app()
            .init(App::default)
            .headless_runtime((1440.0, 900.0), Env::new(true, 2.0));
        runtime.frame(0.0);
        run(&mut runtime, 0.5);
        runtime
    }

    /// Frames for `seconds`; whether the last one still animated.
    fn run(runtime: &mut Runtime<App>, seconds: f64) -> bool {
        let (mut animating, mut elapsed) = (false, 0.0);
        while elapsed < seconds - 1e-9 {
            animating = runtime.frame(DT);
            elapsed += DT;
        }
        animating
    }

    /// `change` as a press or key would make it, then its first frame.
    fn act(runtime: &mut Runtime<App>, change: impl FnOnce(&mut App) + 'static) {
        runtime.update(move |app, tx| {
            change(app);
            tx.animated();
        });
        runtime.frame(DT);
    }

    fn pose(runtime: &Runtime<App>, key: &str) -> (f32, f32) {
        let opacity = runtime.presented(key).expect("on screen").1;
        (
            runtime.presented_pose(key).expect("on screen").scale(),
            opacity,
        )
    }

    #[test]
    fn the_palette_opens_like_the_web_dialog_and_comes_to_rest() {
        let mut runtime = window();
        act(&mut runtime, |app| app.open_overlay(Overlay::Palette));
        let (scale, opacity) = pose(&runtime, "palette/layer");
        assert!(
            scale < 0.99 && opacity < 0.3,
            "scales in from 98%: {scale} {opacity}"
        );
        assert!(
            runtime.presented("palette/scrim").expect("scrim").1 < 0.3,
            "the scrim fades in with it"
        );
        let panel = runtime.presented("palette").expect("dialog").0;
        let layer = runtime.presented("palette/layer").expect("layer").0;
        assert!(
            (panel[1] + panel[3] / 2.0 - (layer[1] + layer[3] / 2.0)).abs() < 0.5,
            "the layer is the dialog's own height, so it pivots on the dialog: {panel:?} {layer:?}"
        );
        assert!(!run(&mut runtime, 0.25), "at rest after 200 ms");
        assert_eq!(pose(&runtime, "palette/layer"), (1.0, 1.0));

        let next = format!("palette/{}", runtime.state.palette_items[1].key);
        act(&mut runtime, |app| app.palette_move(1));
        let highlighted = runtime
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&next));
        assert!(
            highlighted.is_some_and(|row| row.fill.a > 0.0),
            "the highlight is on the next row in the first frame"
        );
        assert!(!runtime.frame(DT), "and nothing fades after it");

        act(&mut runtime, App::close_overlay);
        assert!(pose(&runtime, "palette/layer").1 < 1.0, "fades out");
        assert!(!run(&mut runtime, 0.25), "at rest after 200 ms");
        assert!(runtime.presented("palette/layer").is_none());
        assert!(runtime.presented("palette/scrim").is_none());
    }

    #[test]
    fn settings_opens_on_the_route_modal_curve_and_its_menus_cut() {
        let mut runtime = window();
        act(&mut runtime, |app| app.open_overlay(Overlay::Settings));
        let (scale, opacity) = pose(&runtime, "settings/layer");
        assert!(
            scale < 1.0 && opacity < 0.5,
            "scales in from 98.5%: {scale} {opacity}"
        );
        assert!(!run(&mut runtime, 0.2), "at rest after 150 ms");
        assert_eq!(pose(&runtime, "settings/layer"), (1.0, 1.0));

        act(&mut runtime, |app| {
            app.settings_ui.menu = Some(crate::view::settings::general::NAVIGATION_MENU);
        });
        let menu = format!(
            "settings/{}/menu",
            crate::view::settings::general::NAVIGATION_MENU
        );
        assert_eq!(
            pose(&runtime, &menu),
            (1.0, 1.0),
            "a select list opens whole"
        );
        act(&mut runtime, |app| app.settings_ui.menu = None);
        assert!(
            runtime.presented(&menu).is_none(),
            "and closes in one frame"
        );
        assert!(
            !run(&mut runtime, 0.4),
            "the trigger's ring fades back and rests"
        );

        act(&mut runtime, |app| {
            app.open_settings_section(SettingsSection::Appearance);
        });
        assert!(
            runtime.presented("settings/section/general").is_none(),
            "the old page leaves whole"
        );
        assert_eq!(
            runtime
                .presented("settings/section/appearance")
                .expect("the new page")
                .1,
            1.0,
            "and the new one is there at once"
        );
    }

    #[test]
    fn hiding_the_sidebar_glides_the_workspace_over_and_rests() {
        let mut runtime = window();
        let header = runtime.presented("header").expect("header").0;
        assert_eq!(header[0], 256.0);
        act(&mut runtime, App::hide_sidebar);
        assert_eq!(
            runtime.presented("header/sidebar").expect("Show sidebar").1,
            1.0,
            "the header's Show sidebar is there whole at once"
        );
        let gliding = runtime.presented("header").expect("header").0[0];
        assert!(0.0 < gliding && gliding < 256.0, "on its way: {gliding}");
        let sidebar = runtime.presented("sidebar").expect("sliding out").0;
        assert_eq!(sidebar[2], 256.0, "slides out whole: {sidebar:?}");
        assert!(
            (sidebar[0] + sidebar[2] - gliding).abs() < 1.0,
            "the workspace rides the sidebar's edge: {sidebar:?} {gliding}"
        );
        run(&mut runtime, 0.22);
        let landed = runtime.presented("header").expect("header").0[0];
        assert!(landed < 1.0, "in place within a quarter second: {landed}");
        assert!(!run(&mut runtime, 1.0), "at rest");
        assert_eq!(runtime.presented("header").expect("header").0[0], 0.0);
        assert!(runtime.presented("sidebar").is_none());

        act(&mut runtime, App::show_sidebar);
        assert!(runtime.presented("sidebar").expect("sliding in").0[0] < 0.0);
        assert!(!run(&mut runtime, 1.0), "at rest");
        assert_eq!(runtime.presented("header").expect("header").0[0], 256.0);
    }

    #[test]
    fn shortcuts_read_the_way_each_platform_writes_them() {
        assert_eq!(shortcut_label("Ctrl K", true), "⌘K");
        assert_eq!(shortcut_label("Ctrl K", false), "Ctrl+K");
        assert_eq!(shortcut_label("Ctrl Shift G", true), "⌘⇧G");
        assert_eq!(shortcut_label("mod+shift+n", false), "Ctrl+Shift+N");
        assert_eq!(shortcut_label("Ctrl ,", true), "⌘,");
        for plain in ["Enter", "Esc", "↑↓", "Search  Ctrl K"] {
            assert_eq!(shortcut_label(plain, true), plain);
        }
    }
}
