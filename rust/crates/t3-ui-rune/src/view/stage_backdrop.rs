//! The Rust edition's stage backdrop. Where the web paints Nightly's night sky behind the top of
//! the sidebar (`SidebarStageBackdrop`, `@utility sidebar-stage-backdrop`), this paints a crimson
//! one: an ember sky and its clouds ordered-dithered in 2-point cells, Nightly's stars as pixel
//! sparks, and Ferris on a cloud before a rising cogwheel, fading into the sidebar by 93% of
//! its 80 points. It is the sidebar body's own shape, painted under the wordmark and search and
//! outside hit testing, so nothing it draws can take a press. Settings → Appearance →
//! Environment identification picks it, a Rust badge beside the wordmark instead, or neither.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use rune::{Color, El, FillRule, Path, Shape, ShapeGradient};
use serde_json::Value;

use super::parts::{Badge, badge};
use super::settings::state::DeviceSettings;
use crate::theme::{Palette, mix_srgb, srgb, srgba};

/// The setting's key: a client setting, kept on this device as the web keeps it.
pub const MODE_KEY: &str = "environmentIdentificationMode";
/// The sidebar body's test id while it paints the sky.
pub const ARTWORK_TEST_ID: &str = "rust-stage-artwork";
/// The art's height (`h-20`).
pub const HEIGHT: f32 = 80.0;
/// The Rust badge's width, with the web's `gap-x-2 ml-1` before it.
pub const BADGE_ROOM: f32 = 48.0;
/// A dither cell: four device pixels on a Retina display.
const CELL: f32 = 2.0;
/// How far the sky's clouds' edges dither, in points; Ferris's cloud keeps a crisp edge so he
/// doesn't show through it.
const CLOUD_EDGE: f32 = 5.0;
const FERRIS_CLOUD_EDGE: f32 = 1.0;
/// Ferris's drawing in its own units, and the points a unit takes up in the sky and peeking
/// from under the header's controls.
const FERRIS_UNITS: [f32; 2] = [64.0, 46.0];
const SKY_SCALE: f32 = 0.62;
const PEEK_SCALE: f32 = 0.5;
/// Ferris's room from the sidebar's right edge.
const FERRIS_MARGIN: f32 = 10.0;
/// The header's controls, which the sparks keep clear of: `TOPBAR_HEIGHT` less its padding.
const CONTROLS_BAND: [f32; 2] = [10.0, 42.0];

const BAYER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Nightly's `NIGHTLY_STARS` in points (its 96-unit sky drawn 80 points tall), repeating every
/// 240 points as its pattern does: `(x, y, opacity)`.
const STARS: [(f32, f32, f32); 17] = [
    (12.0, 8.0, 0.85),
    (32.0, 18.0, 0.55),
    (48.0, 7.0, 0.7),
    (70.0, 13.0, 0.5),
    (87.0, 6.0, 0.8),
    (105.0, 17.0, 0.55),
    (123.0, 9.0, 0.7),
    (142.0, 20.0, 0.5),
    (160.0, 8.0, 0.8),
    (178.0, 15.0, 0.55),
    (197.0, 7.0, 0.7),
    (215.0, 17.0, 0.6),
    (232.0, 9.0, 0.75),
    (22.0, 28.0, 0.45),
    (98.0, 28.0, 0.45),
    (168.0, 27.0, 0.5),
    (223.0, 28.0, 0.45),
];
/// `NIGHTLY_SPARKLES`, as pixel crosses.
const SPARKLES: [(f32, f32); 3] = [(58.0, 23.0), (133.0, 30.0), (205.0, 22.0)];
const STAR_PERIOD: f32 = 240.0;

/// A cloud: round bumps over a flat base, `(x, y, radius)` and `[left, top, right, bottom]`.
struct Cloud {
    bumps: &'static [(f32, f32, f32)],
    base: [f32; 4],
}

