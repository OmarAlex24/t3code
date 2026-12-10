//! Settings → Appearance (`AppearanceSettingsPanel`): this window's light, dark or the system's
//! as miniature windows, the theme library (the built-in themes, the theme files in
//! `<state home>/themes` and those the server publishes), then the interface's contrast and
//! widths and the typography (`TypographySettings`: each font's family and size), all kept on
//! this device.

use rune::{Color, Cursor, El, Icon, Key, KeyEvent, Shadow, TextEdit, Tx, col, el, row, text};
use rune_kit::{Slider, TextInput};
use serde_json::json;
use t3_client_runtime::settings::{
    FontFamilyPreferences, read_font_families, sanitize_font_family,
};
use t3_client_runtime::wire::ServerSettings;

use super::controls::{
    Control, DESCRIPTION, Setting, grouped, highlighted, menu, menu_item, mono_chip, page,
    row_reset, rows, section, select_trigger,
};
use super::state::{DeviceSettings, Scope};
use crate::app::{App, ThemeChoice};
use crate::theme::{
    AppearanceTuning, EnvironmentTheme, Palette, ThemePreset, chat_max_width_pt, metrics, mix_srgb,
    resolve, srgb, type_,
};
use crate::view::glyph;
use crate::view::parts::{MOON, SUN};

/// The gap between the mode tiles.
const TILE_GAP: f32 = 12.0;
/// A mode tile's wireframe height (`h-[8.75rem]` scaled to the dialog).
const WIREFRAME_HEIGHT: f32 = 104.0;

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

/// The wireframe's width in a mode tile when the window is `window_width` wide: the dialog less
/// the navigation and the page's padding, shared by three tiles.
fn wireframe_width(window_width: f32) -> f32 {
    let (dialog, _) = crate::view::dialog_size((window_width, f32::MAX));
    let page = (dialog - super::NAV_WIDTH - 48.0).min(896.0 - 48.0);
    let tile = (page - 2.0 * TILE_GAP) / 3.0;
    (tile - 18.0).max(60.0)
}

/// One of the System / Light / Dark tiles: the theme drawn in that mode, its name under it.
fn mode_tile(mode: ThemeChoice, app: &App, palette: &Palette, width: f32) -> El {
    let size = (width, WIREFRAME_HEIGHT);
    let light = resolve(&app.theme_id, false, app.themes());
    let dark = resolve(&app.theme_id, true, app.themes());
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
        .key(format!("settings/theme/{}", mode.label()))
        .role("radio")
        .label(mode.label())
        .checked(active)
        .padding(8.0)
        .gap(6.0)
        .items_center()
        .radius(metrics::RADIUS_LG)
        .cursor(Cursor::Pointer)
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
                .font(palette.ui(type_::SMALL_MEDIUM))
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

/// `ThemePreviewCircle`: the canvas toned by the accent's and the action colour's glows, on a
/// ring of `surround`.
fn preview_circle(theme: Option<ThemePreset>, colors: &Palette, surround: Color) -> El {
    const SIZE: f32 = 52.0;
    el().size(SIZE + 4.0, SIZE + 4.0)
        .radius(SIZE)
        .fill(surround)
        .center()
        .shadow(
            1.0,
            2.0,
            Color::BLACK.alpha(if colors.dark { 0.18 } else { 0.08 }),
        )
        .child(preview_disc(theme, colors, SIZE, true))
}

/// The preview circle's disc, `size` points wide; `edge` draws its hairline (the palette's
/// `size-3 border-0` dots leave it off).
pub fn preview_disc(theme: Option<ThemePreset>, colors: &Palette, size: f32, edge: bool) -> El {
    let (canvas, accent, action) = preview_colors(theme, colors);
    let (target, accent_at, action_at, hairline) = if colors.dark {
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
    let disc = el()
        .size(size, size)
        .radius(size / 2.0)
        .fill(mix_srgb(canvas, target, 0.2))
        .radial_gradient(
            accent_at,
            farthest_corner(accent_at, size),
            [
                (0.0, accent),
                (0.28, accent.alpha(accent.a * middle)),
                (0.58, accent.alpha(0.0)),
            ],
        )
        .child(
            el().absolute(0.0, 0.0)
                .size(size, size)
                .radius(size / 2.0)
                .radial_gradient(
                    action_at,
                    farthest_corner(action_at, size),
                    [(0.0, action.alpha(0.45)), (0.55, action.alpha(0.0))],
                ),
        );
    if edge {
        disc.border(1.0, hairline)
    } else {
        disc
    }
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
        .cursor(Cursor::Pointer)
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
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| app.set_theme(&owned))
        .child(circles)
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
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

/// The System / Light / Dark tiles and the theme library.
fn themes(app: &App, palette: &Palette, window_width: f32) -> El {
    let width = wireframe_width(window_width);
    let tiles = row()
        .key("settings/theme")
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
        .auto_fit_columns(200.0)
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
            app.themes()
                .map(|theme| environment_card(theme, app, palette)),
        );
    let custom = app.custom_themes.len();
    let published = app.themes().count() - custom;
    let mut sources = vec![format!("{} built in", ThemePreset::ALL.len())];
    if custom > 0 {
        sources.push(format!("{custom} custom"));
    }
    if published > 0 {
        sources.push(format!("{published} from the server"));
    }
    col()
        .key("settings/row/theme")
        .w_full()
        .gap(16.0)
        .child(tiles)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .px(4.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Themes")
                                .font(palette.ui(type_::SMALL_MEDIUM))
                                .color(palette.muted)
                                .grow(1.0),
                        )
                        .child(
                            text(sources.join(" · "))
                                .font(palette.ui(type_::SMALL))
                                .color(palette.muted),
                        ),
                )
                .child(library),
        )
}

