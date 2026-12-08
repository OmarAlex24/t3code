//! The settings dialog: appearance (this window's own look: light, dark or the system's, and the
//! theme), and the server settings it can edit safely, validated before `server.updateSettings`,
//! with the configured providers. Laid out as `settingsLayout.tsx`: titled sections over grouped,
//! hairline-divided rows.

use rune::{Color, El, Icon, ScrollSpec, Shadow, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::commands::RuntimeMode;
use t3_client_runtime::settings::{SettingsDraft, SettingsField, StreamingMode};
use t3_client_runtime::store::SettingsSave;

use crate::app::{App, Panel, ThemeChoice};
use crate::icons;
use crate::theme::{
    EnvironmentTheme, Palette, ThemePreset, metrics, mix_srgb, resolve, srgb, type_,
};
use crate::view::parts::{KEYBOARD, LAPTOP, MOON, PLUG, SUN};
use crate::view::{ButtonLook, button, glyph, icon_button};

/// The dialog's inner padding (`DialogHeader`'s `p-6`).
const INSET: f32 = 24.0;
/// The gap between the mode tiles.
const TILE_GAP: f32 = 12.0;
/// A mode tile's wireframe height (`h-[8.75rem]` scaled to the dialog).
const WIREFRAME_HEIGHT: f32 = 104.0;
/// The settings navigation's width.
const NAV_WIDTH: f32 = 200.0;

/// The page the settings dialog shows (`SettingsSidebarNav`'s sections).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsTab {
    /// New threads, the server and this window's light or dark.
    #[default]
    General,
    /// Light, dark or the system's, and the theme.
    Appearance,
    /// The configured providers.
    Providers,
}

impl SettingsTab {
    /// Every page, in navigation order.
    pub const ALL: [Self; 3] = [Self::General, Self::Appearance, Self::Providers];

    /// Its name in the navigation.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Providers => "Providers",
        }
    }

    fn glyph(self) -> &'static Icon {
        match self {
            Self::General => &icons::SETTINGS,
            Self::Appearance => &icons::SUN_MOON,
            Self::Providers => &icons::BRAIN,
        }
    }
}

fn segmented<T: Copy + PartialEq + 'static>(
    key: &str,
    options: &[(T, &str)],
    current: T,
    pick: fn(&mut App, T),
    palette: &Palette,
) -> El {
    let mut track = row()
        .key(key.to_owned())
        .role("radiogroup")
        .h(metrics::CONTROL_HEIGHT)
        .padding(2.0)
        .gap(2.0)
        .radius(metrics::CONTROL_RADIUS)
        .fill(palette.wash(if palette.dark { 0.06 } else { 0.05 }));
    for (value, label) in options {
        let value = *value;
        let selected = value == current;
        let mut segment = row()
            .key(format!("{key}/{label}"))
            .role("radio")
            .checked(selected)
            .label((*label).to_owned())
            .h_full()
            .px(12.0)
            .center()
            .radius(metrics::CONTROL_RADIUS - 2.0)
            .on_press(move |app: &mut App| pick(app, value))
            .child(
                text((*label).to_owned())
                    .font(type_::SMALL_MEDIUM)
                    .color(if selected {
                        palette.foreground
                    } else {
                        palette.muted
                    }),
            );
        segment = if selected {
            segment
                .fill(if palette.dark {
                    palette.input
                } else {
                    palette.popover
                })
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.08))
        } else {
            segment.hover_fill(palette.wash(0.04))
        };
        track = track.child(segment);
    }
    track
}

/// `ui/switch.tsx` at desktop size: a 30×18 track, the action colour when on.
fn switch(key: &str, on: bool, flip: fn(&mut SettingsDraft), palette: &Palette) -> El {
    let knob = el()
        .size(14.0, 14.0)
        .radius(7.0)
        .fill(if on || !palette.dark {
            palette.background
        } else {
            palette.muted
        })
        .shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
    let track = row()
        .key(key.to_owned())
        .role("switch")
        .checked(on)
        .size(30.0, 18.0)
        .padding(2.0)
        .radius(9.0)
        .center_y()
        .fill(if on { palette.primary } else { palette.input })
        .on_press(move |app: &mut App| app.edit_settings(flip));
    if on {
        track.justify_end().child(knob)
    } else {
        track.child(knob)
    }
}