/// Nightly's two clouds, in points.
const CLOUDS: [Cloud; 2] = [
    Cloud {
        bumps: &[
            (10.0, 68.0, 17.0),
            (36.0, 55.0, 21.0),
            (64.0, 63.0, 16.0),
            (88.0, 64.0, 17.0),
            (110.0, 74.0, 10.0),
        ],
        base: [-12.0, 72.0, 120.0, 90.0],
    },
    Cloud {
        bumps: &[
            (144.0, 76.0, 12.0),
            (164.0, 64.0, 15.0),
            (186.0, 70.0, 12.0),
            (204.0, 76.0, 9.0),
        ],
        base: [128.0, 76.0, 216.0, 90.0],
    },
];
/// The cloud Ferris stands behind, in his units, floating as Nightly's upper cloud does.
const FERRIS_CLOUD: Cloud = Cloud {
    bumps: &[
        (6.0, 40.0, 8.0),
        (20.0, 35.0, 11.0),
        (38.0, 36.0, 11.0),
        (56.0, 40.0, 8.0),
    ],
    base: [-2.0, 40.0, 66.0, 50.0],
};

impl Cloud {
    /// How far `point` is outside the cloud placed at `at`, `scale` points a unit and grown by
    /// `grow` units: negative inside.
    fn distance(&self, point: [f32; 2], at: [f32; 2], scale: f32, grow: f32) -> f32 {
        let [x, y] = [(point[0] - at[0]) / scale, (point[1] - at[1]) / scale];
        let [left, top, right, bottom] = self.base;
        let qx = (x - f32::midpoint(left, right)).abs() - (right - left) / 2.0;
        let qy = (y - f32::midpoint(top, bottom)).abs() - (bottom - top) / 2.0;
        let base = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0);
        let nearest = self.bumps.iter().fold(base, |nearest, &(cx, cy, radius)| {
            nearest.min((x - cx).hypot(y - cy) - radius)
        });
        (nearest - grow) * scale
    }

    /// The box the cloud placed at `at` covers, `[left, top, right, bottom]` in points.
    fn bounds(&self, at: [f32; 2], scale: f32) -> [f32; 4] {
        let [mut left, mut top, mut right, bottom] = self.base;
        for &(x, y, radius) in self.bumps {
            left = left.min(x - radius);
            top = top.min(y - radius);
            right = right.max(x + radius);
        }
        [
            at[0] + left * scale,
            at[1] + top * scale,
            at[0] + right * scale,
            at[1] + bottom * scale,
        ]
    }
}

/// How the sidebar says this is the Rust edition (`EnvironmentIdentificationMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identification {
    /// `artwork`, the default: the crimson sky behind the sidebar's top.
    Artwork,
    /// `pill`: a Rust badge beside the wordmark and no sky.
    Badge,
    /// `none`: neither.
    Off,
}

impl Identification {
    /// The device's choice. The web's fixed channel artworks and anything unknown draw the Rust
    /// sky, this edition's only artwork.
    #[must_use]
    pub fn from_device(device: &DeviceSettings) -> Self {
        match device.get(MODE_KEY, &Value::Null).as_str() {
            Some("pill") => Self::Badge,
            Some("none") => Self::Off,
            _ => Self::Artwork,
        }
    }
}

/// The Rust badge (`data-environment-identification="pill"`): `Rust` in the crimson tint.
pub fn edition_badge(palette: &Palette) -> El {
    let ink = if palette.dark {
        srgb(0xff_8a6b)
    } else {
        srgb(0xc2_321f)
    };
    badge(
        Some("sidebar/edition".to_owned()),
        "Rust",
        Badge::Tint(ink),
        palette,
    )
}

/// What the sky paints with in one appearance: a deep ruby glow in the dark, a warm terracotta
/// tint in the light, so the sidebar's own ink stays legible over either.
#[derive(Debug, Clone, Copy)]
struct Inks {
    sky: [Color; 3],
    glow: [Color; 2],
    horizon: Color,
    soot: Color,
    ember: Color,
    cloud: Color,
    rim: Color,
    gear: Color,
    star: Color,
    spark: Color,
    side: Color,
}

