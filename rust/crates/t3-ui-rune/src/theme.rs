//! T3 Code's design tokens (`apps/web/src/index.css`), resolved for Rune in both appearances.

use rune::color::srgb_decode;
use rune::tok::TextStyle;
use rune::{Color, oklch};
use rune_kit::{Kit, PaletteSeed};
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
    /// `--card` (composer, popovers).
    pub card: Color,
    /// `--border`.
    pub border: Color,
    /// `--input` (control outlines).
    pub input: Color,
    /// `--accent` (hover surface).
    pub accent: Color,
    /// `--message-surface` (the user's turn).
    pub message: Color,
    /// `--code-background`.
    pub code: Color,
    /// `--sidebar-row-hover`.
    pub row_hover: Color,
    /// `--sidebar-row-selected`.
    pub row_selected: Color,
    /// `--primary`.
    pub primary: Color,
    /// `--primary-foreground`.
    pub primary_foreground: Color,
    /// `--success-foreground`.
    pub success: Color,
    /// `--warning-foreground`.
    pub warning: Color,
    /// `--error-foreground`.
    pub error: Color,
    /// `--info-foreground`.
    pub info: Color,
    /// `--diff-addition-foreground`.
    pub addition: Color,
    /// `--diff-deletion-foreground`.
    pub deletion: Color,
    /// `--terminal-background`.
    pub terminal: Color,
    /// The send button at rest (no draft).
    pub send_idle: Color,
}

impl Palette {
    /// The appearance for `dark`.
    #[must_use]
    pub fn new(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    /// `@variant dark`: a true-black canvas, raised surfaces a step above neutral-950.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            dark: true,
            background: srgb(0x00_0000),
            sidebar: srgb(0x00_0000),
            foreground: srgb(0xf1_f3f7),
            muted: srgb(0xa3_a3a3),
            secondary: srgb(0x8f_8f8f),
            card: srgb(0x11_1111),
            border: srgba(0xff_ffff, 0.08),
            input: srgba(0xff_ffff, 0.11),
            accent: srgba(0xff_ffff, 0.04),
            message: srgb(0x1e_1e1e),
            code: srgb(0x0f_0f0f),
            row_hover: srgba(0xf1_f3f7, 0.08),
            row_selected: srgb(0x16_1616),
            primary: oklch(0.571, 0.21, 264.0),
            primary_foreground: srgb(0xff_ffff),
            success: srgb(0x34_d399),
            warning: srgb(0xfb_bf24),
            error: srgb(0xf8_7171),
            info: srgb(0x60_a5fa),
            addition: srgb(0x4a_de80),
            deletion: srgb(0xf8_7171),
            terminal: srgb(0x00_0000),
            send_idle: srgb(0x2a_2a2a),
        }
    }

    /// `:root`: the quiet zinc hierarchy on a near-white canvas.
    #[must_use]
    pub fn light() -> Self {
        Self {
            dark: false,
            background: srgb(0xfc_fcfc),
            sidebar: srgb(0xfa_fafa),
            foreground: srgb(0x18_181b),
            muted: srgb(0x71_717a),
            secondary: srgb(0x71_717a),
            card: srgb(0xff_ffff),
            border: srgb(0xe4_e4e7),
            input: srgb(0xd4_d4d8),
            accent: srgb(0xf4_f4f5),
            message: srgb(0xeb_ebed),
            code: srgb(0xfc_fcfc),
            row_hover: srgb(0xf4_f4f5),
            row_selected: srgb(0xff_ffff),
            primary: oklch(0.488, 0.217, 264.0),
            primary_foreground: srgb(0xff_ffff),
            success: srgb(0x04_7857),
            warning: srgb(0xb4_5309),
            error: srgb(0xb9_1c1c),
            info: srgb(0x1d_4ed8),
            addition: srgb(0x16_a34a),
            deletion: srgb(0xdc_2626),
            terminal: srgb(0xfc_fcfc),
            send_idle: srgb(0xe4_e4e7),
        }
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

/// Type scale: Tailwind's `text-xs`/`text-sm` plus the web client's dense `2xs`.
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
    /// The wordmark's "T3".
    pub const BRAND: TextStyle = TextStyle::new(14.0, 700.0).lh(20.0);
    /// The wordmark's "Code".
    pub const BRAND_LIGHT: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
    /// Monospace code and tool titles.
    pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0).mono();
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
    /// Below this window width the sidebar folds away (the web's `md` breakpoint).
    pub const SIDEBAR_BREAKPOINT: f32 = 768.0;
    /// `--radius` and its steps.
    pub const RADIUS_MD: f32 = 8.0;
    /// `rounded-xl`.
    pub const RADIUS_LG: f32 = 12.0;
    /// The user bubble and composer (`rounded-2xl` / `rounded-[20px]`).
    pub const RADIUS_XL: f32 = 18.0;
}
