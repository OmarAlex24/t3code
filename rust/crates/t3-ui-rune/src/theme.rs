//! T3 Code's design tokens, resolved for Rune: the stock look (`apps/web/src/index.css`), the
//! built-in themes (`packages/shared/src/themePalettes.ts`), custom theme files and themes a
//! server publishes (`apps/web/src/themePalette.ts`), in both appearances, and the device's
//! contrast and type-size tuning on top.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rune::color::{srgb_decode, srgb_encode};
use rune::tok::{Family, TextStyle};
use rune::{Color, Shadow, oklch};
use rune_kit::{Kit, PaletteSeed};
use serde_json::Value;
use t3_client_runtime::settings::FontFamilyPreferences;
use t3_client_runtime::view_model::ProjectColor;

/// An sRGB `0xRRGGBB` colour.
#[must_use]
pub fn srgb(hex: u32) -> Color {
    let channel = |shift: u32| srgb_decode(f32::from(((hex >> shift) & 0xff) as u8) / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

/// An sRGB `0xRRGGBB` colour at `alpha`.
#[must_use]
pub fn srgba(hex: u32, alpha: f32) -> Color {
    srgb(hex).alpha(alpha)
}

/// CSS `color-mix(in srgb, a (1 - t), b t)`: the mix in gamma-encoded sRGB, as browsers do.
#[must_use]
pub fn mix_srgb(a: Color, b: Color, t: f32) -> Color {
    let m = |x: f32, y: f32| srgb_decode(srgb_encode(x) + (srgb_encode(y) - srgb_encode(x)) * t);
    Color {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
        a: a.a + (b.a - a.a) * t,
    }
}

/// An sRGB triple as a colour.
#[must_use]
pub fn rgb8((red, green, blue): (u8, u8, u8)) -> Color {
    srgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
}

/// Whether the window draws light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppearanceMode {
    /// Follow the system.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl AppearanceMode {
    /// Every mode, in picker order (Settings → Appearance).
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// Whether to draw dark when the system says `system_dark`.
    #[must_use]
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }

    /// The label a picker shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The word `appearance.json` stores.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The mode `id` names.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }
}

macro_rules! theme_colors {
    ($($field:ident = $role:literal,)*) => {
        /// The colour roles of one theme appearance (`ThemeColors` in
        /// `packages/shared/src/themePalettes.ts`), the ones the native shell draws.
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub struct ThemeColors {
            $(
                #[doc = concat!("`", $role, "`.")]
                pub $field: Color,
            )*
        }

        impl ThemeColors {
            /// Sets the role named `role` (as theme files spell it); `false` for one it lacks.
            pub fn set(&mut self, role: &str, color: Color) -> bool {
                match role {
                    $($role => self.$field = color,)*
                    _ => return false,
                }
                true
            }

            /// The role named `role` (as theme files spell it), when it is one this draws.
            #[must_use]
            pub fn role(&self, role: &str) -> Option<Color> {
                match role {
                    $($role => Some(self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

theme_colors! {
    canvas = "canvas",
    toolbar = "toolbar",
    toolbar_border = "toolbarBorder",
    surface = "surface",
    surface_raised = "surfaceRaised",
    surface_overlay = "surfaceOverlay",
    text = "text",
    text_muted = "textMuted",
    border = "border",
    input = "input",
    focus = "focus",
    accent = "accent",
    accent_foreground = "accentForeground",
    secondary = "secondary",
    secondary_foreground = "secondaryForeground",
    muted = "muted",
    muted_foreground = "mutedForeground",
    placeholder = "placeholder",
    secondary_label = "secondaryLabel",
    icon_muted = "iconMuted",
    error = "error",
    error_foreground = "errorForeground",
    error_surface = "errorSurface",
    warning = "warning",
    warning_foreground = "warningForeground",
    warning_surface = "warningSurface",
    accent_surface = "accentSurface",
    accent_surface_foreground = "accentSurfaceForeground",
    message_surface = "messageSurface",
    message_foreground = "messageForeground",
    message_action = "messageAction",
    message_action_foreground = "messageActionForeground",
    message_action_hover = "messageActionHover",
    code_background = "codeBackground",
    code_foreground = "codeForeground",
    sidebar = "sidebar",
    sidebar_foreground = "sidebarForeground",
    sidebar_muted_foreground = "sidebarMutedForeground",
    sidebar_control_surface = "sidebarControlSurface",
    sidebar_row_hover = "sidebarRowHover",
    sidebar_row_active = "sidebarRowActive",
    sidebar_row_selected = "sidebarRowSelected",
    sidebar_border = "sidebarBorder",
    terminal_background = "terminalBackground",
    terminal_foreground = "terminalForeground",
    terminal_cursor = "terminalCursor",
    terminal_selection = "terminalSelection",
}

/// The themes T3 Code ships: the stock look and `BUILT_IN_THEMES`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemePreset {
    /// The stock look (`index.css`).
    #[default]
    T3Code,
    /// `t3-chat`.
    T3Chat,
    /// `grove`.
    Grove,
    /// `ocean`.
    Ocean,
    /// `ember`.
    Ember,
    /// `iris`.
    Iris,
}

impl ThemePreset {
    /// Every built-in theme, in the order Settings lists them.
    pub const ALL: [Self; 6] = [
        Self::T3Code,
        Self::T3Chat,
        Self::Grove,
        Self::Ocean,
        Self::Ember,
        Self::Iris,
    ];

    /// The id themes are stored under (`MOBILE_THEME_IDS`).
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::T3Code => "t3-code",
            Self::T3Chat => "t3-chat",
            Self::Grove => "grove",
            Self::Ocean => "ocean",
            Self::Ember => "ember",
            Self::Iris => "iris",
        }
    }

    /// The name a picker shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::T3Code => "T3 Code",
            Self::T3Chat => "T3 Chat",
            Self::Grove => "Grove",
            Self::Ocean => "Ocean",
            Self::Ember => "Ember",
            Self::Iris => "Iris",
        }
    }

    /// The theme `id` names, including the web's `default` and the legacy `t3-*` aliases.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "default" | "system" | "light" | "dark" => Some(Self::T3Code),
            "t3-chat-dark" => Some(Self::T3Chat),
            "t3-grove" => Some(Self::Grove),
            "t3-ocean" => Some(Self::Ocean),
            "t3-ember" => Some(Self::Ember),
            "t3-iris" => Some(Self::Iris),
            _ => Self::ALL.into_iter().find(|preset| preset.id() == id),
        }
    }

    /// Its colours in one appearance.
    #[must_use]
    pub fn colors(self, dark: bool) -> ThemeColors {
        use builtins::{
            ember_dark, ember_light, grove_dark, grove_light, iris_dark, iris_light, ocean_dark,
            ocean_light, t3_chat_dark, t3_chat_light,
        };
        match (self, dark) {
            (Self::T3Code, false) => t3_code_light(),
            (Self::T3Code, true) => t3_code_dark(),
            (Self::T3Chat, false) => t3_chat_light(),
            (Self::T3Chat, true) => t3_chat_dark(),
            (Self::Grove, false) => grove_light(),
            (Self::Grove, true) => grove_dark(),
            (Self::Ocean, false) => ocean_light(),
            (Self::Ocean, true) => ocean_dark(),
            (Self::Ember, false) => ember_light(),
            (Self::Ember, true) => ember_dark(),
            (Self::Iris, false) => iris_light(),
            (Self::Iris, true) => iris_dark(),
        }
    }
}

/// `:root` in `index.css`, with the app sidebar's own `[data-app-sidebar]` hierarchy.
fn t3_code_light() -> ThemeColors {
    let primary = oklch(0.488, 0.217, 264.0);
    let canvas = srgb(0xfc_fcfc);
    ThemeColors {
        canvas,
        toolbar: canvas,
        toolbar_border: srgb(0xe4_e4e7),
        surface: srgb(0xff_ffff),
        surface_raised: srgba(0xff_ffff, 0.2),
        surface_overlay: srgb(0xff_ffff),
        text: srgb(0x18_181b),
        text_muted: srgb(0x71_717b),
        border: srgb(0xe4_e4e7),
        input: srgb(0xd4_d4d8),
        focus: primary,
        accent: primary,
        accent_foreground: srgb(0xff_ffff),
        secondary: srgb(0xfa_fafa),
        secondary_foreground: srgb(0x27_272a),
        muted: srgb(0xfa_fafa),
        muted_foreground: srgb(0x71_717b),
        placeholder: srgb(0x71_717b),
        secondary_label: srgb(0x71_717b),
        icon_muted: srgb(0x71_717b),
        error: srgb(0xfb_2c36),
        error_foreground: srgb(0xc1_0007),
        error_surface: srgba(0xfb_2c36, 0.08),
        warning: srgb(0xfe_9a00),
        warning_foreground: srgb(0xbb_4d00),
        warning_surface: srgba(0xfe_9a00, 0.08),
        accent_surface: srgb(0xf4_f4f5),
        accent_surface_foreground: srgb(0x18_181b),
        message_surface: srgb(0xeb_ebed),
        message_foreground: srgb(0x18_181b),
        message_action: primary,
        message_action_foreground: srgb(0xff_ffff),
        message_action_hover: mix_srgb(primary, canvas, 0.1),
        code_background: srgb(0xfe_fefe),
        code_foreground: srgb(0x18_181b),
        sidebar: srgb(0xfa_fafa),
        sidebar_foreground: srgb(0x18_181b),
        sidebar_muted_foreground: srgb(0x71_717b),
        sidebar_control_surface: srgb(0xf4_f4f5),
        sidebar_row_hover: srgb(0xfc_fcfc),
        sidebar_row_active: srgb(0xff_ffff),
        sidebar_row_selected: srgb(0xff_ffff),
        sidebar_border: srgb(0xe4_e4e7),
        terminal_background: canvas,
        terminal_foreground: srgb(0x18_181b),
        terminal_cursor: srgb(0x26_384e),
        terminal_selection: srgba(0x25_3f63, 0.2),
    }
}

/// `@variant dark`: a true-black canvas, raised surfaces a step above neutral-950, and the
/// sidebar's translucent rows.
fn t3_code_dark() -> ThemeColors {
    let primary = oklch(0.571, 0.21, 264.0);
    let canvas = srgb(0x00_0000);
    let raised = srgb(0x11_1111);
    let sidebar_ink = srgb(0xf1_f3f7);
    ThemeColors {
        canvas,
        toolbar: canvas,
        toolbar_border: srgba(0xff_ffff, 0.08),
        surface: raised,
        surface_raised: raised,
        surface_overlay: raised,
        text: srgb(0xf5_f5f5),
        text_muted: srgb(0xa1_a1a1),
        border: srgba(0xff_ffff, 0.08),
        input: srgba(0xff_ffff, 0.11),
        focus: primary,
        accent: primary,
        accent_foreground: srgb(0xff_ffff),
        secondary: srgba(0xff_ffff, 0.03),
        secondary_foreground: srgb(0xf5_f5f5),
        muted: srgba(0xff_ffff, 0.03),
        muted_foreground: srgb(0xa1_a1a1),
        placeholder: srgb(0xa1_a1a1),
        secondary_label: srgb(0x8f_8f8f),
        icon_muted: srgb(0xa1_a1a1),
        error: srgb(0xfb_414a),
        error_foreground: srgb(0xff_6467),
        error_surface: srgba(0xfb_414a, 0.16),
        warning: srgb(0xfe_9a00),
        warning_foreground: srgb(0xff_b900),
        warning_surface: srgba(0xfe_9a00, 0.16),
        accent_surface: srgba(0xff_ffff, 0.04),
        accent_surface_foreground: srgb(0xf5_f5f5),
        message_surface: srgb(0x1e_1e1e),
        message_foreground: srgb(0xf5_f5f5),
        message_action: primary,
        message_action_foreground: srgb(0xff_ffff),
        message_action_hover: mix_srgb(primary, canvas, 0.1),
        code_background: srgb(0x0f_0f0f),
        code_foreground: srgb(0xf5_f5f5),
        sidebar: canvas,
        sidebar_foreground: sidebar_ink,
        sidebar_muted_foreground: srgb(0xa3_a3a3),
        sidebar_control_surface: srgb(0x0a_0a0a),
        sidebar_row_hover: sidebar_ink.alpha(0.08),
        sidebar_row_active: sidebar_ink.alpha(0.11),
        sidebar_row_selected: sidebar_ink.alpha(0.07),
        sidebar_border: srgba(0xff_ffff, 0.08),
        terminal_background: canvas,
        terminal_foreground: srgb(0xf5_f5f5),
        terminal_cursor: srgb(0xb4_cbff),
        terminal_selection: srgba(0xb4_cbff, 0.25),
    }
}

/// A CSS colour as theme files write it: `#rgb`, `#rrggbb`, `#rrggbbaa` or
/// `oklch(L C H [/ A])` (`L` may be a percentage).
#[must_use]
pub fn parse_css_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if value.starts_with('#') {
        return rune::color::hex(value);
    }
    let (lightness, chroma, hue, alpha) = parse_oklch(value)?;
    Some(oklch(lightness, chroma, hue).alpha(alpha))
}

/// `oklch(L C H [/ A])`'s channels; a percentage `L` is of 1 and a percentage `C` of 0.4, as
/// CSS reads them.
fn parse_oklch(value: &str) -> Option<(f32, f32, f32, f32)> {
    let inner = value.trim().strip_prefix("oklch(")?.strip_suffix(')')?;
    let (channels, alpha) = match inner.split_once('/') {
        Some((channels, alpha)) => (channels, Some(alpha.trim())),
        None => (inner, None),
    };
    let number = |word: &str, full: f32| -> Option<f32> {
        match word.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok().map(|n| n / 100.0 * full),
            None => word.parse::<f32>().ok(),
        }
    };
    let mut words = channels.split_whitespace();
    let lightness = number(words.next()?, 1.0)?;
    let chroma = number(words.next()?, 0.4)?;
    let hue = words.next()?.trim_end_matches("deg").parse::<f32>().ok()?;
    if words.next().is_some() {
        return None;
    }
    let alpha = alpha.map_or(Some(1.0), |alpha| number(alpha, 1.0))?;
    [lightness, chroma, hue, alpha]
        .iter()
        .all(|channel| channel.is_finite())
        .then_some((lightness, chroma, hue, alpha.clamp(0.0, 1.0)))
}

/// A seed colour (`canvas`, `accent`) on the web generator's 0–255 grid, as
/// `parseThemeRgbColor` reads it: alpha dropped, an `oklch()` mapped into sRGB and rounded.
fn seed_color(value: &str) -> Option<vivid::Rgb> {
    let value = value.trim();
    if value.starts_with('#') {
        let color = rune::color::hex(value)?;
        let channel = |linear: f32| f64::from((srgb_encode(linear) * 255.0).round());
        return Some(vivid::Rgb {
            r: channel(color.r),
            g: channel(color.g),
            b: channel(color.b),
        });
    }
    let (lightness, chroma, hue, _) = parse_oklch(value)?;
    Some(vivid::to_rgb(
        vivid::Lch {
            l: f64::from(lightness.clamp(0.0, 1.0)),
            c: f64::from(chroma.max(0.0)),
            h: f64::from(hue),
        },
        true,
    ))
}

/// Ids a published theme may not take (`UNPUBLISHABLE_THEME_IDS`).
fn reserved_theme_id(id: &str) -> bool {
    ThemePreset::from_id(id).is_some()
}

/// The roles a theme file may set (`THEME_COLOR_ROLES`) that the native shell has no surface
/// for yet; [`ThemeColors`] holds the rest.
const UNDRAWN_ROLES: [&str; 14] = [
    "chrome",
    "toolbarForeground",
    "toolbarControl",
    "toolbarControlForeground",
    "toolbarControlHover",
    "update",
    "updateForeground",
    "updateSurface",
    "searchMatchBackground",
    "searchMatchForeground",
    "searchMatchActiveBackground",
    "searchMatchActiveForeground",
    "terminalScrollbar",
    "terminalScrollbarHover",
];