impl Inks {
    fn of(palette: &Palette) -> Self {
        let side = palette.sidebar;
        if palette.dark {
            Self {
                sky: [srgb(0x2c_0711), srgb(0x45_0c16), srgb(0x5c_111a)],
                glow: [srgba(0xe5_491f, 0.55), srgba(0xa1_1d1a, 0.22)],
                horizon: srgba(0xc8_331f, 0.3),
                soot: srgba(0x12_020a, 0.5),
                ember: srgba(0xff_7a3d, 0.36),
                cloud: srgb(0x86_1d24),
                rim: srgb(0xd8_5a3a),
                gear: srgba(0xff_6a3d, 0.26),
                star: srgb(0xff_e6cc),
                spark: srgba(0xff_d49a, 0.9),
                side,
            }
        } else {
            Self {
                sky: [srgb(0xf5_c2b2), srgb(0xf8_d6ca), srgb(0xfa_e4dc)],
                glow: [srgba(0xf0_6a45, 0.34), srgba(0xf5_9a7e, 0.14)],
                horizon: srgba(0xf0_8a6a, 0.2),
                soot: srgba(0xb8_241d, 0.14),
                ember: srgba(0xe0_4a2a, 0.22),
                cloud: srgb(0xff_f5f1),
                rim: srgb(0xf2_a48d),
                gear: srgba(0xc8_302a, 0.16),
                star: srgba(0xb8_2a1d, 0.5),
                spark: srgba(0xd2_452b, 0.6),
                side,
            }
        }
    }
}

/// The sky for a sidebar body whose header controls end `controls_end` points in: build it into
/// the body's [`El::shape_with`].
pub fn art(palette: &Palette, controls_end: f32) -> impl Fn([f32; 2], f32) -> Shape + 'static {
    let inks = Inks::of(palette);
    move |[width, _], _| paint(&inks, width, controls_end)
}

fn paint(inks: &Inks, width: f32, controls_end: f32) -> Shape {
    if !(width.is_finite() && width > 0.0) {
        return Shape::new();
    }
    let band = [0.0, 0.0, width, HEIGHT];
    let mut shape = Shape::with_capacity(1024)
        .rect_gradient(
            band,
            ShapeGradient::linear(
                [0.0, 0.0],
                [0.0, HEIGHT],
                [(0.0, inks.sky[0]), (0.55, inks.sky[1]), (1.0, inks.sky[2])],
            ),
        )
        .rect_gradient(
            band,
            ShapeGradient::radial(
                [width - 34.0, 10.0],
                [width * 0.72, 64.0],
                [
                    (0.0, inks.glow[0]),
                    (0.5, inks.glow[1]),
                    (1.0, Color::TRANSPARENT),
                ],
            ),
        )
        .rect_gradient(
            band,
            ShapeGradient::radial(
                [width * 0.2, HEIGHT - 10.0],
                [width * 0.6, 38.0],
                [(0.0, inks.horizon), (1.0, Color::TRANSPARENT)],
            ),
        );
    let (at, scale) = ferris_at(width, controls_end);
    // A cog rising behind Ferris like a sun.
    shape = shape.fill_path_with(
        &gear([at[0] + 32.0 * scale, at[1] + 30.0 * scale], 34.0 * scale),
        FillRule::EvenOdd,
        inks.gear,
    );
    let clouds = CLOUDS.each_ref().map(|cloud| (cloud, [0.0, 0.0], 1.0));
    shape = dither(
        shape,
        inks,
        [0.0, 0.0, width, HEIGHT],
        &clouds,
        CLOUD_EDGE,
        true,
    );
    shape = stars(shape, inks, width, controls_end);
    shape = fade(shape, inks.side, width);
    let shape = ferris(shape, at, scale);
    let bounds = FERRIS_CLOUD.bounds(at, scale);
    dither(
        shape,
        inks,
        [
            bounds[0],
            bounds[1],
            bounds[2].min(width),
            bounds[3].min(HEIGHT),
        ],
        &[(&FERRIS_CLOUD, at, scale)],
        FERRIS_CLOUD_EDGE,
        false,
    )
}