/// A number setting on this device moved with a slider (`settings-slider`).
#[derive(Debug, Clone, Copy)]
pub struct SliderSetting {
    /// Its search id.
    pub id: &'static str,
    /// Its settings key.
    pub key: &'static str,
    /// Its title.
    pub title: &'static str,
    /// What it does.
    pub description: &'static str,
    /// Its bounds.
    pub range: (f32, f32),
    /// Its step.
    pub step: f32,
    /// Its default.
    pub default: f32,
    /// The unit after the value.
    pub unit: &'static str,
}

impl SliderSetting {
    /// Its value in `device`'s preferences, its default until one is set.
    #[must_use]
    pub fn value_in(&self, device: &DeviceSettings) -> f32 {
        #[allow(clippy::cast_possible_truncation)] // reason: settings values are small integers.
        device
            .get(self.key, &json!(self.default))
            .as_f64()
            .map_or(self.default, |value| value as f32)
    }

    /// Its value on this device.
    #[must_use]
    pub fn value(&self, app: &App) -> f32 {
        self.value_in(&app.settings_ui.device)
    }
}

impl AppearanceTuning {
    /// What `device`'s Appearance settings set: contrast, the three type sizes and chat width.
    #[must_use]
    pub fn from_device(device: &DeviceSettings) -> Self {
        let [interface, code, terminal] = &FONT_SIZES;
        let width = device.get(CHAT_WIDTH, &serde_json::Value::Null);
        Self {
            chat_max_width_pt: chat_max_width_pt(width.as_str().unwrap_or_default()),
            ..Self::from_settings(
                CONTRAST.value_in(device),
                interface.value_in(device),
                code.value_in(device),
                terminal.value_in(device),
            )
        }
    }
}

/// The device's Appearance tuning, which the palette and Settings' type apply.
#[must_use]
pub fn tuning(app: &App) -> AppearanceTuning {
    AppearanceTuning::from_device(&app.settings_ui.device)
}

/// `Contrast`.
pub static CONTRAST: SliderSetting = SliderSetting {
    id: "setting-appearance-contrast",
    key: "appearanceContrast",
    title: "Contrast",
    description: "Adjust the contrast of colors and borders across the interface.",
    range: (50.0, 200.0),
    step: 5.0,
    default: 100.0,
    unit: "%",
};

/// The typography sizes.
pub static FONT_SIZES: [SliderSetting; 3] = [
    SliderSetting {
        id: "interface-font-size",
        key: "fontSizeInterface",
        title: "Interface font size",
        description: "Everything outside code blocks and the terminal.",
        range: (12.0, 20.0),
        step: 1.0,
        default: 16.0,
        unit: " px",
    },
    SliderSetting {
        id: "code-font-size",
        key: "fontSizeCode",
        title: "Code font size",
        description: "Code blocks, diffs, and file previews.",
        range: (10.0, 18.0),
        step: 1.0,
        default: 13.0,
        unit: " px",
    },
    SliderSetting {
        id: "terminal-font-size",
        key: "fontSizeTerminal",
        title: "Terminal font size",
        description: "Terminal output, independent from code blocks and diffs.",
        range: (8.0, 20.0),
        step: 1.0,
        default: 12.0,
        unit: " px",
    },
];