fn known_role(role: &str) -> bool {
    ThemePreset::T3Code.colors(false).role(role).is_some() || UNDRAWN_ROLES.contains(&role)
}

fn appearance_is_dark(value: Option<&Value>) -> Option<bool> {
    dark_word(value?.as_str()?)
}

fn dark_word(word: &str) -> Option<bool> {
    match word {
        "light" => Some(false),
        "dark" => Some(true),
        _ => None,
    }
}

/// A theme's roles over its base: the web generator's palette when it names a `canvas` and an
/// `accent`, else T3 Chat's (`getDefaultThemeColors`, which every theme without seeds builds
/// on).
fn theme_palette(dark: bool, seeds: Option<(&str, &str)>, roles: Option<&Value>) -> ThemeColors {
    let mut colors = match seeds {
        Some((canvas, accent)) => vivid::derive(dark, seed_color(canvas), seed_color(accent)),
        None => ThemePreset::T3Chat.colors(dark),
    };
    overlay(&mut colors, roles);
    colors
}

/// `canvas` and `accent` when a theme names both, as text.
fn seeds(theme: &Value) -> Option<(&str, &str)> {
    Some((
        theme.get("canvas")?.as_str()?,
        theme.get("accent")?.as_str()?,
    ))
}

/// A theme the connected server publishes (`ServerConfig.environmentThemes`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnvironmentTheme {
    /// Its id.
    pub id: String,
    /// The name a picker shows.
    pub label: String,
    /// Its light colours, when it has them.
    pub light: Option<ThemeColors>,
    /// Its dark colours, when it has them.
    pub dark: Option<ThemeColors>,
}

impl EnvironmentTheme {
    /// Reads one `EnvironmentTheme` off the wire as `publishedThemeDefinitions` does; `None` for
    /// one that is malformed, reserved, or names neither seeds nor a colour role.
    ///
    /// With `canvas` and `accent` its own appearance is the web generator's palette for them;
    /// without, T3 Chat's. `colors` overlays that. A variant for the other appearance builds on
    /// T3 Chat's palette for it; one repeating its own appearance is ignored, as on the web.
    #[must_use]
    pub fn parse(value: &Value) -> Option<Self> {
        let id = value.get("id")?.as_str()?.trim();
        if id.is_empty() || reserved_theme_id(id) {
            return None;
        }
        let label = value.get("name")?.as_str()?.trim();
        let own_dark = appearance_is_dark(value.get("appearance"))?;
        let seeds = seeds(value);
        let colors = value.get("colors");
        let other = value
            .get("variants")
            .and_then(|variants| variants.get(if own_dark { "light" } else { "dark" }))
            .filter(|roles| roles.is_object());
        let names_a_role = |roles: Option<&Value>| {
            roles.and_then(Value::as_object).is_some_and(|roles| {
                roles.iter().any(|(role, color)| {
                    known_role(role) && color.as_str().and_then(parse_css_color).is_some()
                })
            })
        };
        if seeds.is_none() && !names_a_role(colors) && !names_a_role(other) {
            return None;
        }
        let own = theme_palette(own_dark, seeds, colors);
        let other = other.map(|roles| theme_palette(!own_dark, None, Some(roles)));
        let (light, dark) = if own_dark {
            (other, Some(own))
        } else {
            (Some(own), other)
        };
        Some(Self {
            id: id.to_owned(),
            label: if label.is_empty() { id } else { label }.to_owned(),
            light,
            dark,
        })
    }

    /// Reads a T3 Code theme file (`ThemeFile` v1, what Settings → Appearance exports) as
    /// strictly as `parseThemeFile` does, or says why it can't.
    pub fn parse_file(value: &Value) -> Result<Self, &'static str> {
        let file = value
            .as_object()
            .ok_or("Theme files must contain a JSON object.")?;
        if file.get("version").and_then(Value::as_f64) != Some(1.0) {
            return Err("This theme file uses an unsupported version. Expected 1.");
        }
        let name = file
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| theme_label(name))
            .ok_or("Theme files need a name (48 characters or fewer).")?;
        let dark = appearance_is_dark(file.get("appearance"))
            .ok_or("Theme files need an appearance of \"light\" or \"dark\".")?;
        let colors = file
            .get("colors")
            .filter(|colors| colors.is_object())
            .ok_or("Theme files need a colors object.")?;
        let id = match file.get("id") {
            None => theme_id_from_name(name),
            Some(id) => id.as_str().unwrap_or_default().to_owned(),
        };
        if !theme_id(&id) {
            return Err("Theme ids may only contain lowercase letters, numbers, and hyphens.");
        }
        if reserved_theme_id(&id) {
            return Err("The theme id is reserved.");
        }
        strict_roles(colors)?;
        if file.get("collection").is_some_and(|collection| {
            let label = collection.get("label").and_then(Value::as_str);
            let id = collection.get("id").and_then(Value::as_str);
            !(id.is_some_and(collection_id) && label.map(str::trim).is_some_and(theme_label))
        }) {
            return Err("Theme collections need a valid id and label.");
        }
        if file.get("css").is_some_and(|css| {
            css.as_str()
                .is_none_or(|css| css.encode_utf16().count() > THEME_CSS_MAX_LENGTH)
        }) {
            return Err("Theme CSS must be text of 100000 characters or fewer.");
        }
        let seeds = match (file.get("canvas"), file.get("accent")) {
            (Some(canvas), Some(accent)) => {
                let literal = |seed: &Value| seed.as_str().and_then(seed_color).is_some();
                if !literal(canvas) {
                    return Err("The theme's \"canvas\" must be a literal CSS color.");
                }
                if !literal(accent) {
                    return Err("The theme's \"accent\" must be a literal CSS color.");
                }
                seeds(value)
            }
            _ => None,
        };
        let own = theme_palette(dark, seeds, Some(colors));
        let mut other = None;
        if let Some(variants) = file.get("variants") {
            let variants = variants
                .as_object()
                .ok_or("Theme variants must be an object.")?;
            for (appearance, roles) in variants {
                let variant_dark = dark_word(appearance)
                    .ok_or("Theme variants may only be named \"light\" or \"dark\".")?;
                if variant_dark == dark {
                    return Err("Theme variants must not repeat the base appearance.");
                }
                strict_roles(roles)?;
                other = Some(theme_palette(variant_dark, None, Some(roles)));
            }
        }
        let (light, dark) = if dark {
            (other, Some(own))
        } else {
            (Some(own), other)
        };
        Ok(Self {
            id,
            label: name.to_owned(),
            light,
            dark,
        })
    }

    /// Every theme in a `ServerConfig.environmentThemes` list that reads cleanly.
    #[must_use]
    pub fn parse_all(themes: &[Value]) -> Vec<Self> {
        themes.iter().filter_map(Self::parse).collect()
    }

    /// Its colours in one appearance, when it has that appearance.
    #[must_use]
    pub fn colors(&self, dark: bool) -> Option<ThemeColors> {
        if dark { self.dark } else { self.light }
    }
}

fn overlay(colors: &mut ThemeColors, roles: Option<&Value>) {
    let Some(roles) = roles.and_then(Value::as_object) else {
        return;
    };
    for (role, value) in roles {
        if let Some(color) = value.as_str().and_then(parse_css_color) {
            colors.set(role, color);
        }
    }
}

/// `THEME_CSS_MAX_LENGTH`.
const THEME_CSS_MAX_LENGTH: usize = 100_000;

/// `isThemeLabel`: trimmed, 1 to 48 characters (UTF-16 units, as JavaScript counts them).
fn theme_label(label: &str) -> bool {
    (1..=48).contains(&label.encode_utf16().count())
}

/// `isThemeId`: `^[a-z0-9](?:[a-z0-9-]{0,47})$`.
fn theme_id(id: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut chars = id.chars();
    id.len() <= 48 && chars.next().is_some_and(alnum) && chars.all(|c| alnum(c) || c == '-')
}

/// A collection id: `^[a-z0-9][a-z0-9.:-]{0,127}$`, any case.
fn collection_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 128
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || ".:-".contains(c))
}

/// `themeIdFromName`: the name's ASCII letters and digits joined by hyphens, else an FNV-1a
/// hash of it, so names without them still get stable, distinct ids.
fn theme_id_from_name(name: &str) -> String {
    let label = name.trim().to_lowercase();
    let mut id = String::new();
    let mut gap = false;
    for c in label.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !id.is_empty() {
                id.push('-');
            }
            gap = false;
            id.push(c);
        } else {
            gap = true;
        }
    }
    id.truncate(48);
    if !id.is_empty() {
        return id;
    }
    if label.is_empty() {
        return "custom-theme".to_owned();
    }
    let hash = label.encode_utf16().fold(2_166_136_261_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    });
    let mut digits = Vec::new();
    let mut rest = hash;
    loop {
        digits.push(char::from_digit(rest % 36, 36).unwrap_or('0'));
        rest /= 36;
        if rest == 0 {
            break;
        }
    }
    format!("theme-{}", digits.iter().rev().collect::<String>())
}

/// `parseThemeColorOverrides`: an object of at least one role, each a known role with a
/// literal colour.
fn strict_roles(roles: &Value) -> Result<(), &'static str> {
    let roles = roles.as_object().ok_or("Theme colors must be objects.")?;
    if roles.is_empty() {
        return Err("Add at least one color role to the theme file.");
    }
    for (role, color) in roles {
        if !known_role(role) {
            return Err("The theme file names a color role T3 Code does not support.");
        }
        if color.as_str().and_then(parse_css_color).is_none() {
            return Err("Theme colors must be literal CSS colors such as oklch(0.62 0.2 280).");
        }
    }
    Ok(())
}

/// Where custom theme files live under the state home.
pub const THEMES_DIR: &str = "themes";

/// The largest theme file read; a real one is a few kilobytes.
pub const MAX_THEME_FILE_BYTES: u64 = 64 * 1024;

/// The theme files in `<state_home>/themes/*.json` that read cleanly, in file-name order, the
/// first of any id kept. Read-only: a symlinked folder or file, anything over 64 KiB, and a
/// file that is not a valid `ThemeFile` v1 are skipped, never repaired.
///
/// They resolve as the web resolves custom themes: after the built-ins, before the server's,
/// so pass them ahead of the published ones to [`resolve`].
#[must_use]
pub fn load_custom_themes(state_home: &Path) -> Vec<EnvironmentTheme> {
    let folder = state_home.join(THEMES_DIR);
    let real_folder = std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir());
    let Some(entries) = real_folder
        .then(|| std::fs::read_dir(&folder).ok())
        .flatten()
    else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    let mut themes: Vec<EnvironmentTheme> = Vec::new();
    for path in paths {
        match read_theme_file(&path) {
            Ok(theme) if themes.iter().all(|kept| kept.id != theme.id) => themes.push(theme),
            Ok(theme) => {
                tracing::debug!(path = %path.display(), id = %theme.id, "a theme with this id was already read");
            }
            Err(why) => tracing::debug!(path = %path.display(), why, "skipped a theme file"),
        }
    }
    themes
}

fn read_theme_file(path: &Path) -> Result<EnvironmentTheme, &'static str> {
    use std::io::Read;
    let checked = std::fs::symlink_metadata(path).map_err(|_| "unreadable")?;
    if !checked.file_type().is_file() {
        return Err("not a regular file");
    }
    if checked.len() > MAX_THEME_FILE_BYTES {
        return Err("larger than 64 KiB");
    }
    let file = std::fs::File::open(path).map_err(|_| "unreadable")?;
    // No `O_NOFOLLOW` without libc: the file opened must be the one just checked, so a symlink
    // swapped in between is refused all the same.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().map_err(|_| "unreadable")?;
        if (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
            return Err("changed while it was read");
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_THEME_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 > MAX_THEME_FILE_BYTES {
        return Err("larger than 64 KiB");
    }
    let value = serde_json::from_slice::<Value>(&bytes).map_err(|_| "not JSON")?;
    EnvironmentTheme::parse_file(&value)
}

/// The palette for theme `theme_id` in one appearance: a built-in, else the first of `themes`
/// with that id (custom theme files, then the server's), else T3 Code. A theme without that
/// appearance draws T3 Code's.
#[must_use]
pub fn resolve<'a>(
    theme_id: &str,
    dark: bool,
    themes: impl IntoIterator<Item = &'a EnvironmentTheme>,
) -> Palette {
    if let Some(preset) = ThemePreset::from_id(theme_id) {
        return Palette::from_theme(&preset.colors(dark), dark);
    }
    themes
        .into_iter()
        .find(|theme| theme.id == theme_id)
        .and_then(|theme| theme.colors(dark))
        .map_or_else(
            || Palette::new(dark),
            |colors| Palette::from_theme(&colors, dark),
        )
}

/// What the window remembers about its look (`appearance.json` in the app's state home).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppearancePrefs {
    /// Light, dark or the system's.
    pub mode: AppearanceMode,
    /// The theme's id (a [`ThemePreset::id`] or a published theme's).
    pub theme: String,
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self {
            mode: AppearanceMode::System,
            theme: ThemePreset::T3Code.id().to_owned(),
        }
    }
}

/// The file the preferences live in.
pub const APPEARANCE_FILE: &str = "appearance.json";

impl AppearancePrefs {
    /// The native app's own state home, `~/.t3-rune`; never the live `~/.t3`.
    #[must_use]
    pub fn default_home() -> Option<PathBuf> {
        Self::home_dir().map(|home| home.join(".t3-rune"))
    }

    /// Nightly's state folder (`stateDir`): `$T3CODE_HOME/userdata`, else `~/.t3/userdata`.
    #[must_use]
    pub fn nightly_home() -> Option<PathBuf> {
        let base = std::env::var_os("T3CODE_HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| Self::home_dir().map(|home| home.join(".t3")))?;
        Some(base.join("userdata"))
    }

    fn home_dir() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }

    /// `<state_home>/appearance.json`.
    #[must_use]
    pub fn path(state_home: &Path) -> PathBuf {
        state_home.join(APPEARANCE_FILE)
    }

    /// The saved preferences; missing, unreadable or malformed fields read as the defaults.
    #[must_use]
    pub fn load(state_home: &Path) -> Self {
        let saved = std::fs::read(Self::path(state_home))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let field = |key: &str| {
            saved
                .as_ref()
                .and_then(|value| value.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|word| !word.is_empty())
        };
        let defaults = Self::default();
        Self {
            mode: field("mode")
                .and_then(AppearanceMode::from_id)
                .unwrap_or(defaults.mode),
            theme: field("theme").map_or(defaults.theme, str::to_owned),
        }
    }

    /// Writes `<state_home>/appearance.json` in one rename, creating the home owner-only.
    pub fn save(&self, state_home: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let refused = |what: &str| std::io::Error::other(format!("{what} is a symlink"));
        if state_home.is_symlink() {
            return Err(refused("the state directory"));
        }
        t3_shared::pure::private_fs::create_private_dir_all(state_home)?;
        let file = Self::path(state_home);
        if file.is_symlink() {
            return Err(refused("appearance.json"));
        }
        let body = serde_json::to_vec_pretty(&serde_json::json!({
            "mode": self.mode.id(),
            "theme": self.theme,
        }))
        .map_err(std::io::Error::other)?;
        let mut temp = tempfile::NamedTempFile::new_in(state_home)?;
        temp.write_all(&body)?;
        temp.as_file().sync_all()?;
        temp.persist(&file).map_err(|error| error.error)?;
        Ok(())
    }
}