/// Ferris's top-left corner and size: up in the sky beside the header's controls when there is
/// room, else smaller, under them, peeking over his cloud above the search row.
#[must_use]
pub fn ferris_at(width: f32, controls_end: f32) -> ([f32; 2], f32) {
    let x = width - FERRIS_MARGIN - FERRIS_UNITS[0] * SKY_SCALE;
    if x >= controls_end + 6.0 {
        ([x, 10.0], SKY_SCALE)
    } else {
        let x = width - FERRIS_MARGIN - FERRIS_UNITS[0] * PEEK_SCALE;
        ([x, 40.0], PEEK_SCALE)
    }
}

/// What a dither cell paints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ink {
    Soot,
    Ember,
    Rim,
    Cloud,
}

/// Ordered (8×8 Bayer) dither of `region` in 2-point cells: the clouds with their lit rims,
/// their edges dithering over `edge` points, and with `sky` the soot thinning out under the top
/// and embers thickening toward the horizon and round the glow. Every cell fades into the
/// sidebar as the band does, and rows the fade has covered are skipped; runs of one ink in a
/// row draw as one rect.
fn dither(
    mut shape: Shape,
    inks: &Inks,
    [left, top, right, bottom]: [f32; 4],
    clouds: &[(&Cloud, [f32; 2], f32)],
    edge: f32,
    sky: bool,
) -> Shape {
    let glow = [right - 34.0, 12.0];
    let snap = |edge: f32| (edge / CELL).floor() * CELL;
    let (x0, mut y) = (snap(left.max(0.0)), snap(top.max(0.0)));
    while y < bottom.min(HEIGHT) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (y / CELL) as usize;
        let center_y = y + CELL / 2.0;
        let soot = (0.42 - y / 36.0).clamp(0.0, 0.42);
        let horizon = ((y - 10.0) / 50.0).clamp(0.0, 0.42);
        let fade = fade_at(center_y / HEIGHT);
        if fade >= 0.97 {
            break;
        }
        let mut x = x0;
        let mut run: Option<(f32, Ink)> = None;
        while x < right {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let column = (x / CELL) as usize;
            let point = [x + CELL / 2.0, center_y];
            let threshold = (f32::from(BAYER[row % 8][column % 8]) + 0.5) / 64.0;
            let covered = |grow: f32, lift: [f32; 2]| {
                clouds.iter().any(|&(cloud, at, scale)| {
                    let at = [at[0] + lift[0] * scale, at[1] + lift[1] * scale];
                    0.5 - cloud.distance(point, at, scale, grow) / edge > threshold
                })
            };
            let ink = if covered(0.0, [0.0, 0.0]) {
                Some(Ink::Cloud)
            } else if covered(1.5, [-1.0, -2.0]) {
                Some(Ink::Rim)
            } else if !sky {
                None
            } else if threshold < soot {
                Some(Ink::Soot)
            } else {
                let dx = (point[0] - glow[0]) / (right * 0.4);
                let dy = (point[1] - glow[1]) / 26.0;
                let ember = horizon + 0.3 * (-(dx * dx + dy * dy)).exp();
                (1.0 - threshold < ember).then_some(Ink::Ember)
            };
            if run.map(|(_, ink)| ink) != ink {
                if let Some((start, ink)) = run {
                    shape = cells(shape, inks, [start, y, x - start], ink, fade);
                }
                run = ink.map(|ink| (x, ink));
            }
            x += CELL;
        }
        if let Some((start, ink)) = run {
            shape = cells(shape, inks, [start, y, x - start], ink, fade);
        }
        y += CELL;
    }
    shape
}

fn cells(shape: Shape, inks: &Inks, [x, y, width]: [f32; 3], ink: Ink, fade: f32) -> Shape {
    let color = match ink {
        Ink::Soot => inks.soot,
        Ink::Ember => inks.ember,
        Ink::Rim => inks.rim,
        Ink::Cloud => inks.cloud,
    };
    let color = match ink {
        // The sky's own cells sit under the band's fade; the clouds' carry it themselves.
        Ink::Soot | Ink::Ember => color,
        Ink::Rim | Ink::Cloud => mix_srgb(color, inks.side, fade),
    };
    shape.rect([x, y, width, CELL], color)
}