/// A row of a settings group: a title and a line on what it does, the control at the right.
fn setting(title: &str, detail: &str, control: El, palette: &Palette) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(title.to_owned())
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground),
                )
                .child(
                    text(detail.to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .wrap(),
                ),
        )
        .child(control)
}

/// `SettingsGroup`: the rows in one outlined card, a hairline between each.
fn group(rows: Vec<El>, palette: &Palette) -> El {
    let divider = palette.hairline(0.5);
    col()
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card.alpha(palette.card.a * 0.4))
        .border(1.0, palette.hairline(0.6))
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(0.05),
            ..Shadow::default()
        })
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            if index == 0 {
                row
            } else {
                row.border_sides([1.0, 0.0, 0.0, 0.0], divider)
            }
        }))
}

/// `SettingsSection`: a `text-base` semibold title (and an action at its right) over `body`.
fn section(title: &str, action: Option<El>, body: El, palette: &Palette) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_h(28.0)
                .px(16.0)
                .gap(16.0)
                .center_y()
                .child(
                    text(title.to_owned())
                        .font(type_::HEADING)
                        .color(palette.foreground)
                        .grow(1.0),
                )
                .children(action),
        )
        .child(body)
}

fn status_badge(words: String, ready: bool, palette: &Palette) -> El {
    let ink = if ready {
        palette.success
    } else {
        palette.warning
    };
    row()
        .gap(6.0)
        .center_y()
        .px(6.0)
        .h(20.0)
        .radius(metrics::RADIUS_SM)
        .fill(ink.alpha(if palette.dark { 0.16 } else { 0.08 }))
        .child(el().size(6.0, 6.0).radius(3.0).fill(ink))
        .child(text(words).font(type_::SMALL_MEDIUM).color(ink))
}

fn providers(app: &App, palette: &Palette) -> El {
    if app.vm.settings.providers.is_empty() {
        return group(
            vec![
                text("No providers are configured.")
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .px(16.0)
                    .py(14.0),
            ],
            palette,
        );
    }
    let rows = app
        .vm
        .settings
        .providers
        .iter()
        .map(|provider| {
            let models = provider.models.len();
            row()
                .key(format!("settings/provider/{}", provider.instance_id))
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(12.0)
                .center_y()
                .child(
                    el().size(28.0, 28.0)
                        .radius(metrics::RADIUS_MD - 2.0)
                        .center()
                        .fill(palette.card)
                        .border(1.0, palette.border)
                        .child(glyph(&icons::REPLAY, 15.0, palette.icon_muted)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(provider.display_name.clone())
                                .font(type_::BODY_MEDIUM)
                                .color(palette.foreground)
                                .truncate(),
                        )
                        .child(
                            text(format!(
                                "{} · {models} model{}",
                                provider.instance_id,
                                if models == 1 { "" } else { "s" }
                            ))
                            .font(type_::SMALL)
                            .color(palette.muted)
                            .truncate(),
                        ),
                )
                .child(status_badge(
                    if provider.enabled {
                        provider.status.clone()
                    } else {
                        "disabled".to_owned()
                    },
                    provider.status == "ready",
                    palette,
                ))
        })
        .collect();
    group(rows, palette)
}