/// `Prompt font size`: the composer's type (`fontSizePrompt`).
pub static PROMPT_FONT_SIZE: SliderSetting = SliderSetting {
    id: "prompt-font-size",
    key: "fontSizePrompt",
    title: "Prompt font size",
    description: "Only the box you write prompts in.",
    range: (12.0, 20.0),
    step: 1.0,
    default: 14.0,
    unit: " px",
};

/// A family a font picker offers: the name saved (empty is the system's own) and its label.
pub type FontChoice = (&'static str, &'static str);

const SANS_FAMILIES: [FontChoice; 3] = [
    ("", "System default"),
    ("Inter", "Inter"),
    ("SF Pro", "SF Pro"),
];
const MONO_FAMILIES: [FontChoice; 4] = [
    ("", "System monospace"),
    ("SF Mono", "SF Mono"),
    ("JetBrains Mono", "JetBrains Mono"),
    ("Menlo", "Menlo"),
];
const PROMPT_FAMILIES: [FontChoice; 6] = [
    ("", "System default"),
    ("Inter", "Inter"),
    ("SF Pro", "SF Pro"),
    ("SF Mono", "SF Mono"),
    ("JetBrains Mono", "JetBrains Mono"),
    ("Menlo", "Menlo"),
];

/// `FontFamilySettingsRow`: one font's family on this device, beside its size.
#[derive(Debug)]
pub struct FontSetting {
    /// Its search id, which keys its row and its family's menu.
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// What it sets.
    pub description: &'static str,
    /// The family's settings key (`fontFamilySans`, `fontFamilyCode`, ...).
    pub family_key: &'static str,
    /// The families its picker offers.
    pub families: &'static [FontChoice],
    /// The text field a custom family is typed in.
    pub field: &'static str,
    /// Its size.
    pub size: &'static SliderSetting,
}

impl FontSetting {
    /// Its family in `families`: empty for the system's own.
    #[must_use]
    pub fn family<'a>(&self, families: &'a FontFamilyPreferences) -> &'a str {
        match self.family_key {
            "fontFamilyCode" => &families.code,
            "fontFamilyComposer" => &families.composer,
            "fontFamilyTerminal" => &families.terminal,
            _ => &families.sans,
        }
    }

    /// The family's label: its preset's, else the name as typed.
    fn family_label(&self, family: &str) -> String {
        self.families
            .iter()
            .find(|(value, _)| *value == family)
            .map_or_else(|| family.to_owned(), |(_, label)| (*label).to_owned())
    }
}

/// The typography rows (`FontSettingsGroup`): interface, prompt, code and terminal.
pub static FONTS: [FontSetting; 4] = [
    FontSetting {
        id: "interface-font",
        title: "Interface font",
        description: "Everything outside code blocks and the terminal.",
        family_key: "fontFamilySans",
        families: &SANS_FAMILIES,
        field: "interface-font-family",
        size: &FONT_SIZES[0],
    },
    FontSetting {
        id: "prompt-font",
        title: "Prompt font",
        description: "Only the box you write prompts in. Mono works well here.",
        family_key: "fontFamilyComposer",
        families: &PROMPT_FAMILIES,
        field: "prompt-font-family",
        size: &PROMPT_FONT_SIZE,
    },
    FontSetting {
        id: "code-font",
        title: "Code font",
        description: "Code blocks, diffs, and file previews.",
        family_key: "fontFamilyCode",
        families: &MONO_FAMILIES,
        field: "code-font-family",
        size: &FONT_SIZES[1],
    },
    FontSetting {
        id: "terminal-font",
        title: "Terminal font",
        description: "Terminal output, independent from code blocks and diffs.",
        family_key: "fontFamilyTerminal",
        families: &MONO_FAMILIES,
        field: "terminal-font-family",
        size: &FONT_SIZES[2],
    },
];

/// The font families this device saved, sanitized as the server's are (`read_font_families`):
/// an overlong or control-laden name reads as the system default.
#[must_use]
pub fn font_families(device: &DeviceSettings) -> FontFamilyPreferences {
    let family = |key: &str| device.get(key, &json!(""));
    let saved = json!({
        "fontFamilySans": family("fontFamilySans"),
        "fontFamilyCode": family("fontFamilyCode"),
        "fontFamilyComposer": family("fontFamilyComposer"),
        "fontFamilyTerminal": family("fontFamilyTerminal"),
    });
    read_font_families(&serde_json::from_value::<ServerSettings>(saved).unwrap_or_default())
}