/// Nightly's stars as single pixels and its sparkles as pixel crosses, across the width, kept
/// out from behind the header's controls.
fn stars(mut shape: Shape, inks: &Inks, width: f32, controls_end: f32) -> Shape {
    let clear = |x: f32, y: f32| {
        x > controls_end + 6.0 || !(CONTROLS_BAND[0]..CONTROLS_BAND[1]).contains(&y)
    };
    let mut offset = 0.0;
    while offset < width {
        for (x, y, opacity) in STARS {
            let x = offset + x;
            if x < width && clear(x, y) {
                shape = shape.rect([x, y, 1.0, 1.0], inks.star.alpha(inks.star.a * opacity));
            }
        }
        for (x, y) in SPARKLES {
            let x = offset + x;
            if x + 3.0 < width && clear(x, y) {
                let arm = inks.spark.alpha(inks.spark.a * 0.5);
                shape = shape
                    .rect([x - 2.0, y, 5.0, 1.0], arm)
                    .rect([x, y - 2.0, 1.0, 5.0], arm)
                    .rect([x - 1.0, y, 3.0, 1.0], inks.spark)
                    .rect([x, y - 1.0, 1.0, 3.0], inks.spark);
            }
        }
        offset += STAR_PERIOD;
    }
    shape
}

/// `points` round `center` at `radius`, clockwise from three o'clock.
fn ring(center: [f32; 2], radius: f32, points: u16) -> Vec<[f32; 2]> {
    (0..points)
        .map(|step| {
            let angle = f32::from(step) / f32::from(points) * TAU;
            [
                center[0] + radius * angle.cos(),
                center[1] + radius * angle.sin(),
            ]
        })
        .collect()
}

/// A cogwheel of twelve teeth round `center`, its hub open, cut off at the band's bottom.
fn gear(center: [f32; 2], outer: f32) -> Path {
    let root = outer * 0.82;
    let teeth = 12u16;
    let pitch = TAU / f32::from(teeth);
    let mut rim = Vec::with_capacity(usize::from(teeth) * 4);
    for tooth in 0..teeth {
        let angle = f32::from(tooth) * pitch - FRAC_PI_2;
        for (offset, radius) in [(-0.3, root), (-0.18, outer), (0.18, outer), (0.3, root)] {
            let at = angle + offset * pitch;
            rim.push([
                center[0] + radius * at.cos(),
                (center[1] + radius * at.sin()).min(HEIGHT),
            ]);
        }
    }
    let hub = ring(center, outer * 0.42, 32)
        .into_iter()
        .map(|[x, y]| [x, y.min(HEIGHT)])
        .collect::<Vec<_>>();
    Path::new().polygon(rim).polygon(hub)
}

/// Ferris, `scale` points a unit from `at`: shell, claws up, eyes and smile. His cloud, dithered
/// after him, hides his legs.
fn ferris(shape: Shape, at: [f32; 2], scale: f32) -> Shape {
    let place = |x: f32, y: f32| [at[0] + x * scale, at[1] + y * scale];
    let placed = |points: &[[f32; 2]]| -> Vec<[f32; 2]> {
        points.iter().map(|&[x, y]| place(x, y)).collect()
    };
    let mirrored = |points: &[[f32; 2]]| -> Vec<[f32; 2]> {
        points
            .iter()
            .map(|&[x, y]| place(FERRIS_UNITS[0] - x, y))
            .collect()
    };
    let shell = srgb(0xf7_4c00);
    let limb = srgb(0xc7_3a0a);
    let eye = srgb(0x1b_0b06);
    let width = (2.6 * scale).max(1.2);
    let mut shape = shape;
    let legs: [&[[f32; 2]]; 3] = [
        &[[19.0, 29.0], [12.0, 32.0], [9.0, 37.0]],
        &[[21.0, 31.0], [15.0, 35.0], [13.0, 40.0]],
        &[[24.0, 32.0], [20.0, 37.0], [19.0, 40.0]],
    ];
    for leg in legs {
        shape = shape
            .stroke(placed(leg), width, limb)
            .stroke(mirrored(leg), width, limb);
    }
    let arm: &[[f32; 2]] = &[[17.0, 24.0], [12.0, 19.0], [10.0, 14.0]];
    shape = shape
        .stroke(placed(arm), width * 1.1, limb)
        .stroke(mirrored(arm), width * 1.1, limb);
    for (x, open) in [(9.0, -2.0), (FERRIS_UNITS[0] - 9.0, PI - 1.14)] {
        shape = shape.fill(claw(place(x, 10.0), 5.2 * scale, open), shell);
    }
    shape = shape.fill_path_gradient(
        &Path::new().polygon(carapace(place(32.0, 25.0), scale)),
        ShapeGradient::linear(
            place(0.0, 12.0),
            place(0.0, 32.0),
            [(0.0, srgb(0xff_7a2a)), (1.0, srgb(0xd6_3d0a))],
        ),
    );
    for x in [26.5, 37.5] {
        shape = shape
            .fill(ring(place(x, 20.0), 2.9 * scale, 20), eye)
            .fill(ring(place(x + 0.9, 19.0), 1.0 * scale, 12), Color::WHITE);
    }
    shape.stroke(
        placed(&[[29.5, 25.6], [32.0, 27.4], [34.5, 25.6]]),
        (1.6 * scale).max(0.9),
        srgb(0x6a_1a05),
    )
}