fn footer(app: &App, palette: &Palette) -> El {
    let (words, ink) = if app.settings_errors.is_empty() {
        match &app.vm.settings.save {
            SettingsSave::Idle => (String::new(), palette.muted),
            SettingsSave::Saving => ("Saving…".to_owned(), palette.muted),
            SettingsSave::Saved => ("Saved to the server.".to_owned(), palette.success),
            SettingsSave::Failed(reason) => (format!("Not saved: {reason}"), palette.error),
        }
    } else {
        (
            "Fix the highlighted field to save.".to_owned(),
            palette.error,
        )
    };
    let mut save = button(
        "settings/save",
        "Save changes",
        ButtonLook::Primary,
        palette,
    );
    save = if app.settings_errors.is_empty() && app.settings_draft.is_some() {
        save.on_press(App::save_settings)
    } else {
        save.disabled(true).opacity(0.64)
    };
    row()
        .key("settings/footer")
        .w_full()
        .px(INSET)
        .py(14.0)
        .gap(8.0)
        .center_y()
        .fill(palette.surface_muted.alpha(palette.surface_muted.a * 0.72))
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
        .child(
            text(words)
                .key("settings/status")
                .role("status")
                .font(type_::SMALL)
                .color(ink)
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .child(
            button("settings/cancel", "Close", ButtonLook::Outline, palette)
                .on_press(App::close_overlay),
        )
        .child(save)
}

fn directory(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let error = app
        .settings_errors
        .iter()
        .find(|error| error.field == SettingsField::WorktreesDirectory);
    let input = TextInput::new(&app.settings_directory)
        .placeholder("Default (inside the server's state folder)")
        .label("Worktrees directory")
        .width(None)
        .invalid(error.is_some())
        .on_edit(|app: &mut App| &mut app.settings_directory)
        .on_change(|app: &mut App, _: &mut Tx| app.edit_settings(|_| {}))
        .build(&kit);
    let mut block = col()
        .w_full()
        .gap(4.0)
        .px(16.0)
        .pt(12.0)
        .pb(14.0)
        .child(
            text("Worktrees directory")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text("Where new thread worktrees are created on the server. Use an absolute path.")
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        )
        .child(el().key("settings/worktrees").w_full().mt(8.0).child(input));
    if let Some(error) = error {
        block = block.child(
            text(error.message.clone())
                .key("settings/worktrees-error")
                .role("alert")
                .font(type_::SMALL)
                .color(palette.error),
        );
    }
    block
}

/// A block of the wireframe at a fraction of its size.
fn block(size: (f32, f32), rect: [f32; 4], fill: Color) -> El {
    let (width, height) = size;
    el().absolute(rect[0] * width, rect[1] * height)
        .size(rect[2] * width, rect[3] * height)
        .fill(fill)
}

/// `ThemeWireframe`: a miniature window in `colors` (sidebar, a turn, the composer and a
/// floating card), `size` points.
fn wireframe(colors: &Palette, size: (f32, f32)) -> El {
    let (width, height) = size;
    let line = srgb(0x7f_7f7f).alpha(0.25);
    let sidebar_rows = [
        ([0.03, 0.22, 0.16, 0.07], colors.accent),
        (
            [0.03, 0.32, 0.16, 0.07],
            colors.message.alpha(colors.message.a * 0.7),
        ),
        (
            [0.03, 0.42, 0.16, 0.07],
            colors.message.alpha(colors.message.a * 0.5),
        ),
    ];
    let composer = (0.68 * width, 0.15 * height);
    let card = (0.2 * width, 0.46 * height);
    let card_dots = [srgb(0x34_d399), colors.primary, srgb(0xfb_bf24)];
    el().size(width, height)
        .fill(colors.background)
        .child(
            block(size, [0.0, 0.0, 0.22, 1.0], colors.sidebar)
                .border_sides([0.0, 1.0, 0.0, 0.0], line),
        )
        .child(
            block(size, [0.03, 0.08, 0.16, 0.08], colors.card)
                .radius(3.0)
                .border(1.0, line),
        )
        .children(
            sidebar_rows
                .into_iter()
                .map(|(rect, fill)| block(size, rect, fill).radius(3.0)),
        )
        .child(block(size, [0.48, 0.11, 0.24, 0.09], colors.message).radius(4.0))
        .child(block(size, [0.27, 0.28, 0.34, 0.05], line).radius(2.0))
        .child(block(size, [0.27, 0.38, 0.26, 0.05], line).radius(2.0))
        .child(
            row()
                .absolute(0.26 * width, 0.77 * height)
                .size(composer.0, composer.1)
                .px(4.0)
                .justify_between()
                .center_y()
                .radius(3.0)
                .fill(colors.card)
                .border(1.0, line)
                .child(
                    el().size(0.34 * composer.0, 0.26 * composer.1)
                        .radius(composer.1)
                        .fill(line.alpha(line.a * 0.7)),
                )
                .child(
                    el().size(0.58 * composer.1, 0.58 * composer.1)
                        .radius(composer.1)
                        .fill(colors.primary),
                ),
        )
        .child(
            col()
                .absolute(0.75 * width, 0.08 * height)
                .size(card.0, card.1)
                .px(0.11 * card.0)
                .pt(0.1 * card.1)
                .gap(0.1 * card.1)
                .radius(4.0)
                .fill(colors.card)
                .border(1.0, line)
                .shadow(2.0, 5.0, Color::BLACK.alpha(0.14))
                .children(card_dots.into_iter().map(|dot| {
                    row()
                        .h(0.2 * card.1)
                        .gap(3.0)
                        .center_y()
                        .child(
                            el().size(0.26 * 0.2 * card.1, 0.26 * 0.2 * card.1)
                                .radius(card.1)
                                .fill(dot.alpha(0.55)),
                        )
                        .child(
                            el().size(0.52 * card.0, 0.3 * 0.2 * card.1)
                                .radius(1.0)
                                .fill(line),
                        )
                })),
        )
}

/// The wireframe's width in a mode tile when the window is `window_width` wide.
fn wireframe_width(window_width: f32) -> f32 {
    let dialog = (window_width - 64.0).min(metrics::SETTINGS_WIDTH);
    let tile = (dialog - NAV_WIDTH - 2.0 * INSET - 2.0 * TILE_GAP) / 3.0;
    (tile - 18.0).max(60.0)
}

/// One of the System / Light / Dark tiles: the theme drawn in that mode, its name under it.
fn mode_tile(mode: ThemeChoice, app: &App, palette: &Palette, width: f32) -> El {
    let size = (width, WIREFRAME_HEIGHT);
    let light = resolve(&app.theme_id, false, &app.environment_themes);
    let dark = resolve(&app.theme_id, true, &app.environment_themes);
    let picture = match mode {
        ThemeChoice::Light => wireframe(&light, size),
        ThemeChoice::Dark => wireframe(&dark, size),
        ThemeChoice::System => {
            let half = width / 2.0;
            el().size(width, WIREFRAME_HEIGHT)
                .fill(palette.border)
                .child(wireframe(&light, size).absolute(0.0, 0.0))
                .child(
                    el().absolute(half + 1.0, 0.0)
                        .size(half - 1.0, WIREFRAME_HEIGHT)
                        .clip_rounded(0.0)
                        .child(wireframe(&dark, size).absolute(-(half + 1.0), 0.0)),
                )
        }
    };
    let active = app.theme == mode;
    let tile = col()
        .key(format!("settings/appearance/{}", mode.label()))
        .role("radio")
        .label(mode.label())
        .checked(active)
        .padding(8.0)
        .gap(6.0)
        .items_center()
        .radius(metrics::RADIUS_LG)
        .on_press(move |app: &mut App| app.set_appearance_mode(mode))
        .child(
            el().size(width, WIREFRAME_HEIGHT)
                .radius(metrics::RADIUS_MD)
                .clip_rounded(metrics::RADIUS_MD)
                .border(1.0, palette.hairline(0.6))
                .child(picture),
        )
        .child(
            text(mode.label())
                .font(type_::SMALL_MEDIUM)
                .color(if active {
                    palette.foreground
                } else {
                    palette.muted
                }),
        );
    if active {
        tile.fill(palette.accent.alpha(palette.accent.a * 0.3))
            .border(1.0, Color::TRANSPARENT)
            .box_shadow(ring(palette.ring, 2.0))
    } else {
        tile.fill(palette.card.alpha(palette.card.a * 0.6))
            .border(1.0, palette.hairline(0.7))
            .hover_fill(palette.accent.alpha(palette.accent.a * 0.1))
    }
}

/// An inset ring of `width` points (`ring-* ring-inset`).
fn ring(color: Color, width: f32) -> Shadow {
    Shadow {
        spread: width,
        color,
        inset: true,
        ..Shadow::default()
    }
}

/// The colours a theme's preview circle blends: its canvas, accent and action colour.
fn preview_colors(theme: Option<ThemePreset>, colors: &Palette) -> (Color, Color, Color) {
    match (theme, colors.dark) {
        // `STANDARD_THEME_PREVIEW_COLORS`: T3 Code's circles use their own preview swatches.
        (Some(ThemePreset::T3Code), false) => (srgb(0xfc_fcfc), srgb(0xf4_f4f5), srgb(0x4f_46e5)),
        (Some(ThemePreset::T3Code), true) => (srgb(0x0a_0a0a), srgb(0x1c_1c1f), srgb(0x8b_9cff)),
        _ => (colors.background, colors.ring, colors.primary),
    }
}

/// The farthest corner of a `size` square from `center` (CSS `radial-gradient`'s default).
fn farthest_corner(center: [f32; 2], size: f32) -> f32 {
    let dx = center[0].max(1.0 - center[0]) * size;
    let dy = center[1].max(1.0 - center[1]) * size;
    dx.hypot(dy)
}

/// `ThemePreviewCircle`: the canvas toned by the accent's and the action colour's glows.
fn preview_circle(theme: Option<ThemePreset>, colors: &Palette, surround: Color) -> El {
    const SIZE: f32 = 52.0;
    let (canvas, accent, action) = preview_colors(theme, colors);
    let (target, accent_at, action_at, edge) = if colors.dark {
        (
            srgb(0x09_090b),
            [0.28, 0.78],
            [0.82, 0.18],
            Color::WHITE.alpha(0.14),
        )
    } else {
        (
            srgb(0xff_ffff),
            [0.72, 0.22],
            [0.18, 0.82],
            Color::BLACK.alpha(0.1),
        )
    };
    let middle = if colors.dark { 0.62 } else { 0.72 };
    el().size(SIZE + 4.0, SIZE + 4.0)
        .radius(SIZE)
        .fill(surround)
        .center()
        .shadow(
            1.0,
            2.0,
            Color::BLACK.alpha(if colors.dark { 0.18 } else { 0.08 }),
        )
        .child(
            el().size(SIZE, SIZE)
                .radius(SIZE / 2.0)
                .fill(mix_srgb(canvas, target, 0.2))
                .radial_gradient(
                    accent_at,
                    farthest_corner(accent_at, SIZE),
                    [
                        (0.0, accent),
                        (0.28, accent.alpha(accent.a * middle)),
                        (0.58, accent.alpha(0.0)),
                    ],
                )
                .border(1.0, edge)
                .child(
                    el().absolute(0.0, 0.0)
                        .size(SIZE, SIZE)
                        .radius(SIZE / 2.0)
                        .radial_gradient(
                            action_at,
                            farthest_corner(action_at, SIZE),
                            [(0.0, action.alpha(0.45)), (0.55, action.alpha(0.0))],
                        ),
                ),
        )
}

/// A preview circle as a button: picks the theme in that mode.
fn mode_circle(
    key: String,
    id: &str,
    theme: Option<ThemePreset>,
    colors: &Palette,
    picked: bool,
    palette: &Palette,
) -> El {
    let dark = colors.dark;
    let id = id.to_owned();
    let mode = if dark {
        ThemeChoice::Dark
    } else {
        ThemeChoice::Light
    };
    let mut circle = el()
        .key(key)
        .role("button")
        .label(if dark {
            "Use in dark mode"
        } else {
            "Use in light mode"
        })
        .size(68.0, 68.0)
        .radius(34.0)
        .center()
        .on_press(move |app: &mut App| {
            app.set_theme(&id);
            app.set_appearance_mode(mode);
        })
        .child(preview_circle(theme, colors, palette.background));
    if picked {
        let glyph_icon: &'static Icon = if dark { &MOON } else { &SUN };
        circle = circle.box_shadow(ring(palette.ring, 2.0)).child(
            el().pin(None, None, Some(2.0), Some(2.0))
                .size(20.0, 20.0)
                .radius(10.0)
                .center()
                .fill(palette.background)
                .border(1.0, palette.hairline(0.7))
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.08))
                .child(glyph(glyph_icon, 12.0, palette.foreground)),
        );
    }
    circle
}