/// What a device sets beside its theme in Settings → Appearance: the contrast slider, the
/// interface, code and terminal type sizes (each relative to the stock look) and the chat width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppearanceTuning {
    /// `appearanceContrast` (50–200%) less 100%, as a fraction: `0.0` is the stock look, `1.0`
    /// is 200% and `-0.5` is 50%. See [`Palette::with_contrast`].
    pub contrast_boost: f32,
    /// `fontSizeInterface` over its 16 px default.
    pub ui_font_scale: f32,
    /// `fontSizeCode` over its 13 px default.
    pub code_font_scale: f32,
    /// `fontSizeTerminal` over its 12 px default.
    pub terminal_font_scale: f32,
    /// `chatWidth`'s cap on the chat column ([`chat_max_width_pt`]).
    pub chat_max_width_pt: f32,
    /// The server settings' `fontFamily*` overrides ([`AppearanceTuning::with_font_families`]).
    pub font_families: FontFamilies,
}

impl Default for AppearanceTuning {
    fn default() -> Self {
        Self {
            contrast_boost: 0.0,
            ui_font_scale: 1.0,
            code_font_scale: 1.0,
            terminal_font_scale: 1.0,
            chat_max_width_pt: metrics::CHAT_MAX_WIDTH,
            font_families: FontFamilies::default(),
        }
    }
}

/// The type families `applyAppearanceFontVariables` sets (`--font-sans`, `--font-mono`,
/// `--font-composer`, the terminal's), as Rune families: the app's sans and mono slots until a
/// setting names a CSS family list, which then leads the slot it replaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontFamilies {
    /// `--font-sans`: interface type.
    pub sans: Family,
    /// `--font-mono`: code, and every `font-mono` label.
    pub code: Family,
    /// `--font-composer`: the prompt, which follows `sans` unless set.
    pub composer: Family,
    /// The terminal's.
    pub terminal: Family,
}

impl Default for FontFamilies {
    fn default() -> Self {
        Self {
            sans: Family::Sans,
            code: Family::Mono,
            composer: Family::Sans,
            terminal: Family::Mono,
        }
    }
}

impl FontFamilies {
    /// The families `preferences` name (already sanitized by `read_font_families`); an empty
    /// one keeps its slot. A code or terminal list ends in `ui-monospace`, so a missing face
    /// falls back to the system's monospaced font rather than to sans.
    #[must_use]
    pub fn from_preferences(preferences: &FontFamilyPreferences) -> Self {
        let named = |list: &str, fallback: &str, slot: Family| {
            let list = list.trim();
            if list.is_empty() {
                slot
            } else {
                Family::Named(interned_family(&format!("{list}{fallback}")))
            }
        };
        let sans = named(&preferences.sans, "", Family::Sans);
        Self {
            sans,
            code: named(&preferences.code, ", ui-monospace", Family::Mono),
            composer: named(&preferences.composer, "", sans),
            terminal: named(&preferences.terminal, ", ui-monospace", Family::Mono),
        }
    }

    /// `family` as the device draws it: the sans slot as `sans` and the mono slot as `code`.
    #[must_use]
    pub fn resolve(&self, family: Family) -> Family {
        match family {
            Family::Sans => self.sans,
            Family::Mono => self.code,
            other => other,
        }
    }
}

/// `list` with a `'static` lifetime, as [`Family::Named`] holds it. Each distinct list leaks
/// once; a device only ever names a handful (each at most `MAX_FONT_FAMILY_BYTES`).
fn interned_family(list: &str) -> &'static str {
    static LISTS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut lists = LISTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = lists.get(list) {
        return known;
    }
    let leaked: &'static str = Box::leak(list.to_owned().into_boxed_str());
    lists.insert(leaked);
    leaked
}

/// The chat column's widest for a `chatWidth` setting (`index.css`'s `data-chat-width`):
/// `comfortable` keeps `--chat-content-max-width` (46rem), `wide` is 72rem and `full` has no cap
/// (infinite, so `available.min(cap)` is the column). Anything else reads as `comfortable`.
#[must_use]
pub fn chat_max_width_pt(setting: &str) -> f32 {
    match setting {
        "wide" => 1152.0,
        "full" => f32::INFINITY,
        _ => metrics::CHAT_MAX_WIDTH,
    }
}

/// `style` at `scale` times its size and line height, as a root font size scales `rem` type.
#[must_use]
pub fn scaled_text_style(style: TextStyle, scale: f32) -> TextStyle {
    TextStyle {
        size: style.size * scale,
        line_height: style.line_height * scale,
        ..style
    }
}

impl AppearanceTuning {
    /// From the settings' own values: the contrast in percent and the three sizes in pixels,
    /// each rounded and held to its range as the web's `clampFontSize` does (a value that is
    /// not a number reads as the default).
    #[must_use]
    pub fn from_settings(contrast: f32, interface: f32, code: f32, terminal: f32) -> Self {
        let held = |value: f32, (low, high): (f32, f32), default: f32| {
            if value.is_finite() {
                value.round().clamp(low, high)
            } else {
                default
            }
        };
        Self {
            contrast_boost: held(contrast, (50.0, 200.0), 100.0) / 100.0 - 1.0,
            ui_font_scale: held(interface, (12.0, 20.0), 16.0) / 16.0,
            code_font_scale: held(code, (10.0, 18.0), 13.0) / 13.0,
            terminal_font_scale: held(terminal, (8.0, 20.0), 12.0) / 12.0,
            ..Self::default()
        }
    }

    /// This tuning drawing the families the server settings name (`read_font_families`).
    #[must_use]
    pub fn with_font_families(self, preferences: &FontFamilyPreferences) -> Self {
        Self {
            font_families: FontFamilies::from_preferences(preferences),
            ..self
        }
    }
}

/// CSS `color-mix(in srgb, a, b t)` with alpha: premultiplied, in gamma-encoded sRGB.
fn color_mix_srgb(a: Color, b: Color, t: f32) -> Color {
    let (wa, wb) = (a.a * (1.0 - t), b.a * t);
    let alpha = wa + wb;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let m = |x: f32, y: f32| srgb_decode((srgb_encode(x) * wa + srgb_encode(y) * wb) / alpha);
    Color {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
        a: alpha,
    }
}

/// CSS `color-mix(in oklab, a, b t)` with alpha, premultiplied.
fn color_mix_oklab(a: Color, b: Color, t: f32) -> Color {
    let ([la, aa, ba, _], [lb, ab, bb, _]) = (a.to_oklab(), b.to_oklab());
    let (wa, wb) = (a.a * (1.0 - t), b.a * t);
    let alpha = wa + wb;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let m = |x: f32, y: f32| (x * wa + y * wb) / alpha;
    Color::from_oklab([m(la, lb), m(aa, ab), m(ba, bb), alpha])
}

/// The semantic colours of one appearance.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Whether this is the dark appearance.
    pub dark: bool,
    /// `--background`.
    pub background: Color,
    /// `--sidebar`.
    pub sidebar: Color,
    /// `--foreground`.
    pub foreground: Color,
    /// `--muted-foreground`.
    pub muted: Color,
    /// `--secondary-label` (sidebar metadata).
    pub secondary: Color,
    /// `--card` (composer, cards).
    pub card: Color,
    /// `--popover` (menus, dialogs).
    pub popover: Color,
    /// `--border`.
    pub border: Color,
    /// `--input` (control outlines).
    pub input: Color,
    /// `--accent` (hover surface).
    pub accent: Color,
    /// `--accent-foreground`.
    pub accent_foreground: Color,
    /// `--secondary` (a secondary button's fill).
    pub surface_secondary: Color,
    /// `--secondary-foreground` (a secondary button's ink).
    pub secondary_foreground: Color,
    /// `--muted` (quiet fills: footers, tracks).
    pub surface_muted: Color,
    /// `--placeholder`.
    pub placeholder: Color,
    /// `--icon-muted`.
    pub icon_muted: Color,
    /// `--ring` (focus rings and the picked option).
    pub ring: Color,
    /// `--message-surface` (the user's turn).
    pub message: Color,
    /// `--message-foreground`.
    pub message_foreground: Color,
    /// `--code-background`.
    pub code: Color,
    /// `--code-foreground`.
    pub code_foreground: Color,
    /// `--sidebar-foreground`.
    pub sidebar_foreground: Color,
    /// `--sidebar-muted-foreground`.
    pub sidebar_muted: Color,
    /// `--sidebar-border`.
    pub sidebar_border: Color,
    /// `--sidebar-control-surface`.
    pub sidebar_control: Color,
    /// `--sidebar-row-hover`.
    pub row_hover: Color,
    /// `--sidebar-row-active`.
    pub row_active: Color,
    /// `--sidebar-row-selected`.
    pub row_selected: Color,
    /// `--toolbar-background`.
    pub toolbar: Color,
    /// `--toolbar-border`.
    pub toolbar_border: Color,
    /// `--primary` (solid controls share the theme's action colour).
    pub primary: Color,
    /// `--primary-foreground`.
    pub primary_foreground: Color,
    /// `--message-action-hover`.
    pub primary_hover: Color,
    /// `--success-foreground`.
    pub success: Color,
    /// `--warning-foreground`.
    pub warning: Color,
    /// `--warning-surface`.
    pub warning_surface: Color,
    /// `--error-foreground`.
    pub error: Color,
    /// `--destructive` (`--error`): what a destructive control tints itself with.
    pub destructive: Color,
    /// `--error-surface`.
    pub error_surface: Color,
    /// `--info-foreground`.
    pub info: Color,
    /// `--diff-addition-foreground`.
    pub addition: Color,
    /// `--diff-deletion-foreground`.
    pub deletion: Color,
    /// `--terminal-background`.
    pub terminal: Color,
    /// `--terminal-foreground`.
    pub terminal_foreground: Color,
    /// `--terminal-cursor`.
    pub terminal_cursor: Color,
    /// `--terminal-selection-background`.
    pub terminal_selection: Color,
    /// The send button at rest (no draft).
    pub send_idle: Color,
    /// The dimmed window behind a dialog (`dialog-backdrop`).
    pub scrim: Color,
    /// The 16 standard terminal colours (`ThreadTerminalDrawer.tsx`'s `TERMINAL_PALETTES`).
    pub ansi: [(u8, u8, u8); 16],
    /// The device's type sizes, families and chat width; [`Palette::ui`], [`Palette::code`] and
    /// [`Palette::composer`] apply them. Its contrast is applied by [`Palette::with_contrast`],
    /// not by setting this.
    pub tuning: AppearanceTuning,
}

/// `TERMINAL_PALETTES.light`.
const ANSI_LIGHT: [u32; 16] = [
    0x00_0000, 0xcd_3131, 0x10_7c10, 0x94_9800, 0x04_51a5, 0xbc_05bc, 0x05_98bc, 0x55_5555,
    0x66_6666, 0xcd_3131, 0x14_ce14, 0xb5_ba00, 0x04_51a5, 0xbc_05bc, 0x05_98bc, 0xa5_a5a5,
];

/// `TERMINAL_PALETTES.dark`.
const ANSI_DARK: [u32; 16] = [
    0x00_0000, 0xcd_3131, 0x0d_bc79, 0xe5_e510, 0x24_72c8, 0xbc_3fbc, 0x11_a8cd, 0xe5_e5e5,
    0x66_6666, 0xf1_4c4c, 0x23_d18b, 0xf5_f543, 0x3b_8eea, 0xd6_70d6, 0x29_b8db, 0xe5_e5e5,
];

fn rgb_triples(hexes: [u32; 16]) -> [(u8, u8, u8); 16] {
    hexes.map(|hex| {
        let channel = |shift: u32| ((hex >> shift) & 0xff) as u8;
        (channel(16), channel(8), channel(0))
    })
}