/// A pincer round `center`, open toward `open` radians.
fn claw(center: [f32; 2], radius: f32, open: f32) -> Vec<[f32; 2]> {
    let mut points: Vec<[f32; 2]> = (0..=20u16)
        .map(|step| {
            let angle = open + 0.5 + f32::from(step) / 20.0 * (TAU - 1.0);
            [
                center[0] + radius * angle.cos(),
                center[1] + radius * angle.sin(),
            ]
        })
        .collect();
    points.push([
        center[0] + 0.2 * radius * open.cos(),
        center[1] + 0.2 * radius * open.sin(),
    ]);
    points
}

/// Ferris's shell round `center`: seven spikes over the dome, a flatter belly under it.
fn carapace(center: [f32; 2], scale: f32) -> Vec<[f32; 2]> {
    let (rx, top, belly) = (19.0 * scale, 11.0 * scale, 7.0 * scale);
    let spikes = 7u16;
    let mut points = Vec::with_capacity(usize::from(spikes) * 2 + 24);
    for step in 0..=spikes * 2 {
        let angle = PI + f32::from(step) / f32::from(spikes * 2) * PI;
        let (across, up) = if step % 2 == 1 {
            (1.12, 1.24)
        } else {
            (1.0, 1.0)
        };
        points.push([
            center[0] + rx * across * angle.cos(),
            center[1] + top * up * angle.sin(),
        ]);
    }
    for step in 1..20u16 {
        let angle = f32::from(step) / 20.0 * PI;
        points.push([
            center[0] + rx * angle.cos(),
            center[1] + belly * angle.sin(),
        ]);
    }
    points
}

/// The CSS `::after` scrim's stops: how much of the sidebar's colour covers the band at each
/// fraction of its height, clear to 28%, whole by 93%.
const FADE: [(f32, f32); 9] = [
    (0.0, 0.0),
    (0.28, 0.0),
    (0.4, 0.1),
    (0.52, 0.3),
    (0.64, 0.58),
    (0.75, 0.82),
    (0.85, 0.96),
    (0.93, 1.0),
    (1.0, 1.0),
];

/// [`FADE`] at `t`.
fn fade_at(t: f32) -> f32 {
    FADE.windows(2)
        .find(|pair| t <= pair[1].0)
        .map_or(1.0, |pair| {
            let [(t0, a0), (t1, a1)] = [pair[0], pair[1]];
            a0 + (a1 - a0) * ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
        })
}