/// A theme in the library (`ThemeLibraryCard`): its light and dark circles over its name.
fn theme_card(
    id: &str,
    label: &str,
    theme: Option<ThemePreset>,
    variants: &[Option<Palette>; 2],
    app: &App,
    palette: &Palette,
) -> El {
    let active = app.theme_id == id
        || (theme == Some(ThemePreset::T3Code) && ThemePreset::from_id(&app.theme_id) == theme);
    let picked = |dark: bool| {
        active
            && match app.theme {
                ThemeChoice::System => true,
                ThemeChoice::Light => !dark,
                ThemeChoice::Dark => dark,
            }
    };
    let owned = id.to_owned();
    let circles = row()
        .w_full()
        .min_h(64.0)
        .px(12.0)
        .pt(12.0)
        .gap(10.0)
        .center()
        .children(variants.iter().flatten().map(|colors| {
            mode_circle(
                format!(
                    "settings/theme-card/{id}/{}",
                    if colors.dark { "dark" } else { "light" }
                ),
                id,
                theme,
                colors,
                picked(colors.dark),
                palette,
            )
        }));
    let card = col()
        .key(format!("settings/theme-card/{id}"))
        .role("radio")
        .label(label.to_owned())
        .checked(active)
        .radius(metrics::RADIUS_LG)
        .clip_rounded(metrics::RADIUS_LG)
        .on_press(move |app: &mut App| app.set_theme(&owned))
        .child(circles)
        .child(
            text(label.to_owned())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .px(12.0)
                .pt(8.0)
                .pb(12.0),
        );
    if active {
        card.fill(palette.accent.alpha(palette.accent.a * 0.3))
            .border(1.0, Color::TRANSPARENT)
            .box_shadow(ring(palette.ring, 1.0))
    } else {
        card.fill(palette.card.alpha(palette.card.a * 0.6))
            .border(1.0, palette.hairline(0.7))
            .hover_fill(palette.accent.alpha(palette.accent.a * 0.1))
    }
}