impl Palette {
    /// T3 Code's stock look in the appearance for `dark`.
    #[must_use]
    pub fn new(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    /// T3 Code, dark (`@variant dark`).
    #[must_use]
    pub fn dark() -> Self {
        Self::from_theme(&t3_code_dark(), true)
    }

    /// T3 Code, light (`:root`).
    #[must_use]
    pub fn light() -> Self {
        Self::from_theme(&t3_code_light(), false)
    }

    /// The tokens a theme's roles set, as `index.css` maps `--app-theme-*` onto them. Success,
    /// info and the diff colours stay T3 Code's in every theme, as on the web.
    #[must_use]
    pub fn from_theme(colors: &ThemeColors, dark: bool) -> Self {
        let semantic = |light: u32, dark_hex: u32| srgb(if dark { dark_hex } else { light });
        Self {
            dark,
            background: colors.canvas,
            sidebar: colors.sidebar,
            foreground: colors.text,
            muted: colors.muted_foreground,
            secondary: colors.secondary_label,
            card: colors.surface,
            popover: colors.surface_overlay,
            border: colors.border,
            input: colors.input,
            accent: colors.accent_surface,
            accent_foreground: colors.accent_surface_foreground,
            surface_secondary: colors.secondary,
            secondary_foreground: colors.secondary_foreground,
            surface_muted: colors.muted,
            placeholder: colors.placeholder,
            icon_muted: colors.icon_muted,
            ring: colors.focus,
            message: colors.message_surface,
            message_foreground: colors.message_foreground,
            code: colors.code_background,
            code_foreground: colors.code_foreground,
            sidebar_foreground: colors.sidebar_foreground,
            sidebar_muted: colors.sidebar_muted_foreground,
            sidebar_border: colors.sidebar_border,
            sidebar_control: colors.sidebar_control_surface,
            row_hover: colors.sidebar_row_hover,
            row_active: colors.sidebar_row_active,
            row_selected: colors.sidebar_row_selected,
            toolbar: colors.toolbar,
            toolbar_border: colors.toolbar_border,
            primary: colors.message_action,
            primary_foreground: colors.message_action_foreground,
            primary_hover: colors.message_action_hover,
            success: semantic(0x00_7a55, 0x00_d492),
            warning: colors.warning_foreground,
            warning_surface: colors.warning_surface,
            error: colors.error_foreground,
            destructive: colors.error,
            error_surface: colors.error_surface,
            info: semantic(0x14_47e6, 0x51_a2ff),
            addition: semantic(0x00_7a55, 0x00_d492),
            deletion: semantic(0xc1_0007, 0xff_6467),
            terminal: colors.terminal_background,
            terminal_foreground: colors.terminal_foreground,
            terminal_cursor: colors.terminal_cursor,
            terminal_selection: colors.terminal_selection,
            send_idle: if dark {
                mix_srgb(colors.surface, colors.text, 0.1)
            } else {
                colors.border
            },
            scrim: colors.canvas.alpha(if dark { 0.64 } else { 0.6 }),
            ansi: rgb_triples(if dark { ANSI_DARK } else { ANSI_LIGHT }),
            tuning: AppearanceTuning::default(),
        }
    }

    /// Interface type (`style`) at the device's interface font size, as `rem` type follows
    /// `fontSizeInterface`, in its sans (or, for a mono style, code) family.
    #[must_use]
    pub fn ui(&self, style: TextStyle) -> TextStyle {
        let families = &self.tuning.font_families;
        scaled_text_style(style, self.tuning.ui_font_scale).family(families.resolve(style.family))
    }

    /// Code (`style`) at the device's code font size (`--font-size-code`) in its code family.
    #[must_use]
    pub fn code(&self, style: TextStyle) -> TextStyle {
        scaled_text_style(style, self.tuning.code_font_scale).family(self.tuning.font_families.code)
    }

    /// The prompt (`style`): interface size, in the composer family (`--font-composer`).
    #[must_use]
    pub fn composer(&self, style: TextStyle) -> TextStyle {
        scaled_text_style(style, self.tuning.ui_font_scale)
            .family(self.tuning.font_families.composer)
    }

    /// This palette at a contrast `boost` ([`AppearanceTuning::contrast_boost`], held to
    /// −0.5…1.0), as `index.css`'s `--contrast-*` tokens apply `--appearance-contrast-*`: text
    /// moves toward black (white when dark) by the boost and hairlines toward the text by a
    /// quarter of it; below 0, text fades into its surface and hairlines fade out.
    #[must_use]
    pub fn with_contrast(mut self, boost: f32) -> Self {
        let boost = if boost.is_finite() {
            boost.clamp(-0.5, 1.0)
        } else {
            0.0
        };
        if boost == 0.0 {
            return self;
        }
        let base = (1.0 + boost).min(1.0);
        let ink_boost = boost.max(0.0);
        let line_boost = ink_boost / 4.0;
        let target = if self.dark {
            Color::WHITE
        } else {
            Color::BLACK
        };
        let ink = |token: Color, surface: Color| {
            color_mix_oklab(color_mix_oklab(surface, token, base), target, ink_boost)
        };
        let line = |token: Color, toward: Color| {
            color_mix_srgb(token.alpha(token.a * base), toward, line_boost)
        };
        let (text, sidebar_text) = (self.foreground, self.sidebar_foreground);
        self.foreground = ink(text, self.background);
        self.muted = ink(self.muted, self.background);
        self.placeholder = ink(self.placeholder, self.background);
        self.secondary = ink(self.secondary, self.background);
        self.icon_muted = ink(self.icon_muted, self.background);
        self.accent_foreground = ink(self.accent_foreground, self.accent);
        self.secondary_foreground = ink(self.secondary_foreground, self.surface_secondary);
        self.message_foreground = ink(self.message_foreground, self.message);
        self.sidebar_foreground = ink(sidebar_text, self.sidebar);
        self.sidebar_muted = ink(self.sidebar_muted, self.sidebar);
        self.ring = color_mix_oklab(
            color_mix_oklab(self.background, self.ring, base),
            target,
            line_boost,
        );
        self.border = line(self.border, text);
        self.input = line(self.input, text);
        self.accent = line(self.accent, text);
        self.toolbar_border = line(self.toolbar_border, text);
        self.sidebar_border = line(self.sidebar_border, sidebar_text);
        self.row_hover = line(self.row_hover, sidebar_text);
        self.row_active = line(self.row_active, sidebar_text);
        self.row_selected = line(self.row_selected, sidebar_text);
        self
    }

    /// A rune-kit token set seeded from this palette, for kit editors and markdown.
    #[must_use]
    pub fn kit(&self) -> Kit {
        Kit::from_palette(PaletteSeed {
            bg: self.background,
            fg: self.foreground,
            accent: self.primary,
        })
    }

    /// The tint behind an added diff line.
    #[must_use]
    pub fn addition_fill(&self) -> Color {
        self.addition.alpha(if self.dark { 0.12 } else { 0.10 })
    }

    /// The tint behind a deleted diff line.
    #[must_use]
    pub fn deletion_fill(&self) -> Color {
        self.deletion.alpha(if self.dark { 0.12 } else { 0.09 })
    }

    /// A hairline that separates without drawing attention: `--border` at `alpha` of its own
    /// strength (Tailwind's `border-border/60`).
    #[must_use]
    pub fn hairline(&self, alpha: f32) -> Color {
        self.border.alpha(self.border.a * alpha)
    }

    /// `foreground` at `alpha`, the web's `bg-foreground/[n%]` washes.
    #[must_use]
    pub fn wash(&self, alpha: f32) -> Color {
        self.foreground.alpha(alpha)
    }

    /// A raised popover surface (`ui/popover.tsx`): the popover fill, a hairline outline,
    /// `rounded-lg` and the soft drop the web gives floating menus.
    #[must_use]
    pub fn popover(&self, panel: rune::El) -> rune::El {
        let panel = panel
            .fill(self.popover)
            .border(1.0, self.wash(0.1))
            .radius(metrics::RADIUS_LG);
        if self.dark {
            panel.box_shadow(Shadow {
                y: 18.0,
                blur: 44.0,
                spread: -18.0,
                color: Color::BLACK.alpha(0.8),
                ..Shadow::default()
            })
        } else {
            panel.box_shadow(Shadow {
                y: 16.0,
                blur: 40.0,
                spread: -18.0,
                color: Color::BLACK.alpha(0.55),
                ..Shadow::default()
            })
        }
    }

    /// A dialog surface (`dialog-glass`): the canvas over a blurred window, a hairline
    /// in the foreground's 10% (8% white on dark), `rounded-2xl` and the deep dialog drop.
    #[must_use]
    pub fn dialog(&self, panel: rune::El) -> rune::El {
        let panel = panel
            .fill(self.background.alpha(0.96))
            .backdrop_blur(6.0)
            .radius(metrics::RADIUS_DIALOG);
        if self.dark {
            panel
                .border(1.0, Color::WHITE.alpha(0.08))
                .box_shadow(Shadow {
                    y: 1.0,
                    color: Color::WHITE.alpha(0.04),
                    inset: true,
                    ..Shadow::default()
                })
                .box_shadow(Shadow {
                    y: 24.0,
                    blur: 72.0,
                    spread: -20.0,
                    color: Color::BLACK.alpha(0.9),
                    ..Shadow::default()
                })
        } else {
            panel.border(1.0, self.wash(0.1)).box_shadow(Shadow {
                y: 24.0,
                blur: 64.0,
                spread: -24.0,
                color: Color::BLACK.alpha(0.65),
                ..Shadow::default()
            })
        }
    }

    /// The dimmed, softly blurred window behind a dialog (`dialog-backdrop`).
    #[must_use]
    pub fn backdrop(&self, key: &str) -> rune::El {
        rune::el()
            .key(key.to_owned())
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(self.scrim)
            .backdrop_blur(2.0)
            .a11y_hidden()
    }

    /// A project badge's ink: Tailwind `-400` on dark, `-600` on light.
    #[must_use]
    pub fn project_ink(&self, color: ProjectColor) -> Color {
        let (light, dark) = match color {
            ProjectColor::Gray => (0x4b_5563, 0x9c_a3af),
            ProjectColor::Red => (0xdc_2626, 0xf8_7171),
            ProjectColor::Orange => (0xea_580c, 0xfb_923c),
            ProjectColor::Amber => (0xd9_7706, 0xfb_bf24),
            ProjectColor::Yellow => (0xca_8a04, 0xfa_cc15),
            ProjectColor::Lime => (0x65_a30d, 0xa3_e635),
            ProjectColor::Green => (0x16_a34a, 0x4a_de80),
            ProjectColor::Emerald => (0x05_9669, 0x34_d399),
            ProjectColor::Teal => (0x0d_9488, 0x2d_d4bf),
            ProjectColor::Cyan => (0x08_91b2, 0x22_d3ee),
            ProjectColor::Sky => (0x02_84c7, 0x38_bdf8),
            ProjectColor::Blue => (0x25_63eb, 0x60_a5fa),
            ProjectColor::Indigo => (0x4f_46e5, 0x81_8cf8),
            ProjectColor::Violet => (0x7c_3aed, 0xa7_8bfa),
            ProjectColor::Purple => (0x93_33ea, 0xc0_84fc),
            ProjectColor::Fuchsia => (0xc0_26d3, 0xe8_79f9),
            ProjectColor::Pink => (0xdb_2777, 0xf4_72b6),
            ProjectColor::Rose => (0xe1_1d48, 0xfb_7185),
        };
        srgb(if self.dark { dark } else { light })
    }
}

/// Type scale: Tailwind's `text-xs`/`text-sm`/`text-base` plus the web client's dense `2xs`.
pub mod type_ {
    use super::TextStyle;

    /// `text-sm`, regular: body copy, thread titles, messages.
    pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(21.0);
    /// `text-sm`, medium: titles, the breadcrumb's leaf.
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(14.0, 500.0).lh(20.0);
    /// `text-xs`: metadata, labels.
    pub const SMALL: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
    /// `text-xs`, medium.
    pub const SMALL_MEDIUM: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
    /// `text-2xs` (11px): keycaps' neighbours, counters and dense metadata.
    pub const MICRO: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0);
    /// `text-3xs` (10px) in a chip's medium weight: an image chip's size.
    pub const CHIP_SIZE: TextStyle = TextStyle::new(10.0, 500.0).lh(14.0);
    /// The wordmark's "T3".
    pub const BRAND: TextStyle = TextStyle::new(14.0, 700.0).lh(20.0);
    /// The wordmark's "Code".
    pub const BRAND_LIGHT: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
    /// Monospace code and tool titles.
    pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0).mono();
    /// Dense monospace for diffs and line numbers.
    pub const MONO_SMALL: TextStyle = TextStyle::new(11.5, 400.0).lh(17.0).mono();
    /// A dialog title.
    pub const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0);
    /// A settings section heading (`text-base font-semibold`).
    pub const HEADING: TextStyle = TextStyle::new(16.0, 600.0).lh(24.0);
    /// A section label (uppercase-free, quiet).
    pub const LABEL: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
    /// The project monogram.
    pub const MONOGRAM: TextStyle = TextStyle::new(7.5, 700.0).lh(9.0).mono();
}