/// The scrim over the band, in the sidebar's own colour.
fn fade(shape: Shape, side: Color, width: f32) -> Shape {
    let stops = FADE.map(|(t, amount)| (t, side.alpha(side.a * amount)));
    shape.rect_gradient(
        [0.0, 0.0, width, HEIGHT],
        ShapeGradient::linear([0.0, 0.0], [0.0, HEIGHT], stops),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn device(mode: Option<&str>) -> DeviceSettings {
        let mut device = DeviceSettings::default();
        if let Some(mode) = mode {
            device.set(MODE_KEY, json!(mode), &json!("artwork"));
        }
        device
    }

    #[test]
    fn the_mode_reads_the_device_setting_and_defaults_to_the_artwork() {
        for (mode, expected) in [
            (None, Identification::Artwork),
            (Some("artwork"), Identification::Artwork),
            (Some("pill"), Identification::Badge),
            (Some("none"), Identification::Off),
            (Some("nightly-artwork"), Identification::Artwork),
            (Some("dev-artwork"), Identification::Artwork),
            (Some("bogus"), Identification::Artwork),
        ] {
            assert_eq!(
                Identification::from_device(&device(mode)),
                expected,
                "case {mode:?}"
            );
        }
    }

    #[test]
    fn the_sky_paints_in_both_appearances_at_every_width_and_scale() {
        for dark in [false, true] {
            let palette = Palette::new(dark);
            for width in [0.0, 1.0, 220.0, 256.0, 333.3, 420.0, 4096.0, f32::NAN] {
                for scale in [1.0, 2.0, 3.0] {
                    for controls_end in [0.0, 170.0, 232.0, 1000.0] {
                        let shape = art(&palette, controls_end)([width, 100.0], scale);
                        assert_eq!(
                            shape.is_empty(),
                            !(width.is_finite() && width > 0.0),
                            "case dark {dark}, width {width}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ferris_sits_beside_the_controls_with_room_else_peeks_under_them() {
        let ([x, y], scale) = ferris_at(252.0, 170.0);
        assert_eq!(scale, SKY_SCALE);
        assert!((x + FERRIS_UNITS[0] * scale - (252.0 - FERRIS_MARGIN)).abs() < 0.01);
        assert!(x >= 176.0 && y + 10.0 * scale > 12.0);
        let ([x, y], scale) = ferris_at(252.0, 232.0);
        assert_eq!(
            scale, PEEK_SCALE,
            "the macOS traffic lights leave no room at 256 points"
        );
        assert!(x + FERRIS_UNITS[0] * scale <= 252.0);
        assert!(
            y + 4.0 * scale >= 40.0,
            "his claws stay under the 28-point controls"
        );
        let (_, scale) = ferris_at(420.0, 232.0);
        assert_eq!(scale, SKY_SCALE, "a wide sidebar has room in the sky");
    }

    #[test]
    fn the_macos_icon_is_a_crimson_squircle_with_clear_corners() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/rust-macos-1024.png"
        );
        let bytes = std::fs::read(path).expect("rust/assets/rust-macos-1024.png");
        let (width, height, rgba) = rune::image::png_rgba_bytes(&bytes).expect("a PNG");
        assert_eq!((width, height), (1024, 1024));
        let at = |x: usize, y: usize| {
            let i = (y * 1024 + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        for (x, y) in [
            (0, 0),
            (1023, 0),
            (0, 1023),
            (1023, 1023),
            (110, 110),
            (913, 913),
        ] {
            assert_eq!(at(x, y)[3], 0, "case corner {x},{y} is clear");
        }
        for (x, y) in [(512, 104), (104, 512), (919, 512), (512, 919), (300, 600)] {
            assert_eq!(at(x, y)[3], 255, "case {x},{y} is inside the squircle");
        }
        let [red, green, blue, _] = at(180, 700);
        assert!(
            red > green.saturating_add(40) && red > blue.saturating_add(40),
            "the sky is crimson: {red} {green} {blue}"
        );
    }

    #[test]
    fn the_fade_follows_the_web_scrim() {
        assert_eq!(fade_at(0.0), 0.0);
        assert_eq!(fade_at(0.28), 0.0);
        assert!((fade_at(0.64) - 0.58).abs() < 1e-6);
        assert_eq!(fade_at(0.93), 1.0);
        assert_eq!(fade_at(1.5), 1.0);
    }
}