fn environment_card(theme: &EnvironmentTheme, app: &App, palette: &Palette) -> El {
    let variants = [false, true].map(|dark| {
        theme
            .colors(dark)
            .map(|colors| Palette::from_theme(&colors, dark))
    });
    theme_card(&theme.id, &theme.label, None, &variants, app, palette)
}

/// Settings → Appearance: the System / Light / Dark tiles, then the theme library.
fn appearance(app: &App, palette: &Palette, window_width: f32) -> El {
    let width = wireframe_width(window_width);
    let tiles = row()
        .key("settings/appearance")
        .role("radiogroup")
        .label("Appearance mode")
        .w_full()
        .gap(TILE_GAP)
        .children(
            ThemeChoice::ALL
                .into_iter()
                .map(|mode| mode_tile(mode, app, palette, width)),
        );
    let library = el()
        .key("settings/themes")
        .role("radiogroup")
        .label("Themes")
        .w_full()
        .auto_fit_columns(256.0)
        .gap(8.0)
        .children(ThemePreset::ALL.into_iter().map(|preset| {
            theme_card(
                preset.id(),
                preset.label(),
                Some(preset),
                &[false, true].map(|dark| Some(Palette::from_theme(&preset.colors(dark), dark))),
                app,
                palette,
            )
        }))
        .children(
            app.environment_themes
                .iter()
                .map(|theme| environment_card(theme, app, palette)),
        );
    section(
        "Appearance",
        None,
        col().w_full().gap(16.0).child(tiles).child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    text("Themes")
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.muted)
                        .px(4.0),
                )
                .child(library),
        ),
        palette,
    )
}