impl App {
    /// Saves `font`'s family on this device; an unusable name saves the system default.
    fn set_font_family(&mut self, font: &'static FontSetting, family: &str) {
        self.settings_ui.fields.remove(font.field);
        let family = sanitize_font_family(family);
        self.set_setting(font.family_key, Scope::Device, json!(family), &json!(""));
    }

    /// Saves the custom family typed for `font` (Enter, or leaving the field).
    fn commit_font_family(&mut self, font: &'static FontSetting) {
        if let Some(edit) = self.settings_ui.fields.get(font.field) {
            let typed = edit.text.clone();
            self.set_font_family(font, &typed);
        }
    }
}

/// A font's row: its family (a preset, or `Custom…` typed in place) and its size, with a reset
/// while either differs from its default.
fn font_row(app: &App, font: &'static FontSetting, palette: &Palette) -> El {
    let families = font_families(&app.settings_ui.device);
    let family = font.family(&families).to_owned();
    let size = font.size.value(app);
    let family_control = match app.settings_ui.fields.get(font.field) {
        Some(edit) => {
            let input = TextInput::new(edit)
                .placeholder(font.families[0].1)
                .label(format!("{} family", font.title))
                .width(Some(176.0))
                .height(metrics::CONTROL_HEIGHT_SM)
                .spellcheck(false)
                .on_edit(move |app: &mut App| app.settings_ui.fields.entry(font.field).or_default())
                .on_submit(move |app: &mut App, _: &mut Tx| app.commit_font_family(font))
                .on_key(move |app: &mut App, event: &KeyEvent, _: &mut Tx| {
                    if event.key == Key::Escape {
                        app.settings_ui.fields.remove(font.field);
                        return true;
                    }
                    false
                })
                .build(&palette.kit());
            el().key(format!("settings/{}/field", font.id))
                .on_focus_within_change(move |app: &mut App, focused, _: &mut Tx| {
                    if !focused {
                        app.commit_font_family(font);
                    }
                })
                .child(input)
        }
        None => select_trigger(
            font.id,
            &format!("{} family", font.title),
            &font.family_label(&family),
            176.0,
            app,
            palette,
        ),
    };
    let control = row()
        .gap(8.0)
        .center_y()
        .child(family_control)
        .child(select_trigger(
            font.size.id,
            font.size.title,
            &format!("{size:.0}{}", font.size.unit),
            88.0,
            app,
            palette,
        ));
    let changed = !family.is_empty() || (size - font.size.default).abs() > f32::EPSILON;
    let reset = changed.then(|| {
        super::controls::reset_button(
            &format!("settings/{}/reset", font.id),
            &format!("Reset {} to default", font.title.to_lowercase()),
            palette,
        )
        .on_press(move |app: &mut App| {
            app.settings_ui.fields.remove(font.field);
            app.set_setting(font.family_key, Scope::Device, json!(""), &json!(""));
            let default = json!(font.size.default);
            app.set_setting(font.size.key, Scope::Device, default.clone(), &default);
        })
    });
    highlighted(
        app,
        font.id,
        row_reset(
            format!("settings/row/{}", font.id),
            font.title,
            reset,
            font.description,
            Some(control),
            palette,
        ),
        palette,
    )
}