/// Layout metrics in points, from the web client's CSS.
pub mod metrics {
    /// `SIDEBAR_WIDTH` (16rem).
    pub const SIDEBAR_WIDTH: f32 = 256.0;
    /// `--workspace-topbar-height`.
    pub const TOPBAR_HEIGHT: f32 = 52.0;
    /// `--chat-content-max-width` (46rem).
    pub const CHAT_MAX_WIDTH: f32 = 736.0;
    /// The terminal drawer's default height.
    pub const TERMINAL_HEIGHT: f32 = 280.0;
    /// The command palette's width (`max-w-xl`) and most height (`max-h-105`).
    pub const PALETTE_SIZE: (f32, f32) = (576.0, 420.0);
    /// The settings dialog's width.
    pub const SETTINGS_WIDTH: f32 = 860.0;
    /// Below this window width the sidebar folds away (the web's `md` breakpoint).
    pub const SIDEBAR_BREAKPOINT: f32 = 768.0;
    /// `--control-radius` (0.5rem): buttons, inputs, menu rows.
    pub const CONTROL_RADIUS: f32 = 8.0;
    /// `--radius` and its steps.
    pub const RADIUS_MD: f32 = 8.0;
    /// `rounded-sm` (`--radius` − 4px): keycaps, badges.
    pub const RADIUS_SM: f32 = 4.0;
    /// `rounded-xl`: cards, settings groups.
    pub const RADIUS_LG: f32 = 12.0;
    /// The user bubble and composer (`rounded-2xl` / `rounded-[20px]`).
    pub const RADIUS_XL: f32 = 18.0;
    /// A dialog's corners (`rounded-2xl`).
    pub const RADIUS_DIALOG: f32 = 16.0;
    /// A default button and input (`h-8` at `sm`).
    pub const CONTROL_HEIGHT: f32 = 32.0;
    /// A small button (`size="sm"`, `h-7` at `sm`).
    pub const CONTROL_HEIGHT_SM: f32 = 28.0;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        AppearanceMode, AppearancePrefs, AppearanceTuning, Color, EnvironmentTheme, ThemePreset,
        mix_srgb, parse_css_color, resolve,
    };

    /// The WCAG contrast of `ink` drawn over `surface`, compositing a translucent ink as a
    /// browser does.
    fn contrast(ink: Color, surface: Color) -> f32 {
        let ink = mix_srgb(surface, ink.alpha(1.0), ink.a);
        let (a, b) = (ink.luminance() + 0.05, surface.luminance() + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn every_built_in_theme_resolves_in_both_appearances_by_id_and_alias() {
        for preset in ThemePreset::ALL {
            assert_eq!(ThemePreset::from_id(preset.id()), Some(preset));
            let light = resolve(preset.id(), false, &[]);
            let dark = resolve(preset.id(), true, &[]);
            assert!(!light.dark && dark.dark);
            assert!(light.background.luminance() > dark.background.luminance());
            for p in [light, dark] {
                let name = format!(
                    "{} ({})",
                    preset.id(),
                    if p.dark { "dark" } else { "light" }
                );
                let canvas = p.background;
                let readable = [
                    ("text", contrast(p.foreground, canvas), 7.0),
                    ("muted text", contrast(p.muted, canvas), 4.5),
                    ("secondary label", contrast(p.secondary, canvas), 4.5),
                    ("error text", contrast(p.error, canvas), 4.5),
                    (
                        "sidebar text",
                        contrast(p.sidebar_foreground, p.sidebar),
                        7.0,
                    ),
                    ("sidebar muted", contrast(p.sidebar_muted, p.sidebar), 4.5),
                    (
                        "primary label",
                        contrast(p.primary_foreground, p.primary),
                        4.5,
                    ),
                    ("border", contrast(p.border, canvas), 1.05),
                    ("input outline", contrast(p.input, canvas), 1.05),
                ];
                for (role, ratio, least) in readable {
                    assert!(ratio >= least, "{name}: {role} at {ratio:.2}:1");
                }
            }
        }
        assert_eq!(ThemePreset::from_id("t3-ember"), Some(ThemePreset::Ember));
        assert_eq!(ThemePreset::from_id("default"), Some(ThemePreset::T3Code));
        assert_eq!(ThemePreset::from_id("solarized"), None);
        let ember = resolve("ember", false, &[]);
        assert!(
            ember.background.r > ember.background.b,
            "Ember's canvas is warm"
        );
    }

    #[test]
    fn css_colours_parse_as_theme_files_write_them() {
        assert_eq!(parse_css_color("#fff"), parse_css_color("#ffffff"));
        assert!(parse_css_color("oklch(0.976 0.003 303.2)").is_some());
        assert_eq!(
            parse_css_color("oklch(50% 0.1 120 / 0.5)").map(|color| color.a),
            Some(0.5)
        );
        for bad in ["", "red", "oklch(0.5 0.1)", "#12345", "rgb(0 0 0)"] {
            assert_eq!(parse_css_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_published_theme_overlays_its_roles_and_keeps_only_its_own_appearances() {
        let theme = EnvironmentTheme::parse(&json!({
            "id": "night-shift",
            "name": "Night shift",
            "appearance": "dark",
            "colors": { "canvas": "#101820", "messageAction": "#ff8800", "nope": "#000" },
        }))
        .expect("a theme");
        assert_eq!(theme.label, "Night shift");
        assert!(theme.light.is_none());
        let themes = [theme];
        let dark = resolve("night-shift", true, &themes);
        assert_eq!(Some(dark.background), parse_css_color("#101820"));
        assert_eq!(Some(dark.primary), parse_css_color("#ff8800"));
        let light = resolve("night-shift", false, &themes);
        assert_eq!(light.background, super::Palette::light().background);
        for reserved in ["dark", "ember", "t3-code"] {
            let value = json!({ "id": reserved, "name": "x", "appearance": "light" });
            assert_eq!(EnvironmentTheme::parse(&value), None, "{reserved}");
        }
    }

    /// `createVividThemeColors` run in Node on the web's own code (`themeColorToHex` of every
    /// role), for a warm cream canvas with an olive-gold accent and a dark one with gold.
    const PARCHMENT: (&str, &str, [(&str, &str); 47]) = (
        "#fdf6e3",
        "#b58900",
        [
            ("canvas", "#fdf6e3"),
            ("toolbar", "#fdf6e3"),
            ("toolbarBorder", "#e5d4ae"),
            ("surface", "#faf0dc"),
            ("surfaceRaised", "#efe5d0"),
            ("surfaceOverlay", "#e6ddc8"),
            ("text", "#1d1504"),
            ("textMuted", "#756e5c"),
            ("border", "#ddcdad"),
            ("input", "#d2c09b"),
            ("focus", "#b58900"),
            ("accent", "#b58900"),
            ("accentForeground", "#241523"),
            ("secondary", "#f7e0b0"),
            ("secondaryForeground", "#1d1504"),
            ("muted", "#f7e7c6"),
            ("mutedForeground", "#71664f"),
            ("placeholder", "#6e6553"),
            ("secondaryLabel", "#756e5c"),
            ("iconMuted", "#756e5c"),
            ("error", "#fb2c36"),
            ("errorForeground", "#c10007"),
            ("errorSurface", "#fde6d5"),
            ("warning", "#fe9a00"),
            ("warningForeground", "#b74b00"),
            ("warningSurface", "#fdefd1"),
            ("accentSurface", "#f2d9a4"),
            ("accentSurfaceForeground", "#1d1504"),
            ("messageSurface", "#edd298"),
            ("messageForeground", "#1d1504"),
            ("messageAction", "#689b4e"),
            ("messageActionForeground", "#241523"),
            ("messageActionHover", "#57883c"),
            ("codeBackground", "#f2ead9"),
            ("codeForeground", "#1d1504"),
            ("sidebar", "#f4e6c9"),
            ("sidebarForeground", "#1d1504"),
            ("sidebarMutedForeground", "#6f644f"),
            ("sidebarControlSurface", "#ecdebf"),
            ("sidebarRowHover", "#f5e0b5"),
            ("sidebarRowActive", "#efd6a1"),
            ("sidebarRowSelected", "#edd298"),
            ("sidebarBorder", "#dfcda8"),
            ("terminalBackground", "#fdf6e3"),
            ("terminalForeground", "#1d1504"),
            ("terminalCursor", "#b58900"),
            ("terminalSelection", "#e5cc98"),
        ],
    );

    const NIGHT: (&str, &str, [(&str, &str); 47]) = (
        "#1b1d24",
        "#c9a227",
        [
            ("canvas", "#1b1d24"),
            ("toolbar", "#1b1d24"),
            ("toolbarBorder", "#4c3f1b"),
            ("surface", "#27200f"),
            ("surfaceRaised", "#2f2918"),
            ("surfaceOverlay", "#352f1e"),
            ("text", "#f7eed5"),
            ("textMuted", "#918d83"),
            ("border", "#504426"),
            ("input", "#5f522e"),
            ("focus", "#c9a227"),
            ("accent", "#c9a227"),
            ("accentForeground", "#241523"),
            ("secondary", "#443400"),
            ("secondaryForeground", "#f7eed5"),
            ("muted", "#352a0c"),
            ("mutedForeground", "#9d9377"),
            ("placeholder", "#98917c"),
            ("secondaryLabel", "#918d83"),
            ("iconMuted", "#918d83"),
            ("error", "#fb414a"),
            ("errorForeground", "#ff6467"),
            ("errorSurface", "#3f232a"),
            ("warning", "#fe9a00"),
            ("warningForeground", "#ffb900"),
            ("warningSurface", "#3f311e"),
            ("accentSurface", "#4d3b00"),
            ("accentSurfaceForeground", "#f7eed5"),
            ("messageSurface", "#564300"),
            ("messageForeground", "#f7eed5"),
            ("messageAction", "#8fcd80"),
            ("messageActionForeground", "#241523"),
            ("messageActionHover", "#a1e193"),
            ("codeBackground", "#2a2518"),
            ("codeForeground", "#f7eed5"),
            ("sidebar", "#30270d"),
            ("sidebarForeground", "#f7eed5"),
            ("sidebarMutedForeground", "#a0977e"),
            ("sidebarControlSurface", "#3f3519"),
            ("sidebarRowHover", "#3d2f02"),
            ("sidebarRowActive", "#4a3900"),
            ("sidebarRowSelected", "#503e00"),
            ("sidebarBorder", "#544723"),
            ("terminalBackground", "#1b1d24"),
            ("terminalForeground", "#f7eed5"),
            ("terminalCursor", "#c9a227"),
            ("terminalSelection", "#5b4810"),
        ],
    );

    fn bytes(color: Color) -> [i32; 3] {
        let hex = color.hex();
        let channel = |at: usize| i32::from_str_radix(&hex[at..at + 2], 16).expect("hex");
        [channel(1), channel(3), channel(5)]
    }

    #[test]
    fn two_colour_themes_derive_exactly_as_the_web_generator_does() {
        for (appearance, (canvas, accent, expected)) in [("light", PARCHMENT), ("dark", NIGHT)] {
            let theme = EnvironmentTheme::parse(&json!({
                "id": "seeded",
                "name": "Seeded",
                "appearance": appearance,
                "canvas": canvas,
                "accent": accent,
            }))
            .expect("a seeded theme");
            let colors = theme
                .colors(appearance == "dark")
                .expect("its own appearance");
            for (role, hex) in expected {
                let want = bytes(parse_css_color(hex).expect("hex"));
                let got = bytes(colors.role(role).expect("a drawn role"));
                let off = want.iter().zip(got).map(|(a, b)| (a - b).abs()).max();
                assert!(
                    off <= Some(1),
                    "{canvas}+{accent} {role}: web {hex}, here {}",
                    colors.role(role).expect("a drawn role").hex()
                );
            }
        }
        // An oklch seed and a grey accent (whose hue falls back to the canvas's), spot-checked.
        for (canvas, accent, role, hex) in [
            (
                "oklch(0.97 0.02 85)",
                "oklch(0.62 0.13 95)",
                "sidebar",
                "#eee6c9",
            ),
            (
                "oklch(0.97 0.02 85)",
                "oklch(0.62 0.13 95)",
                "messageAction",
                "#509254",
            ),
            (
                "oklch(0.97 0.02 85)",
                "oklch(0.62 0.13 95)",
                "text",
                "#1b1605",
            ),
            ("#f4f4f4", "#777777", "sidebar", "#e8e5dd"),
            ("#f4f4f4", "#777777", "messageAction", "#5f7a59"),
            ("#f4f4f4", "#777777", "border", "#cdcdcd"),
        ] {
            let colors = super::theme_palette(false, Some((canvas, accent)), None);
            let got = bytes(colors.role(role).expect("a drawn role"));
            let want = bytes(parse_css_color(hex).expect("hex"));
            let off = want.iter().zip(got).map(|(a, b)| (a - b).abs()).max();
            assert!(off <= Some(1), "{canvas}+{accent} {role}: web {hex}");
        }
    }

    #[test]
    fn published_themes_build_on_t3_chat_and_drop_what_the_web_drops() {
        let chat = ThemePreset::T3Chat.colors(false);
        let theme = EnvironmentTheme::parse(&json!({
            "id": "accented",
            "name": "Accented",
            "appearance": "light",
            "colors": { "messageAction": "#ff8800" },
            "variants": { "light": { "canvas": "#000000" }, "dark": { "canvas": "#101820" } },
        }))
        .expect("a theme");
        let light = theme.light.expect("its own appearance");
        assert_eq!(
            light.sidebar, chat.sidebar,
            "roles it leaves out are T3 Chat's"
        );
        assert_eq!(
            light.canvas, chat.canvas,
            "a variant repeating its appearance is ignored"
        );
        let dark = theme.dark.expect("its dark variant");
        assert_eq!(Some(dark.canvas), parse_css_color("#101820"));
        assert_eq!(dark.text, ThemePreset::T3Chat.colors(true).text);
        for nothing in [
            json!({ "id": "empty", "name": "Empty", "appearance": "dark" }),
            json!({ "id": "bad", "name": "Bad", "appearance": "dark", "colors": { "nope": "#000", "canvas": "red" } }),
        ] {
            assert_eq!(EnvironmentTheme::parse(&nothing), None, "{nothing}");
        }
    }

    fn theme_file(id: &str) -> serde_json::Value {
        json!({
            "version": 1,
            "id": id,
            "name": "Warm parchment",
            "appearance": "light",
            "canvas": "#fdf6e3",
            "accent": "#b58900",
            "colors": { "messageAction": "oklch(0.55 0.12 95)" },
            "variants": { "dark": { "canvas": "#1b1d24", "text": "#f7eed5" } },
        })
    }

    #[test]
    fn theme_files_parse_as_strictly_as_the_web_imports_them() {
        let theme = EnvironmentTheme::parse_file(&theme_file("parchment")).expect("a theme file");
        assert_eq!(
            (theme.id.as_str(), theme.label.as_str()),
            ("parchment", "Warm parchment")
        );
        let light = theme.light.expect("light");
        assert_eq!(
            bytes(light.sidebar),
            bytes(parse_css_color("#f4e6c9").expect("hex"))
        );
        assert_eq!(
            Some(light.message_action),
            parse_css_color("oklch(0.55 0.12 95)")
        );
        assert_eq!(
            Some(theme.dark.expect("dark").canvas),
            parse_css_color("#1b1d24")
        );

        let named = |name: &str| {
            let mut file = theme_file("x");
            file.as_object_mut().expect("an object").remove("id");
            file["name"] = json!(name);
            EnvironmentTheme::parse_file(&file).map(|theme| theme.id)
        };
        assert_eq!(named("Warm Parchment!").as_deref(), Ok("warm-parchment"));
        assert_eq!(named("  Ünïcode Theme ").as_deref(), Ok("n-code-theme"));
        assert_eq!(named("日本語テーマ").as_deref(), Ok("theme-i0nrna"));
        assert_eq!(named("🙂").as_deref(), Ok("theme-136c4da"));

        let broken = |edit: fn(&mut serde_json::Value)| {
            let mut file = theme_file("broken");
            edit(&mut file);
            EnvironmentTheme::parse_file(&file).is_err()
        };
        assert!(broken(|file| file["version"] = json!(2)));
        assert!(broken(|file| file["id"] = json!("Upper Case")));
        assert!(broken(|file| file["id"] = json!("ember")));
        assert!(broken(|file| file["name"] = json!(" ")));
        assert!(broken(|file| file["name"] = json!("x".repeat(49))));
        assert!(broken(|file| file["appearance"] = json!("sepia")));
        assert!(broken(|file| file["colors"] = json!({})));
        assert!(broken(|file| file["colors"] = json!({ "nope": "#fff" })));
        assert!(broken(|file| file["colors"] = json!({ "canvas": "red" })));
        assert!(broken(|file| file["accent"] = json!("not a colour")));
        assert!(broken(
            |file| file["variants"] = json!({ "light": { "canvas": "#fff" } })
        ));
        assert!(broken(
            |file| file["variants"] = json!({ "sepia": { "canvas": "#fff" } })
        ));
        assert!(broken(
            |file| file["collection"] = json!({ "id": "", "label": "x" })
        ));
        assert!(broken(|file| file["css"] = json!(7)));
        assert!(!broken(
            |file| file["colors"] = json!({ "searchMatchBackground": "#ff0" })
        ));
    }

    #[test]
    fn custom_theme_files_load_read_only_and_refuse_what_is_unsafe() {
        let home = tempfile::tempdir().expect("a scratch home");
        assert!(
            super::load_custom_themes(home.path()).is_empty(),
            "no folder, no themes"
        );
        let folder = home.path().join(super::THEMES_DIR);
        std::fs::create_dir(&folder).expect("the themes folder");
        let write =
            |name: &str, body: &[u8]| std::fs::write(folder.join(name), body).expect("a file");
        write(
            "a-parchment.json",
            theme_file("parchment").to_string().as_bytes(),
        );
        write(
            "b-duplicate.json",
            theme_file("parchment").to_string().as_bytes(),
        );
        write("c-corrupt.json", b"{\"version\": 1, \"name\": ");
        write(
            "d-reserved.json",
            theme_file("t3-chat").to_string().as_bytes(),
        );
        let mut padded = theme_file("oversized").to_string().into_bytes();
        padded.resize(70 * 1024, b' ');
        write("e-oversized.json", &padded);
        write("f-notes.txt", theme_file("notes").to_string().as_bytes());
        write("g-night.json", theme_file("night").to_string().as_bytes());
        std::fs::create_dir(folder.join("h-folder.json")).expect("a folder named like a theme");
        let outside = home.path().join("outside.json");
        std::fs::write(&outside, theme_file("linked").to_string()).expect("a file outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, folder.join("i-linked.json")).expect("a symlink");

        let before: Vec<_> = std::fs::read_dir(&folder).expect("listed").collect();
        let ids: Vec<String> = super::load_custom_themes(home.path())
            .into_iter()
            .map(|theme| theme.id)
            .collect();
        assert_eq!(ids, ["parchment", "night"]);
        let after: Vec<_> = std::fs::read_dir(&folder).expect("listed").collect();
        assert_eq!(before.len(), after.len(), "loading writes nothing");

        let custom = super::load_custom_themes(home.path());
        assert_eq!(
            bytes(resolve("parchment", false, &custom).sidebar),
            bytes(parse_css_color("#f4e6c9").expect("hex")),
            "a loaded theme draws"
        );

        #[cfg(unix)]
        {
            let linked_home = tempfile::tempdir().expect("another home");
            std::os::unix::fs::symlink(&folder, linked_home.path().join(super::THEMES_DIR))
                .expect("a symlinked themes folder");
            assert!(
                super::load_custom_themes(linked_home.path()).is_empty(),
                "a symlinked folder is not read"
            );
        }
    }

    #[test]
    fn a_contrast_boost_keeps_every_theme_readable_and_only_sharpens() {
        for preset in ThemePreset::ALL {
            for dark in [false, true] {
                let stock = resolve(preset.id(), dark, &[]);
                let mut last = stock;
                for boost in [0.25, 0.5, 1.0] {
                    let p = stock.with_contrast(boost);
                    let name = format!(
                        "{} {} at +{boost}",
                        preset.id(),
                        if dark { "dark" } else { "light" }
                    );
                    for (role, ratio, least) in [
                        ("text", contrast(p.foreground, p.background), 7.0),
                        ("muted text", contrast(p.muted, p.background), 4.5),
                        ("secondary label", contrast(p.secondary, p.background), 4.5),
                        (
                            "sidebar text",
                            contrast(p.sidebar_foreground, p.sidebar),
                            7.0,
                        ),
                        ("sidebar muted", contrast(p.sidebar_muted, p.sidebar), 4.5),
                    ] {
                        assert!(ratio >= least, "{name}: {role} at {ratio:.2}:1");
                    }
                    for (role, now, before) in [
                        (
                            "text",
                            (p.foreground, p.background),
                            (last.foreground, last.background),
                        ),
                        (
                            "muted",
                            (p.muted, p.background),
                            (last.muted, last.background),
                        ),
                        (
                            "border",
                            (p.border, p.background),
                            (last.border, last.background),
                        ),
                        (
                            "input",
                            (p.input, p.background),
                            (last.input, last.background),
                        ),
                    ] {
                        let (now, before) = (contrast(now.0, now.1), contrast(before.0, before.1));
                        assert!(
                            now >= before - 0.001,
                            "{name}: {role} {before:.3} → {now:.3}"
                        );
                    }
                    last = p;
                }
                let faded = stock.with_contrast(-0.5);
                assert!(
                    contrast(faded.foreground, faded.background)
                        < contrast(stock.foreground, stock.background)
                );
                assert_eq!(stock.with_contrast(0.0).foreground, stock.foreground);
            }
        }
        let tuning = AppearanceTuning::from_settings(150.0, 18.0, 13.0, f32::NAN);
        assert_eq!(
            (
                tuning.contrast_boost,
                tuning.ui_font_scale,
                tuning.code_font_scale,
                tuning.terminal_font_scale
            ),
            (0.5, 1.125, 1.0, 1.0)
        );
        assert_eq!(
            AppearanceTuning::from_settings(10.0, 99.0, 0.0, 30.0).contrast_boost,
            -0.5
        );
        assert_eq!(
            AppearanceTuning::from_settings(100.0, 16.0, 13.0, 12.0),
            AppearanceTuning::default()
        );
        let body = super::scaled_text_style(super::type_::BODY, 1.25);
        assert_eq!((body.size, body.line_height), (17.5, 26.25));
        let mut palette = super::Palette::light();
        assert_eq!(palette.ui(super::type_::SMALL), super::type_::SMALL);
        palette.tuning = AppearanceTuning::from_settings(100.0, 20.0, 13.0, 12.0);
        assert_eq!(
            palette.ui(super::type_::SMALL).size,
            15.0,
            "20 px over 16 px"
        );
    }

    #[test]
    fn font_families_and_sizes_follow_the_settings_like_the_web_s_font_variables() {
        use rune::tok::Family;
        use t3_client_runtime::settings::FontFamilyPreferences;

        use super::{Palette, type_};

        let stock = Palette::light();
        assert_eq!(
            stock.ui(type_::BODY),
            type_::BODY,
            "stock type is unchanged"
        );
        assert_eq!(stock.ui(type_::MONO), type_::MONO);
        assert_eq!(stock.code(type_::MONO), type_::MONO);
        assert_eq!(stock.composer(type_::BODY), type_::BODY);

        let mut palette = Palette::dark();
        palette.tuning = AppearanceTuning::from_settings(100.0, 18.0, 15.0, 12.0)
            .with_font_families(&FontFamilyPreferences {
                sans: "Inter, system-ui".into(),
                code: "JetBrains Mono".into(),
                composer: String::new(),
                terminal: String::new(),
            });
        let body = palette.ui(type_::BODY);
        assert_eq!(
            (body.size, body.line_height),
            (15.75, 23.625),
            "18 px over 16 px"
        );
        assert_eq!(body.weight, type_::BODY.weight);
        assert_eq!(body.family, Family::Named("Inter, system-ui"));
        assert_eq!(
            palette.ui(type_::MONO).family,
            Family::Named("JetBrains Mono, ui-monospace"),
            "a font-mono label takes the code family, falling back to monospace"
        );
        let code = palette.code(type_::MONO);
        assert_eq!(
            (code.size, code.line_height),
            (12.0 * (15.0 / 13.0), 18.0 * (15.0 / 13.0))
        );
        assert_eq!(
            palette.composer(type_::BODY).family,
            Family::Named("Inter, system-ui"),
            "the prompt follows sans until it names its own"
        );
        assert_eq!(palette.tuning.font_families.terminal, Family::Mono);
        let again = AppearanceTuning::default().with_font_families(&FontFamilyPreferences {
            sans: "Inter, system-ui".into(),
            ..FontFamilyPreferences::default()
        });
        let (Family::Named(first), Family::Named(second)) =
            (palette.tuning.font_families.sans, again.font_families.sans)
        else {
            panic!("both name Inter");
        };
        assert!(std::ptr::eq(first, second), "one list interns once");
        assert_eq!(
            AppearanceTuning::default().with_font_families(&FontFamilyPreferences::default()),
            AppearanceTuning::default()
        );
    }

    #[test]
    fn chat_width_caps_the_column_as_the_web_does() {
        use super::chat_max_width_pt;
        assert_eq!(chat_max_width_pt("comfortable"), 736.0, "46rem");
        assert_eq!(chat_max_width_pt("wide"), 1152.0, "72rem");
        assert_eq!(1600.0_f32.min(chat_max_width_pt("full")), 1600.0, "100%");
        assert_eq!(chat_max_width_pt("bogus"), 736.0);
        assert_eq!(AppearanceTuning::default().chat_max_width_pt, 736.0);
    }

    #[test]
    fn the_appearance_round_trips_through_its_file_and_survives_garbage() {
        let home = tempfile::tempdir().expect("a scratch home");
        let state = home.path().join("state");
        assert_eq!(AppearancePrefs::load(&state), AppearancePrefs::default());
        let prefs = AppearancePrefs {
            mode: AppearanceMode::Dark,
            theme: "grove".to_owned(),
        };
        prefs.save(&state).expect("saved");
        assert_eq!(AppearancePrefs::load(&state), prefs);
        std::fs::write(AppearancePrefs::path(&state), b"{\"mode\": 3").expect("garbage");
        assert_eq!(AppearancePrefs::load(&state), AppearancePrefs::default());
    }
}

/// `createVividThemeColors` (`apps/web/src/themePalette.ts`), the generator behind themes that
/// name only a `canvas` and an `accent`, ported number for number: the web's 0–255 sRGB grid,
/// its OKLab matrices, chroma-only gamut map, contrast solves and rounding, so a two-colour
/// theme lands on the same bytes here as in the browser.
// The web's matrices and channel names, kept as written there so the port reads against it.
#[allow(
    clippy::unreadable_literal,
    clippy::excessive_precision,
    clippy::many_single_char_names
)]
mod vivid {
    use super::{Color, ThemeColors, srgb_decode};

    /// sRGB channels in 0–255 (`ThemeRgbColor`), not always whole.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) struct Rgb {
        pub r: f64,
        pub g: f64,
        pub b: f64,
    }

    /// OKLCH, hue in degrees (`ThemeOklch`).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) struct Lch {
        pub l: f64,
        pub c: f64,
        pub h: f64,
    }

    const fn rgb(r: f64, g: f64, b: f64) -> Rgb {
        Rgb { r, g, b }
    }

    fn hex(value: u32) -> Rgb {
        let channel = |shift: u32| f64::from((value >> shift) & 0xff);
        rgb(channel(16), channel(8), channel(0))
    }

    const LIGHT_FOREGROUND: Rgb = rgb(255.0, 250.0, 255.0);
    const DARK_FOREGROUND: Rgb = rgb(36.0, 21.0, 35.0);
    const WHITE: Rgb = rgb(255.0, 255.0, 255.0);
    const BLACK: Rgb = rgb(0.0, 0.0, 0.0);

    fn mix(base: Rgb, overlay: Rgb, amount: f64) -> Rgb {
        let m = |a: f64, b: f64| a + (b - a) * amount;
        rgb(
            m(base.r, overlay.r),
            m(base.g, overlay.g),
            m(base.b, overlay.b),
        )
    }

    /// `themeRelativeLuminance`, with WCAG 2.0's 0.03928 knee.
    fn luminance(color: Rgb) -> f64 {
        let linear = |channel: f64| {
            let n = channel / 255.0;
            if n <= 0.03928 {
                n / 12.92
            } else {
                ((n + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn to_linear(channel: f64) -> f64 {
        let c = channel / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn from_linear(channel: f64, round: bool) -> f64 {
        let c = if channel <= 0.0031308 {
            channel * 12.92
        } else {
            1.055 * channel.powf(1.0 / 2.4) - 0.055
        };
        let srgb = c.clamp(0.0, 1.0) * 255.0;
        if round { srgb.round() } else { srgb }
    }

    pub(super) fn to_oklch(color: Rgb) -> Lch {
        let (r, g, b) = (to_linear(color.r), to_linear(color.g), to_linear(color.b));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let lightness = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
        let a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
        let bb = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
        Lch {
            l: lightness,
            c: a.hypot(bb),
            h: bb.atan2(a) * 180.0 / std::f64::consts::PI,
        }
    }

    fn to_linear_rgb(Lch { l, c, h }: Lch) -> [f64; 3] {
        let hue = h * std::f64::consts::PI / 180.0;
        let (a, bb) = (c * hue.cos(), c * hue.sin());
        let l_ = (l + 0.3963377774 * a + 0.2158037573 * bb).powi(3);
        let m_ = (l - 0.1055613458 * a - 0.0638541728 * bb).powi(3);
        let s_ = (l - 0.0894841775 * a - 1.291485548 * bb).powi(3);
        [
            4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
            -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
            -0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_,
        ]
    }

    /// `mapThemeOklchToSrgbGamut`: chroma halved toward the sRGB edge, lightness and hue kept.
    fn gamut_map(color: Lch) -> Lch {
        let in_gamut = |c: f64| {
            to_linear_rgb(Lch { c, ..color })
                .iter()
                .all(|channel| (-0.0001..=1.0001).contains(channel))
        };
        if in_gamut(color.c) {
            return color;
        }
        let resolution: f64 = 0.000001;
        let steps = (color.c.max(resolution).log2() - resolution.log2())
            .ceil()
            .max(1.0);
        let (mut low, mut high) = (0.0, color.c);
        let mut step = 0.0;
        while step < steps {
            let mid = f64::midpoint(low, high);
            if in_gamut(mid) {
                low = mid;
            } else {
                high = mid;
            }
            step += 1.0;
        }
        Lch { c: low, ..color }
    }

    /// `themeOklchToRgb`.
    pub(super) fn to_rgb(color: Lch, round: bool) -> Rgb {
        let [r, g, b] = to_linear_rgb(gamut_map(color));
        rgb(
            from_linear(r, round),
            from_linear(g, round),
            from_linear(b, round),
        )
    }

    /// `solveOklchLightness`: the lightness, moved one way only, that reads at `minimum` on
    /// every surface in `against`.
    fn solve_lightness(base: Lch, against: &[Rgb], minimum: f64, lighter: bool) -> Lch {
        let contrast_of = |color: Lch| {
            let ink = to_rgb(color, true);
            against
                .iter()
                .map(|surface| contrast(ink, *surface))
                .fold(f64::INFINITY, f64::min)
        };
        if contrast_of(base) >= minimum {
            return base;
        }
        let (mut low, mut high) = if lighter {
            (base.l, 1.0)
        } else {
            (0.0, base.l)
        };
        for _ in 0..18 {
            let mid = f64::midpoint(low, high);
            if (contrast_of(Lch { l: mid, ..base }) >= minimum) == lighter {
                high = mid;
            } else {
                low = mid;
            }
        }
        Lch {
            l: if lighter { high } else { low },
            ..base
        }
    }

    /// `readableThemeForeground`.
    fn readable_foreground(background: Rgb) -> Rgb {
        let light = contrast(background, LIGHT_FOREGROUND);
        let dark = contrast(background, DARK_FOREGROUND);
        if light.max(dark) >= 4.5 {
            return if light >= dark {
                LIGHT_FOREGROUND
            } else {
                DARK_FOREGROUND
            };
        }
        if contrast(background, WHITE) >= contrast(background, BLACK) {
            WHITE
        } else {
            BLACK
        }
    }

    /// `readableThemeText`: `foreground` softened toward `background` as far as `minimum`
    /// allows.
    fn readable_text(background: Rgb, foreground: Rgb, amount: f64, minimum: f64) -> Rgb {
        let softened = mix(foreground, background, amount);
        if contrast(softened, background) >= minimum {
            return softened;
        }
        let mut readable = foreground;
        let (mut lower, mut upper) = (0.0, amount);
        for _ in 0..12 {
            let at = f64::midpoint(lower, upper);
            let candidate = mix(foreground, background, at);
            if contrast(candidate, background) >= minimum {
                readable = candidate;
                lower = at;
            } else {
                upper = at;
            }
        }
        readable
    }

    /// `standardMutedThemeText`: the stock muted text's contrast on this background.
    fn muted_text(background: Rgb, foreground: Rgb) -> Rgb {
        let target = if luminance(background) < 0.179 {
            5.082
        } else {
            4.705
        };
        readable_text(background, foreground, 1.0, target)
    }

    fn paint(color: Rgb) -> Color {
        #[allow(clippy::cast_possible_truncation)] // reason: a 0–1 channel fits an f32.
        let channel = |value: f64| srgb_decode((value / 255.0) as f32);
        Color {
            r: channel(color.r),
            g: channel(color.g),
            b: channel(color.b),
            a: 1.0,
        }
    }

    /// `themeOklchToThemeColor`, as the browser then paints it.
    fn paint_lch(color: Lch) -> Color {
        paint(to_rgb(color, false))
    }

    /// The palette for a `canvas` and an `accent`, in an appearance that only picks the seeds'
    /// fallbacks (`createVividThemeColors`); the canvas's own luminance picks light or dark.
    #[allow(clippy::too_many_lines)] // reason: one role per line, as `createVividThemeColors` lists them.
    pub(super) fn derive(
        dark_appearance: bool,
        canvas: Option<Rgb>,
        accent: Option<Rgb>,
    ) -> ThemeColors {
        let canvas_rgb = canvas.unwrap_or(if dark_appearance {
            rgb(24.0, 15.0, 27.0)
        } else {
            rgb(250.0, 245.0, 250.0)
        });
        let accent_rgb = accent.unwrap_or(rgb(168.0, 67.0, 112.0));
        let (canvas, accent) = (to_oklch(canvas_rgb), to_oklch(accent_rgb));
        // At luminance 0.179, black and white text have equal contrast.
        let dark = luminance(canvas_rgb) < 0.179;
        let pick = |dark_value: f64, light_value: f64| {
            if dark { dark_value } else { light_value }
        };
        let hue = if accent.c < 0.02 { canvas.h } else { accent.h };
        let tint = (accent.c * 0.22).clamp(0.008, 0.045);
        let step = pick(1.0, -1.0);
        let at = |delta: f64, chroma: f64| Lch {
            l: (canvas.l + step * delta).clamp(0.05, 0.98),
            c: chroma,
            h: hue,
        };
        let text_base = Lch {
            l: pick(0.95, 0.2),
            c: (accent.c * 0.25).min(0.035),
            h: hue,
        };
        let text = to_rgb(solve_lightness(text_base, &[canvas_rgb], 7.0, dark), true);
        let text_muted = muted_text(canvas_rgb, text);
        let action = Lch {
            l: (accent.l + pick(0.06, -0.02)).clamp(0.35, 0.85),
            c: (accent.c * 0.9).max(0.06),
            h: (hue + 50.0) % 360.0,
        };
        let action_rgb = to_rgb(action, true);
        let sidebar = at(0.045, tint * 1.4);
        let surface_raised = at(0.05, tint);
        let secondary = at(pick(0.1, 0.06), (accent.c * 0.5).min(0.09));
        let muted = at(pick(0.06, 0.04), (accent.c * 0.35).min(0.06));
        let accent_surface = at(pick(0.13, 0.08), (accent.c * 0.55).min(0.11));
        let message = at(pick(0.16, 0.1), (accent.c * 0.6).min(0.13));
        let on = |surface: Lch| {
            paint_lch(solve_lightness(
                text_base,
                &[to_rgb(surface, true)],
                4.6,
                dark,
            ))
        };
        // `standardStatusColors`: T3 Code's status colours, their surfaces tinted into the canvas
        // and their ink solved to read on those surfaces.
        let status = |standard: u32, ink: u32| {
            let surface = mix(canvas_rgb, hex(standard), pick(0.16, 0.08));
            let ink = solve_lightness(to_oklch(hex(ink)), &[surface], 4.6, dark);
            (paint(hex(standard)), paint_lch(ink), paint(surface))
        };
        let (error, error_foreground, error_surface) = status(
            pick_hex(dark, 0xfb414a, 0xfb2c36),
            pick_hex(dark, 0xff6467, 0xc10007),
        );
        let (warning, warning_foreground, warning_surface) =
            status(0xfe9a00, pick_hex(dark, 0xffb900, 0xbb4d00));
        ThemeColors {
            canvas: paint(canvas_rgb),
            toolbar: paint(canvas_rgb),
            toolbar_border: paint_lch(at(pick(0.14, 0.1), (accent.c * 0.4).min(0.08))),
            surface: paint_lch(at(0.015, tint)),
            surface_raised: paint_lch(surface_raised),
            surface_overlay: paint_lch(at(0.075, tint)),
            text: paint(text),
            text_muted: paint(text_muted),
            border: paint_lch(at(pick(0.16, 0.12), (accent.c * 0.35).min(0.07))),
            input: paint_lch(at(pick(0.21, 0.16), (accent.c * 0.4).min(0.08))),
            focus: paint(accent_rgb),
            accent: paint(accent_rgb),
            accent_foreground: paint(readable_foreground(accent_rgb)),
            secondary: paint_lch(secondary),
            secondary_foreground: on(secondary),
            muted: paint_lch(muted),
            muted_foreground: paint(readable_text(to_rgb(muted, true), text, 1.0, 4.6)),
            placeholder: paint(readable_text(to_rgb(surface_raised, true), text, 1.0, 4.6)),
            secondary_label: paint(text_muted),
            icon_muted: paint(text_muted),
            error,
            error_foreground,
            error_surface,
            warning,
            warning_foreground,
            warning_surface,
            accent_surface: paint_lch(accent_surface),
            accent_surface_foreground: on(accent_surface),
            message_surface: paint_lch(message),
            message_foreground: on(message),
            message_action: paint(action_rgb),
            message_action_foreground: paint(readable_foreground(action_rgb)),
            message_action_hover: paint_lch(Lch {
                l: action.l + pick(0.06, -0.06),
                ..action
            }),
            code_background: paint_lch(at(0.035, tint * 0.8)),
            code_foreground: paint(text),
            sidebar: paint_lch(sidebar),
            sidebar_foreground: on(sidebar),
            sidebar_muted_foreground: paint(muted_text(to_rgb(sidebar, true), text)),
            sidebar_control_surface: paint_lch(at(pick(0.1, 0.07), tint * 1.5)),
            sidebar_row_hover: paint_lch(at(pick(0.08, 0.06), (accent.c * 0.45).min(0.08))),
            sidebar_row_active: paint_lch(at(pick(0.12, 0.09), (accent.c * 0.55).min(0.1))),
            sidebar_row_selected: paint_lch(at(pick(0.14, 0.1), (accent.c * 0.6).min(0.11))),
            sidebar_border: paint_lch(at(pick(0.17, 0.12), (accent.c * 0.4).min(0.08))),
            terminal_background: paint(canvas_rgb),
            terminal_foreground: paint(text),
            terminal_cursor: paint(accent_rgb),
            terminal_selection: paint_lch(at(pick(0.18, 0.12), (accent.c * 0.55).min(0.12))),
        }
    }

    const fn pick_hex(dark: bool, dark_hex: u32, light_hex: u32) -> u32 {
        if dark { dark_hex } else { light_hex }
    }
}

// Generated from `packages/shared/src/themePalettes.ts` (`BUILT_IN_THEMES`); keep 1:1 with it.
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
mod builtins {
    use super::{ThemeColors, oklch};

    /// `T3 Chat`, light.
    pub(super) fn t3_chat_light() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.982446, 0.010114, 325.653),
            toolbar: oklch(0.982446, 0.010114, 325.653),
            toolbar_border: oklch(0.856784, 0.082879, 328.911),
            surface: oklch(0.971835, 0.012884, 321.894),
            surface_raised: oklch(0.988235, 0.005049, 325.615),
            surface_overlay: oklch(1.0, 0.0, 0.0),
            text: oklch(0.325698, 0.116116, 325.037),
            text_muted: oklch(0.494754, 0.190937, 354.544),
            border: oklch(0.923531, 0.021247, 328.096),
            input: oklch(0.851713, 0.055822, 336.6),
            focus: oklch(0.591646, 0.217985, 0.584),
            accent: oklch(0.591646, 0.217985, 0.584),
            accent_foreground: oklch(1.0, 0.0, 0.0),
            secondary: oklch(0.869588, 0.06751, 334.899),
            secondary_foreground: oklch(0.444777, 0.134061, 324.799),
            muted: oklch(0.802407, 0.090963, 345.892),
            muted_foreground: oklch(0.428932, 0.163929, 354.332),
            placeholder: oklch(0.549927, 0.090215, 323.149),
            secondary_label: oklch(0.494754, 0.190937, 354.544),
            icon_muted: oklch(0.494754, 0.190937, 354.544),
            error: oklch(0.627117, 0.248974, 7.734),
            error_foreground: oklch(0.458704, 0.169677, 3.815),
            error_surface: oklch(0.942787, 0.032076, 344.963),
            warning: oklch(0.76859, 0.164659, 70.08),
            warning_foreground: oklch(0.54612, 0.143036, 48.949),
            warning_surface: oklch(0.962901, 0.015297, 48.56),
            accent_surface: oklch(0.939552, 0.024286, 321.664),
            accent_surface_foreground: oklch(0.396296, 0.025134, 285.196),
            message_surface: oklch(0.926746, 0.037898, 332.6),
            message_foreground: oklch(0.354591, 0.093575, 307.568),
            message_action: oklch(0.591646, 0.217985, 0.584),
            message_action_foreground: oklch(1.0, 0.0, 0.0),
            message_action_hover: oklch(0.539042, 0.197866, 0.305),
            code_background: oklch(0.953855, 0.019695, 315.668),
            code_foreground: oklch(0.445128, 0.13005, 307.026),
            sidebar: oklch(0.928886, 0.031178, 322.592),
            sidebar_foreground: oklch(0.396296, 0.025134, 285.196),
            sidebar_muted_foreground: oklch(0.494754, 0.190937, 354.544),
            sidebar_control_surface: oklch(0.978851, 0.001321, 106.424),
            sidebar_row_hover: oklch(0.978851, 0.001321, 106.424),
            sidebar_row_active: oklch(0.978851, 0.001321, 106.424),
            sidebar_row_selected: oklch(0.978851, 0.001321, 106.424),
            sidebar_border: oklch(0.938313, 0.002552, 48.717),
            terminal_background: oklch(0.982446, 0.010114, 325.653),
            terminal_foreground: oklch(0.325698, 0.116116, 325.037),
            terminal_cursor: oklch(0.591646, 0.217985, 0.584),
            terminal_selection: oklch(0.869588, 0.06751, 334.899),
        }
    }

    /// `T3 Chat`, dark.
    pub(super) fn t3_chat_dark() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.22813, 0.020366, 307.469),
            toolbar: oklch(0.22813, 0.020366, 307.469),
            toolbar_border: oklch(0.266943, 0.015262, 302.425),
            surface: oklch(0.267101, 0.02016, 311.799),
            surface_raised: oklch(0.279864, 0.021572, 309.532),
            surface_overlay: oklch(0.154761, 0.01316, 338.901),
            text: oklch(0.980735, 0.004092, 301.426),
            text_muted: oklch(0.880303, 0.03077, 342.696),
            border: oklch(0.266943, 0.015262, 302.425),
            input: oklch(0.266817, 0.02897, 344.461),
            focus: oklch(0.591646, 0.217985, 0.584),
            accent: oklch(0.460685, 0.185347, 4.099),
            accent_foreground: oklch(0.901233, 0.057189, 343.694),
            secondary: oklch(0.313674, 0.030572, 310.061),
            secondary_foreground: oklch(0.848252, 0.038248, 307.961),
            muted: oklch(0.360924, 0.021469, 316.83),
            muted_foreground: oklch(0.880303, 0.03077, 342.696),
            placeholder: oklch(0.657087, 0.028226, 307.985),
            secondary_label: oklch(0.880303, 0.03077, 342.696),
            icon_muted: oklch(0.848252, 0.038248, 307.961),
            error: oklch(0.458704, 0.169677, 3.815),
            error_foreground: oklch(0.901233, 0.057189, 343.694),
            error_surface: oklch(0.259022, 0.04799, 340.062),
            warning: oklch(0.76859, 0.164659, 70.08),
            warning_foreground: oklch(0.836861, 0.164422, 84.429),
            warning_surface: oklch(0.321706, 0.036256, 60.806),
            accent_surface: oklch(0.364912, 0.050794, 308.491),
            accent_surface_foreground: oklch(0.964695, 0.009139, 341.803),
            message_surface: oklch(0.273791, 0.025541, 309.079),
            message_foreground: oklch(0.949872, 0.021269, 306.838),
            message_action: oklch(0.460685, 0.185347, 4.099),
            message_action_foreground: oklch(0.901233, 0.057189, 343.694),
            message_action_hover: oklch(0.458754, 0.184639, 3.857),
            code_background: oklch(0.22813, 0.020366, 307.469),
            code_foreground: oklch(0.848703, 0.064239, 306.645),
            sidebar: oklch(0.185778, 0.019368, 322.159),
            sidebar_foreground: oklch(0.967434, 0.001326, 286.375),
            sidebar_muted_foreground: oklch(0.880303, 0.03077, 342.696),
            sidebar_control_surface: oklch(0.23366, 0.026081, 338.196),
            sidebar_row_hover: oklch(0.23366, 0.026081, 338.196),
            sidebar_row_active: oklch(0.23366, 0.026081, 338.196),
            sidebar_row_selected: oklch(0.23366, 0.026081, 338.196),
            sidebar_border: oklch(0.269132, 0.030766, 351.067),
            terminal_background: oklch(0.22813, 0.020366, 307.469),
            terminal_foreground: oklch(0.980735, 0.004092, 301.426),
            terminal_cursor: oklch(0.591646, 0.217985, 0.584),
            terminal_selection: oklch(0.313674, 0.030572, 310.061),
        }
    }

    /// `Grove`, light.
    pub(super) fn grove_light() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.972369, 0.005497, 157.15),
            toolbar: oklch(0.972369, 0.005497, 157.15),
            toolbar_border: oklch(0.909438, 0.021521, 164.612),
            surface: oklch(0.972369, 0.005497, 157.15),
            surface_raised: oklch(0.949276, 0.004496, 159.002),
            surface_overlay: oklch(0.932695, 0.003778, 160.944),
            text: oklch(0.222003, 0.03479, 328.979),
            text_muted: oklch(0.540472, 0.014944, 326.176),
            border: oklch(0.864831, 0.01312, 167.255),
            input: oklch(0.829746, 0.016084, 168.234),
            focus: oklch(0.523295, 0.112292, 158.089),
            accent: oklch(0.523295, 0.112292, 158.089),
            accent_foreground: oklch(0.990339, 0.008411, 325.64),
            secondary: oklch(0.936464, 0.014601, 163.554),
            secondary_foreground: oklch(0.222003, 0.03479, 328.979),
            muted: oklch(0.945455, 0.012308, 162.879),
            muted_foreground: oklch(0.527266, 0.012309, 320.683),
            placeholder: oklch(0.529681, 0.01551, 326.299),
            secondary_label: oklch(0.540472, 0.014944, 326.176),
            icon_muted: oklch(0.540472, 0.014944, 326.176),
            error: oklch(0.637823, 0.237287, 25.436),
            error_foreground: oklch(0.509494, 0.208583, 28.513),
            error_surface: oklch(0.936968, 0.014243, 26.295),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.545036, 0.155019, 45.359),
            warning_surface: oklch(0.953175, 0.02009, 93.379),
            accent_surface: oklch(0.909438, 0.021521, 164.612),
            accent_surface_foreground: oklch(0.222003, 0.03479, 328.979),
            message_surface: oklch(0.891377, 0.026164, 164.929),
            message_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action: oklch(0.535028, 0.106403, 77.549),
            message_action_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action_hover: oklch(0.488753, 0.096536, 77.829),
            code_background: oklch(0.955888, 0.004783, 158.391),
            code_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar: oklch(0.936464, 0.014601, 163.554),
            sidebar_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar_muted_foreground: oklch(0.515606, 0.011938, 318.897),
            sidebar_control_surface: oklch(0.88585, 0.011734, 166.331),
            sidebar_row_hover: oklch(0.886676, 0.027374, 164.983),
            sidebar_row_active: oklch(0.85335, 0.03597, 165.158),
            sidebar_row_selected: oklch(0.836654, 0.040284, 165.149),
            sidebar_border: oklch(0.860274, 0.010287, 168.339),
            terminal_background: oklch(0.972369, 0.005497, 157.15),
            terminal_foreground: oklch(0.222003, 0.03479, 328.979),
            terminal_cursor: oklch(0.523295, 0.112292, 158.089),
            terminal_selection: oklch(0.891377, 0.026164, 164.929),
        }
    }

    /// `Grove`, dark.
    pub(super) fn grove_dark() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.260865, 0.02152, 162.75),
            toolbar: oklch(0.260865, 0.02152, 162.75),
            toolbar_border: oklch(0.464636, 0.066083, 158.72),
            surface: oklch(0.260865, 0.02152, 162.75),
            surface_raised: oklch(0.363192, 0.016572, 165.32),
            surface_overlay: oklch(0.411828, 0.014378, 166.627),
            text: oklch(0.990339, 0.008411, 325.64),
            text_muted: oklch(0.666747, 0.004239, 187.292),
            border: oklch(0.457475, 0.044046, 160.971),
            input: oklch(0.519849, 0.049896, 160.863),
            focus: oklch(0.796228, 0.133058, 157.319),
            accent: oklch(0.796228, 0.133058, 157.319),
            accent_foreground: oklch(0.222003, 0.03479, 328.979),
            secondary: oklch(0.380487, 0.048313, 159.608),
            secondary_foreground: oklch(0.990339, 0.008411, 325.64),
            muted: oklch(0.339728, 0.039456, 160.274),
            muted_foreground: oklch(0.715427, 0.010896, 171.428),
            placeholder: oklch(0.739243, 0.002222, 223.225),
            secondary_label: oklch(0.666747, 0.004239, 187.292),
            icon_muted: oklch(0.666747, 0.004239, 187.292),
            error: oklch(0.655108, 0.221148, 23.473),
            error_foreground: oklch(0.704237, 0.187511, 22.228),
            error_surface: oklch(0.312773, 0.02923, 32.121),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.829017, 0.171221, 81.038),
            warning_surface: oklch(0.345524, 0.046882, 99.736),
            accent_surface: oklch(0.437021, 0.060312, 158.962),
            accent_surface_foreground: oklch(0.990339, 0.008411, 325.64),
            message_surface: oklch(0.470111, 0.067221, 158.676),
            message_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action: oklch(0.791603, 0.129713, 83.299),
            message_action_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action_hover: oklch(0.815227, 0.117902, 84.21),
            code_background: oklch(0.312979, 0.018942, 164.082),
            code_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar: oklch(0.309925, 0.032827, 160.944),
            sidebar_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar_muted_foreground: oklch(0.711387, 0.007643, 175.89),
            sidebar_control_surface: oklch(0.432727, 0.024549, 163.654),
            sidebar_row_hover: oklch(0.374959, 0.047124, 159.686),
            sidebar_row_active: oklch(0.41688, 0.056069, 159.165),
            sidebar_row_selected: oklch(0.437466, 0.060406, 158.958),
            sidebar_border: oklch(0.569253, 0.015933, 167.062),
            terminal_background: oklch(0.260865, 0.02152, 162.75),
            terminal_foreground: oklch(0.990339, 0.008411, 325.64),
            terminal_cursor: oklch(0.796228, 0.133058, 157.319),
            terminal_selection: oklch(0.464636, 0.066083, 158.72),
        }
    }

    /// `Ocean`, light.
    pub(super) fn ocean_light() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.974199, 0.002856, 241.597),
            toolbar: oklch(0.974199, 0.002856, 241.597),
            toolbar_border: oklch(0.91295, 0.018827, 241.836),
            surface: oklch(0.974199, 0.002856, 241.597),
            surface_raised: oklch(0.951058, 0.002962, 258.339),
            surface_overlay: oklch(0.934442, 0.003181, 269.1),
            text: oklch(0.222003, 0.03479, 328.979),
            text_muted: oklch(0.541555, 0.017468, 323.531),
            border: oklch(0.867646, 0.013482, 252.362),
            input: oklch(0.832939, 0.017389, 252.598),
            focus: oklch(0.536684, 0.120219, 247.01),
            accent: oklch(0.536684, 0.120219, 247.01),
            accent_foreground: oklch(0.990339, 0.008411, 325.64),
            secondary: oklch(0.939254, 0.01193, 241.729),
            secondary_foreground: oklch(0.222003, 0.03479, 328.979),
            muted: oklch(0.948004, 0.009649, 241.695),
            muted_foreground: oklch(0.528741, 0.01828, 313.823),
            placeholder: oklch(0.530733, 0.01795, 323.79),
            secondary_label: oklch(0.541555, 0.017468, 323.531),
            icon_muted: oklch(0.541555, 0.017468, 323.531),
            error: oklch(0.637823, 0.237287, 25.436),
            error_foreground: oklch(0.509494, 0.208583, 28.513),
            error_surface: oklch(0.938747, 0.016377, 7.186),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.546927, 0.155556, 45.359),
            warning_surface: oklch(0.954846, 0.016009, 81.731),
            accent_surface: oklch(0.91295, 0.018827, 241.836),
            accent_surface_foreground: oklch(0.222003, 0.03479, 328.979),
            message_surface: oklch(0.895373, 0.023469, 241.913),
            message_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action: oklch(0.493961, 0.08175, 201.584),
            message_action_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action_hover: oklch(0.45151, 0.074407, 201.516),
            code_background: oklch(0.957684, 0.002906, 253.68),
            code_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar: oklch(0.939254, 0.01193, 241.729),
            sidebar_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar_muted_foreground: oklch(0.517366, 0.018944, 311.433),
            sidebar_control_surface: oklch(0.888479, 0.011475, 251.638),
            sidebar_row_hover: oklch(0.890798, 0.024681, 241.933),
            sidebar_row_active: oklch(0.858363, 0.033325, 242.089),
            sidebar_row_selected: oklch(0.842113, 0.037689, 242.174),
            sidebar_border: oklch(0.862823, 0.011384, 256.926),
            terminal_background: oklch(0.974199, 0.002856, 241.597),
            terminal_foreground: oklch(0.222003, 0.03479, 328.979),
            terminal_cursor: oklch(0.536684, 0.120219, 247.01),
            terminal_selection: oklch(0.895373, 0.023469, 241.913),
        }
    }

    /// `Ocean`, dark.
    pub(super) fn ocean_dark() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.242641, 0.024125, 250.573),
            toolbar: oklch(0.242641, 0.024125, 250.573),
            toolbar_border: oklch(0.439946, 0.0561, 243.479),
            surface: oklch(0.242641, 0.024125, 250.573),
            surface_raised: oklch(0.348439, 0.019942, 253.696),
            surface_overlay: oklch(0.398517, 0.018232, 255.72),
            text: oklch(0.990339, 0.008411, 325.64),
            text_muted: oklch(0.652227, 0.01149, 273.31),
            border: oklch(0.438653, 0.039496, 245.44),
            input: oklch(0.500905, 0.043574, 244.781),
            focus: oklch(0.758933, 0.105833, 241.548),
            accent: oklch(0.758933, 0.105833, 241.548),
            accent_foreground: oklch(0.222003, 0.03479, 328.979),
            secondary: oklch(0.358725, 0.043145, 244.911),
            secondary_foreground: oklch(0.990339, 0.008411, 325.64),
            muted: oklch(0.319287, 0.036766, 246.065),
            muted_foreground: oklch(0.691936, 0.016294, 261.588),
            placeholder: oklch(0.721641, 0.010192, 281.271),
            secondary_label: oklch(0.652227, 0.01149, 273.31),
            icon_muted: oklch(0.652227, 0.01149, 273.31),
            error: oklch(0.655108, 0.221148, 23.473),
            error_foreground: oklch(0.702184, 0.189226, 22.228),
            error_surface: oklch(0.298933, 0.036443, 350.094),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.829017, 0.171221, 81.038),
            warning_surface: oklch(0.329449, 0.028712, 84.495),
            accent_surface: oklch(0.413315, 0.051874, 243.855),
            accent_surface_foreground: oklch(0.990339, 0.008411, 325.64),
            message_surface: oklch(0.445224, 0.056936, 243.413),
            message_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action: oklch(0.793363, 0.105022, 199.893),
            message_action_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action_hover: oklch(0.815308, 0.096174, 199.862),
            code_background: oklch(0.29661, 0.021883, 251.968),
            code_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar: oklch(0.290387, 0.032043, 247.274),
            sidebar_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar_muted_foreground: oklch(0.69099, 0.01395, 266.424),
            sidebar_control_surface: oklch(0.417822, 0.02535, 250.162),
            sidebar_row_hover: oklch(0.353381, 0.042285, 245.043),
            sidebar_row_active: oklch(0.393878, 0.048778, 244.179),
            sidebar_row_selected: oklch(0.413744, 0.051943, 243.848),
            sidebar_border: oklch(0.55859, 0.019001, 256.223),
            terminal_background: oklch(0.242641, 0.024125, 250.573),
            terminal_foreground: oklch(0.990339, 0.008411, 325.64),
            terminal_cursor: oklch(0.758933, 0.105833, 241.548),
            terminal_selection: oklch(0.439946, 0.0561, 243.479),
        }
    }

    /// `Ember`, light.
    pub(super) fn ember_light() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.976527, 0.002685, 60.725),
            toolbar: oklch(0.976527, 0.002685, 60.725),
            toolbar_border: oklch(0.916502, 0.01832, 49.597),
            surface: oklch(0.976527, 0.002685, 60.725),
            surface_raised: oklch(0.953321, 0.002701, 42.266),
            surface_overlay: oklch(0.936659, 0.002879, 29.96),
            text: oklch(0.222003, 0.03479, 328.979),
            text_muted: oklch(0.543023, 0.017316, 331.964),
            border: oklch(0.870631, 0.013204, 39.431),
            input: oklch(0.836213, 0.017153, 38.661),
            focus: oklch(0.552831, 0.129438, 44.656),
            accent: oklch(0.552831, 0.129438, 44.656),
            accent_foreground: oklch(0.990339, 0.008411, 325.64),
            secondary: oklch(0.942267, 0.01151, 50.785),
            secondary_foreground: oklch(0.222003, 0.03479, 328.979),
            muted: oklch(0.950842, 0.009273, 51.528),
            muted_foreground: oklch(0.530413, 0.018453, 341.181),
            placeholder: oklch(0.532339, 0.017796, 331.748),
            secondary_label: oklch(0.543023, 0.017316, 331.964),
            icon_muted: oklch(0.543023, 0.017316, 331.964),
            error: oklch(0.637823, 0.237287, 25.436),
            error_foreground: oklch(0.509494, 0.208583, 28.513),
            error_surface: oklch(0.941094, 0.019938, 19.375),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.549154, 0.156188, 45.359),
            warning_surface: oklch(0.957148, 0.020843, 76.702),
            accent_surface: oklch(0.916502, 0.01832, 49.597),
            accent_surface_foreground: oklch(0.222003, 0.03479, 328.979),
            message_surface: oklch(0.899296, 0.022939, 49.163),
            message_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action: oklch(0.516323, 0.161628, 24.82),
            message_action_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action_hover: oklch(0.471223, 0.145843, 24.688),
            code_background: oklch(0.959965, 0.002668, 47.512),
            code_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar: oklch(0.942267, 0.01151, 50.785),
            sidebar_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar_muted_foreground: oklch(0.519146, 0.019214, 343.427),
            sidebar_control_surface: oklch(0.891332, 0.011179, 40.596),
            sidebar_row_hover: oklch(0.894819, 0.024151, 49.073),
            sidebar_row_active: oklch(0.863104, 0.032855, 48.586),
            sidebar_row_selected: oklch(0.84723, 0.037292, 48.403),
            sidebar_border: oklch(0.865593, 0.011154, 35.246),
            terminal_background: oklch(0.976527, 0.002685, 60.725),
            terminal_foreground: oklch(0.222003, 0.03479, 328.979),
            terminal_cursor: oklch(0.552831, 0.129438, 44.656),
            terminal_selection: oklch(0.899296, 0.022939, 49.163),
        }
    }

    /// `Ember`, dark.
    pub(super) fn ember_dark() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.245899, 0.019144, 42.044),
            toolbar: oklch(0.245899, 0.019144, 42.044),
            toolbar_border: oklch(0.442681, 0.0608, 50.795),
            surface: oklch(0.245899, 0.019144, 42.044),
            surface_raised: oklch(0.351262, 0.01565, 37.592),
            surface_overlay: oklch(0.401111, 0.014308, 34.896),
            text: oklch(0.990339, 0.008411, 325.64),
            text_muted: oklch(0.654017, 0.009505, 13.287),
            border: oklch(0.44099, 0.040202, 48.807),
            input: oklch(0.503003, 0.045721, 49.44),
            focus: oklch(0.762174, 0.124117, 52.082),
            accent: oklch(0.762174, 0.124117, 52.082),
            accent_foreground: oklch(0.222003, 0.03479, 328.979),
            secondary: oklch(0.361499, 0.044052, 49.515),
            secondary_foreground: oklch(0.990339, 0.008411, 325.64),
            muted: oklch(0.322144, 0.03574, 48.309),
            muted_foreground: oklch(0.692479, 0.015227, 30.963),
            placeholder: oklch(0.723533, 0.008741, 4.515),
            secondary_label: oklch(0.654017, 0.009505, 13.287),
            icon_muted: oklch(0.654017, 0.009505, 13.287),
            error: oklch(0.655108, 0.221148, 23.473),
            error_foreground: oklch(0.702184, 0.189226, 22.228),
            error_surface: oklch(0.310955, 0.059624, 24.334),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.829017, 0.171221, 81.038),
            warning_surface: oklch(0.339137, 0.055638, 66.911),
            accent_surface: oklch(0.416048, 0.055354, 50.484),
            accent_surface_foreground: oklch(0.990339, 0.008411, 325.64),
            message_surface: oklch(0.447961, 0.061874, 50.849),
            message_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action: oklch(0.747955, 0.135578, 29.432),
            message_action_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action_hover: oklch(0.775116, 0.117953, 29.014),
            code_background: oklch(0.299662, 0.017229, 39.973),
            code_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar: oklch(0.293349, 0.029554, 46.882),
            sidebar_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar_muted_foreground: oklch(0.691874, 0.012538, 24.638),
            sidebar_control_surface: oklch(0.420227, 0.022893, 43.226),
            sidebar_row_hover: oklch(0.356163, 0.042933, 49.385),
            sidebar_row_active: oklch(0.396617, 0.051353, 50.201),
            sidebar_row_selected: oklch(0.416477, 0.055442, 50.489),
            sidebar_border: oklch(0.560372, 0.016998, 36.179),
            terminal_background: oklch(0.245899, 0.019144, 42.044),
            terminal_foreground: oklch(0.990339, 0.008411, 325.64),
            terminal_cursor: oklch(0.762174, 0.124117, 52.082),
            terminal_selection: oklch(0.442681, 0.0608, 50.795),
        }
    }

    /// `Iris`, light.
    pub(super) fn iris_light() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.976531, 0.003855, 303.226),
            toolbar: oklch(0.976531, 0.003855, 303.226),
            toolbar_border: oklch(0.914882, 0.022965, 299.986),
            surface: oklch(0.976531, 0.003855, 303.226),
            surface_raised: oklch(0.953326, 0.004536, 307.676),
            surface_overlay: oklch(0.936665, 0.005041, 310.132),
            text: oklch(0.222003, 0.03479, 328.979),
            text_muted: oklch(0.543042, 0.018894, 325.652),
            border: oklch(0.869608, 0.018226, 303.859),
            input: oklch(0.834773, 0.023405, 303.676),
            focus: oklch(0.525348, 0.15373, 294.176),
            accent: oklch(0.525348, 0.15373, 294.176),
            accent_foreground: oklch(0.990339, 0.008411, 325.64),
            secondary: oklch(0.941387, 0.014687, 300.474),
            secondary_foreground: oklch(0.222003, 0.03479, 328.979),
            muted: oklch(0.950194, 0.011956, 300.733),
            muted_foreground: oklch(0.529955, 0.022319, 321.556),
            placeholder: oklch(0.532177, 0.019333, 325.784),
            secondary_label: oklch(0.543042, 0.018894, 325.652),
            icon_muted: oklch(0.543042, 0.018894, 325.652),
            error: oklch(0.637823, 0.237287, 25.436),
            error_foreground: oklch(0.509494, 0.208583, 28.513),
            error_surface: oklch(0.941043, 0.019582, 4.235),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.549154, 0.156188, 45.359),
            warning_surface: oklch(0.957054, 0.016197, 69.932),
            accent_surface: oklch(0.914882, 0.022965, 299.986),
            accent_surface_foreground: oklch(0.222003, 0.03479, 328.979),
            message_surface: oklch(0.897143, 0.028558, 299.758),
            message_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action: oklch(0.516084, 0.185229, 340.776),
            message_action_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action_hover: oklch(0.471003, 0.16748, 340.687),
            code_background: oklch(0.95997, 0.004338, 306.542),
            code_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar: oklch(0.941387, 0.014687, 300.474),
            sidebar_foreground: oklch(0.222003, 0.03479, 328.979),
            sidebar_muted_foreground: oklch(0.518417, 0.023683, 320.681),
            sidebar_control_surface: oklch(0.890512, 0.0155, 303.803),
            sidebar_row_hover: oklch(0.892522, 0.030022, 299.704),
            sidebar_row_active: oklch(0.85971, 0.040501, 299.36),
            sidebar_row_selected: oklch(0.843236, 0.045818, 299.198),
            sidebar_border: oklch(0.864805, 0.015938, 305.371),
            terminal_background: oklch(0.976531, 0.003855, 303.226),
            terminal_foreground: oklch(0.222003, 0.03479, 328.979),
            terminal_cursor: oklch(0.525348, 0.15373, 294.176),
            terminal_selection: oklch(0.897143, 0.028558, 299.758),
        }
    }

    /// `Iris`, dark.
    pub(super) fn iris_dark() -> ThemeColors {
        ThemeColors {
            canvas: oklch(0.225975, 0.031062, 293.741),
            toolbar: oklch(0.225975, 0.031062, 293.741),
            toolbar_border: oklch(0.395417, 0.085554, 294.182),
            surface: oklch(0.225975, 0.031062, 293.741),
            surface_raised: oklch(0.335291, 0.026008, 296.394),
            surface_overlay: oklch(0.386739, 0.024023, 297.509),
            text: oklch(0.990339, 0.008411, 325.64),
            text_muted: oklch(0.640465, 0.016197, 304.171),
            border: oklch(0.40874, 0.058536, 295.893),
            input: oklch(0.46756, 0.065775, 296.265),
            focus: oklch(0.671712, 0.169136, 293.929),
            accent: oklch(0.671712, 0.169136, 293.929),
            accent_foreground: oklch(0.222003, 0.03479, 328.979),
            secondary: oklch(0.325405, 0.063614, 294.23),
            secondary_foreground: oklch(0.990339, 0.008411, 325.64),
            muted: oklch(0.291515, 0.05276, 294.209),
            muted_foreground: oklch(0.663321, 0.025932, 301.862),
            placeholder: oklch(0.706249, 0.014508, 306.607),
            secondary_label: oklch(0.640465, 0.016197, 304.171),
            icon_muted: oklch(0.640465, 0.016197, 304.171),
            error: oklch(0.655108, 0.221148, 23.473),
            error_foreground: oklch(0.702184, 0.189226, 22.228),
            error_surface: oklch(0.291658, 0.054707, 352.238),
            warning: oklch(0.772406, 0.172798, 65.367),
            warning_foreground: oklch(0.829017, 0.171221, 81.038),
            warning_surface: oklch(0.318952, 0.033845, 51.646),
            accent_surface: oklch(0.372436, 0.07841, 294.204),
            accent_surface_foreground: oklch(0.990339, 0.008411, 325.64),
            message_surface: oklch(0.399975, 0.086965, 294.177),
            message_foreground: oklch(0.990339, 0.008411, 325.64),
            message_action: oklch(0.789904, 0.130063, 337.621),
            message_action_foreground: oklch(0.222003, 0.03479, 328.979),
            message_action_hover: oklch(0.813537, 0.114101, 337.23),
            code_background: oklch(0.281873, 0.028308, 295.193),
            code_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar: oklch(0.266743, 0.044689, 294.138),
            sidebar_foreground: oklch(0.990339, 0.008411, 325.64),
            sidebar_muted_foreground: oklch(0.668773, 0.021522, 302.949),
            sidebar_control_surface: oklch(0.399977, 0.035678, 297.031),
            sidebar_row_hover: oklch(0.320808, 0.062152, 294.23),
            sidebar_row_active: oklch(0.355677, 0.073167, 294.217),
            sidebar_row_selected: oklch(0.372806, 0.078525, 294.203),
            sidebar_border: oklch(0.545895, 0.027522, 299.871),
            terminal_background: oklch(0.225975, 0.031062, 293.741),
            terminal_foreground: oklch(0.990339, 0.008411, 325.64),
            terminal_cursor: oklch(0.671712, 0.169136, 293.929),
            terminal_selection: oklch(0.395417, 0.085554, 294.182),
        }
    }
}