fn new_threads(draft: &SettingsDraft, palette: &Palette) -> El {
    section(
        "New threads",
        None,
        group(
            vec![
                setting(
                    "Default runtime mode",
                    "What agents in new threads may do without asking.",
                    segmented(
                        "settings/runtime-mode",
                        &[
                            (RuntimeMode::ApprovalRequired, "Ask"),
                            (RuntimeMode::AutoAcceptEdits, "Edits"),
                            (RuntimeMode::FullAccess, "Full"),
                        ],
                        draft.default_runtime_mode,
                        |app, mode| app.edit_settings(|draft| draft.default_runtime_mode = mode),
                        palette,
                    ),
                    palette,
                ),
                setting(
                    "Response streaming",
                    "Show replies paragraph by paragraph, or once the turn ends.",
                    segmented(
                        "settings/streaming",
                        &StreamingMode::ALL.map(|mode| (mode, mode.label())),
                        draft.streaming,
                        |app, mode| app.edit_settings(|draft| draft.streaming = mode),
                        palette,
                    ),
                    palette,
                ),
            ],
            palette,
        ),
        palette,
    )
}

fn server(app: &App, draft: &SettingsDraft, palette: &Palette) -> El {
    section(
        "Server",
        None,
        group(
            vec![
                setting(
                    "Keep awake while agents work",
                    "Hold off system sleep while a run is active.",
                    switch(
                        "settings/keep-awake",
                        draft.keep_awake,
                        |draft| draft.keep_awake = !draft.keep_awake,
                        palette,
                    ),
                    palette,
                ),
                setting(
                    "Check providers for updates",
                    "Look for new versions of the agent CLIs.",
                    switch(
                        "settings/update-checks",
                        draft.provider_update_checks,
                        |draft| draft.provider_update_checks = !draft.provider_update_checks,
                        palette,
                    ),
                    palette,
                ),
                setting(
                    "Continue threads after an update",
                    "Resume running threads when the server restarts for an update.",
                    switch(
                        "settings/continue-after-update",
                        draft.continue_after_update,
                        |draft| draft.continue_after_update = !draft.continue_after_update,
                        palette,
                    ),
                    palette,
                ),
                directory(app, palette),
            ],
            palette,
        ),
        palette,
    )
}