/// The menu `id` opens on Appearance: a font's families, or its sizes.
pub fn menu_for(app: &App, id: &'static str, palette: &Palette) -> Option<El> {
    if let Some(font) = FONTS.iter().find(|font| font.id == id) {
        let families = font_families(&app.settings_ui.device);
        let current = font.family(&families).to_owned();
        let custom = !font.families.iter().any(|(value, _)| *value == current);
        let mut items: Vec<El> = font
            .families
            .iter()
            .map(|&(value, label)| {
                menu_item(
                    format!(
                        "settings/{id}/{}",
                        if value.is_empty() { "default" } else { value }
                    ),
                    label,
                    value == current,
                    palette,
                )
                .on_press(move |app: &mut App| app.set_font_family(font, value))
            })
            .collect();
        items.push(
            menu_item(format!("settings/{id}/custom"), "Custom…", custom, palette).on_press(
                move |app: &mut App| {
                    let current = font
                        .family(&font_families(&app.settings_ui.device))
                        .to_owned();
                    app.settings_ui.menu = None;
                    app.settings_ui
                        .fields
                        .insert(font.field, TextEdit::new(current));
                },
            ),
        );
        return Some(menu(id, 176.0, items, palette));
    }
    let size = FONTS
        .iter()
        .map(|font| font.size)
        .find(|size| size.id == id)?;
    let current = size.value(app);
    let items = (0u8..=32)
        .map(|offset| size.range.0 + f32::from(offset) * size.step)
        .take_while(|points| *points <= size.range.1)
        .map(|points| {
            menu_item(
                format!("settings/{id}/{points:.0}"),
                &format!("{points:.0}{}", size.unit),
                (current - points).abs() < f32::EPSILON,
                palette,
            )
            .on_press(move |app: &mut App| {
                let default = json!(size.default);
                app.set_setting(size.key, Scope::Device, json!(points), &default);
            })
        })
        .collect();
    Some(menu(id, 88.0, items, palette))
}