/// General's first row: this window's light or dark, kept on this device.
fn theme_row(app: &App, palette: &Palette) -> El {
    section(
        "Appearance",
        None,
        group(
            vec![setting(
                "Theme",
                "How this window looks. Kept on this device.",
                segmented(
                    "settings/theme",
                    &ThemeChoice::ALL.map(|choice| (choice, choice.label())),
                    app.theme,
                    App::set_appearance_mode,
                    palette,
                ),
                palette,
            )],
            palette,
        ),
        palette,
    )
}

fn general(app: &App, palette: &Palette) -> El {
    let page = body().child(theme_row(app, palette));
    match &app.settings_draft {
        Some(draft) => page
            .child(new_threads(draft, palette))
            .child(server(app, draft, palette)),
        None => page.child(server_pending(app, palette)),
    }
}

fn providers_page(app: &App, palette: &Palette) -> El {
    let list = if app.settings_draft.is_some() {
        providers(app, palette)
    } else {
        server_pending(app, palette)
    };
    body().child(section(
        "Providers",
        Some(
            button(
                "settings/refresh-providers",
                "Refresh",
                ButtonLook::Outline,
                palette,
            )
            .on_press(App::refresh_providers),
        ),
        list,
        palette,
    ))
}

fn body() -> El {
    col().w_full().px(INSET).pt(20.0).pb(INSET).gap(32.0)
}

/// A row of the settings navigation (`SidebarMenuButton`): 32pt, `--control-radius`.
fn nav_row(
    key: &str,
    label: &str,
    glyph_icon: &'static Icon,
    active: bool,
    palette: &Palette,
) -> El {
    let entry = row()
        .key(key.to_owned())
        .role("tab")
        .label(label.to_owned())
        .checked(active)
        .w_full()
        .h(metrics::CONTROL_HEIGHT)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .hover_fill(palette.row_hover)
        .press_fill(palette.row_active)
        .child(glyph(glyph_icon, 16.0, palette.sidebar_muted))
        .child(
            text(label.to_owned())
                .font(if active {
                    type_::BODY_MEDIUM
                } else {
                    type_::BODY
                })
                .color(palette.sidebar_foreground)
                .truncate(),
        );
    if active {
        entry
            .fill(palette.row_selected)
            .hover_fill(palette.row_selected)
    } else {
        entry
    }
}

fn nav(app: &App, palette: &Palette) -> El {
    let link = |key: &str, label: &str, glyph_icon: &'static Icon, panel: Panel| {
        nav_row(key, label, glyph_icon, false, palette)
            .on_press(move |app: &mut App| app.open_panel(panel))
    };
    col()
        .key("settings/nav")
        .role("tablist")
        .w(NAV_WIDTH)
        .h_full()
        .px(8.0)
        .py(12.0)
        .gap(2.0)
        .fill(palette.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.sidebar_border)
        .children(SettingsTab::ALL.into_iter().map(|tab| {
            nav_row(
                &format!("settings/tab/{}", tab.label()),
                tab.label(),
                tab.glyph(),
                app.settings_tab == tab,
                palette,
            )
            .on_press(move |app: &mut App| app.settings_tab = tab)
        }))
        .child(
            text("Tools and connections")
                .font(type_::SMALL_MEDIUM)
                .color(palette.sidebar_muted)
                .px(8.0)
                .pt(16.0)
                .pb(6.0),
        )
        .child(link("settings/open-mcp", "MCP servers", &PLUG, Panel::Mcp))
        .child(link(
            "settings/open-keybindings",
            "Keyboard shortcuts",
            &KEYBOARD,
            Panel::Keybindings,
        ))
        .child(link(
            "settings/open-environments",
            "Environments",
            &LAPTOP,
            Panel::Environments,
        ))
}

/// Where the server's settings would be: loading, or offline with a retry.
fn server_pending(app: &App, palette: &Palette) -> El {
    let offline = app.vm.connection.can_reconnect();
    let mut line = row()
        .key("settings/pending")
        .w_full()
        .py(24.0)
        .gap(8.0)
        .center()
        .child(glyph(
            if offline {
                &icons::WIFI_OFF
            } else {
                &icons::LOADER
            },
            14.0,
            palette.icon_muted,
        ))
        .child(
            text(if offline {
                "Offline. Server settings load once it is back."
            } else {
                "Loading the server's settings…"
            })
            .font(type_::BODY)
            .color(palette.muted),
        );
    if offline {
        line = line.child(
            button("settings/retry", "Retry", ButtonLook::Outline, palette)
                .on_press(App::reconnect),
        );
    }
    section("Server", None, group(vec![line], palette), palette)
}

/// The dialog and its backdrop, for a window `window_width` points wide.
pub fn settings(app: &App, palette: &Palette, window_width: f32) -> Vec<El> {
    let content = match app.settings_tab {
        SettingsTab::General => general(app, palette),
        SettingsTab::Appearance => body().child(appearance(app, palette, window_width)),
        SettingsTab::Providers => providers_page(app, palette),
    };
    let panel = palette
        .dialog(
            col()
                .key("settings")
                .role("dialog")
                .label("Settings")
                .w_full()
                .max_w(metrics::SETTINGS_WIDTH)
                .h_full()
                .max_h(820.0)
                .clip_rounded(metrics::RADIUS_DIALOG),
        )
        .modal(true, App::close_overlay)
        .child(
            row()
                .w_full()
                .h(60.0)
                .pl(INSET)
                .pr(16.0)
                .gap(10.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Settings")
                                .font(type_::TITLE)
                                .color(palette.foreground),
                        )
                        .child(
                            text(app.vm.environment_label.clone())
                                .font(type_::SMALL)
                                .color(palette.muted)
                                .truncate(),
                        ),
                )
                .child(
                    icon_button("settings/close", "Close settings", &icons::X, palette)
                        .on_press(App::close_overlay),
                ),
        )
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(nav(app, palette))
                .child(
                    col()
                        .key("settings/scroll")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .scroll(ScrollSpec::default())
                        .scroll_edge_fade(20.0)
                        .child(content),
                ),
        )
        .child(footer(app, palette));
    vec![
        palette.backdrop("settings/scrim"),
        col()
            .key("settings/layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .padding(32.0)
            .child(panel),
    ]
}