/// A slider setting's row: the value in a chip, the slider beside it (`sm:w-52`).
fn slider_row(app: &App, setting: &'static SliderSetting, palette: &Palette) -> El {
    let value = setting.value(app);
    let kit = palette.kit();
    let slider = Slider::new(format!("settings/{}", setting.id), value)
        .range(setting.range.0..=setting.range.1)
        .step(setting.step)
        .label(setting.title)
        .hide_label()
        .value_text(format!("{value:.0}{}", setting.unit))
        .width(150.0)
        .on_change(move |app: &mut App, value: f32, done: bool| {
            app.slide_device_setting(
                setting.key,
                json!(value.round()),
                &json!(setting.default),
                done,
            );
        })
        .build(&kit);
    let control = row()
        .gap(12.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .child(
            el().min_w(52.0)
                .center()
                .child(mono_chip(format!("{value:.0}{}", setting.unit), palette)),
        )
        .child(slider);
    let reset = ((value - setting.default).abs() > f32::EPSILON).then(|| {
        super::controls::reset_button(
            &format!("settings/{}/reset", setting.id),
            &format!("Reset {} to default", setting.title.to_lowercase()),
            palette,
        )
        .on_press(move |app: &mut App| {
            let default = json!(setting.default);
            app.set_setting(setting.key, Scope::Device, default.clone(), &default);
        })
    });
    highlighted(
        app,
        setting.id,
        row_reset(
            format!("settings/row/{}", setting.id),
            setting.title,
            reset,
            setting.description,
            Some(control),
            palette,
        ),
        palette,
    )
}

/// `chatWidth`'s key.
const CHAT_WIDTH: &str = "chatWidth";

/// Appearance's dropdowns and switches.
pub static SETTINGS: [Setting; 5] = [
    Setting {
        id: "chat-width",
        key: CHAT_WIDTH,
        title: "Chat width",
        description: "Set how wide messages and the composer can grow on large screens.",
        scope: Scope::Device,
        control: Control::Select(
            "comfortable",
            &[
                ("comfortable", "Comfortable (default)"),
                ("wide", "Wide"),
                ("full", "Full"),
            ],
            200.0,
        ),
    },
    Setting {
        id: "html-preview-width",
        key: "htmlPreviewWidth",
        title: "HTML preview width",
        description: "Let HTML previews in a chat grow wider than its messages, which stay \
                      centered.",
        scope: Scope::Device,
        control: Control::Select(
            "chat",
            &[
                ("chat", "Match chat (default)"),
                ("wide", "Wide"),
                ("full", "Full"),
            ],
            200.0,
        ),
    },
    Setting {
        id: "effort-display",
        key: "effortDisplay",
        title: "Effort display",
        description: "Show reasoning effort in the composer as its name, such as High, or as \
                      bars.",
        scope: Scope::Device,
        control: Control::Select(
            "label",
            &[("label", "Word (default)"), ("bars", "Bars")],
            200.0,
        ),
    },
    Setting {
        id: "math-rendering",
        key: "mathRenderingEnabled",
        title: "Render math",
        description: "Typeset LaTeX math, such as $x^2$, in messages and Markdown previews. The \
                      composer keeps TeX source editable.",
        scope: Scope::Device,
        control: Control::Switch(false),
    },
    Setting {
        id: "environment-identification",
        key: crate::view::stage_backdrop::MODE_KEY,
        title: "Environment identification",
        description: "Show the Rust edition's crimson artwork or a Rust badge in the sidebar \
                      header.",
        scope: Scope::Device,
        control: Control::Select(
            "artwork",
            &[
                ("artwork", "Rust artwork (default)"),
                ("pill", "Rust badge"),
                ("none", "None"),
            ],
            200.0,
        ),
    },
];

/// Settings → Appearance.
pub fn appearance(app: &App, palette: &Palette, window_width: f32) -> El {
    let mut interface = vec![slider_row(app, &CONTRAST, palette)];
    interface.extend(rows(app, &SETTINGS, palette));
    page(vec![
        section(
            "Colors & themes",
            None,
            themes(app, palette, window_width),
            palette,
        ),
        grouped("Interface", interface, palette),
        grouped(
            "Typography",
            FONTS
                .iter()
                .map(|font| font_row(app, font, palette))
                .collect(),
            palette,
        ),
        text("Fonts, sizes and contrast are kept on this device.")
            .font(palette.ui(DESCRIPTION))
            .color(palette.muted)
            .px(16.0),
    ])
}

#[cfg(test)]
mod tests {
    use rune::{Runtime, TextEdit};
    use serde_json::json;

    use super::{FONTS, font_families};
    use crate::app::App;
    use crate::view::settings::SettingsSection;
    use crate::view::settings::providers::tests::open;
    use crate::view::settings::state::DeviceSettings;

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn saved(runtime: &Runtime<App>, key: &str) -> serde_json::Value {
        runtime.state.settings_ui.device.get(key, &json!(""))
    }

    #[test]
    fn font_families_read_the_four_keys_and_drop_unusable_names() {
        let keys: Vec<&str> = FONTS.iter().map(|font| font.family_key).collect();
        assert_eq!(
            keys,
            [
                "fontFamilySans",
                "fontFamilyComposer",
                "fontFamilyCode",
                "fontFamilyTerminal"
            ]
        );
        let mut device = DeviceSettings::default();
        device.set("fontFamilySans", json!("  Inter  "), &json!(""));
        device.set("fontFamilyCode", json!("Bad\u{7}Mono"), &json!(""));
        device.set("fontFamilyTerminal", json!("x".repeat(201)), &json!(""));
        let families = font_families(&device);
        assert_eq!(families.sans, "Inter");
        assert_eq!(
            families.code, "",
            "a control character reads as the default"
        );
        assert_eq!(
            families.terminal, "",
            "an overlong name reads as the default"
        );
        assert_eq!(families.composer, "");
    }

    #[test]
    fn typography_picks_a_preset_a_custom_family_and_a_size_then_resets() {
        let (mut runtime, _commands) = open((1440.0, 900.0), false);
        runtime.update(|app, _| app.open_settings_section(SettingsSection::Appearance));
        runtime.update(|_, tx| tx.scroll_into_view("settings/row/terminal-font"));
        settle(&mut runtime);
        for font in &FONTS {
            assert!(
                runtime
                    .presented(&format!("settings/row/{}", font.id))
                    .is_some(),
                "{}",
                font.id
            );
        }
        runtime.click("settings/code-font");
        settle(&mut runtime);
        runtime.click("settings/code-font/JetBrains Mono");
        settle(&mut runtime);
        assert_eq!(saved(&runtime, "fontFamilyCode"), json!("JetBrains Mono"));
        runtime.click("settings/interface-font");
        settle(&mut runtime);
        runtime.click("settings/interface-font/custom");
        settle(&mut runtime);
        assert!(runtime.presented("settings/interface-font/field").is_some());
        runtime.update(|app, _| {
            app.settings_ui
                .fields
                .insert("interface-font-family", TextEdit::new("  Iosevka  "));
            app.commit_font_family(&FONTS[0]);
        });
        settle(&mut runtime);
        assert_eq!(saved(&runtime, "fontFamilySans"), json!("Iosevka"));
        assert!(runtime.presented("settings/interface-font/field").is_none());
        runtime.click("settings/terminal-font-size");
        settle(&mut runtime);
        runtime.click("settings/terminal-font-size/15");
        settle(&mut runtime);
        assert_eq!(saved(&runtime, "fontSizeTerminal"), json!(15.0));
        runtime.click("settings/code-font/reset");
        settle(&mut runtime);
        assert_eq!(
            saved(&runtime, "fontFamilyCode"),
            json!(""),
            "back to the default"
        );
    }
}
