//! Inline `html_render` pages, drawn as images so the timeline scrolls over plain pixels: one
//! long-lived `r3-webkit-helper` (`rust/macos/r3-webkit-helper.swift`, a reusable offscreen
//! `WKWebView`) snapshots each page at 2x over NDJSON on stdin/stdout, and a bounded LRU keeps
//! the decoded snapshots by page, width bucket and theme. Where the helper is absent (Linux,
//! Windows, headless runs) every page is [`HtmlRenderState::Unavailable`] and opens in the
//! system browser instead.
//!
//! Pages are themed as the web's frames are (`useHtmlRenderTheme`): the app's colours become the
//! page's CSS variables, written into the `<style id="t3-theme">` sheet a published page carries.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rune::{Color, ImageCache, Pixels, Waker};
use serde_json::{Value, json};

use crate::favicons::Source;
use crate::theme::ThemeColors;
use crate::view::html_render::HTML_RENDER_MAX_HEIGHT;

/// Names the helper binary to use instead of the one beside the executable.
pub const HELPER_ENV: &str = "R3_WEBKIT_HELPER";
/// The helper's file name beside the app's executable.
pub const HELPER_NAME: &str = "r3-webkit-helper";
/// The most pages kept.
pub const CACHE_CAPACITY: usize = 64;
/// The most decoded snapshot bytes kept: 64 two-thousand-point pages at 2x would be gigabytes.
pub const CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;
/// Card widths round down to a multiple of this many points, so a resize re-renders only when
/// it crosses a step.
pub const WIDTH_BUCKET: u32 = 16;
/// The device pixels per point snapshots are taken at.
pub const RENDER_SCALE: f32 = 2.0;
/// The live page's window, in points.
pub const INTERACTIVE_SIZE: (u32, u32) = (960, 720);
/// The widest snapshot, in [`WIDTH_BUCKET`] steps (2048 points).
const MAX_WIDTH_STEPS: u16 = 128;
const STEP: f32 = 16.0;
const RENDER_TIMEOUT: Duration = Duration::from_secs(20);
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a wait on the helper checks whether the engine is shutting down.
const SHUTDOWN_POLL: Duration = Duration::from_millis(50);
/// How long the helper gets to quit after its stdin closes before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(1);
/// How long dropping the engine waits for its worker to remove the temporary folder.
const DROP_WAIT: Duration = Duration::from_millis(1500);

/// `HTML_RENDER_DEFAULT_FONTS.sans`.
pub const DEFAULT_SANS: &str =
    r#"-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif"#;
/// `HTML_RENDER_DEFAULT_FONTS.mono`.
pub const DEFAULT_MONO: &str =
    r#""SF Mono", "SFMono-Regular", Menlo, Consolas, "Liberation Mono", monospace"#;

/// `BASE_CSS`: the sheet a page's bootstrap keeps after its theme rule.
const BASE_CSS: &str = concat!(
    "html{box-sizing:border-box;padding:8px;background:var(--background);color:var(--foreground);",
    "font-family:var(--font-sans);font-size:14px;line-height:1.5;-webkit-font-smoothing:antialiased;",
    "-webkit-text-size-adjust:100%;scrollbar-width:none}",
    "html::-webkit-scrollbar{display:none}body{margin:0}code,kbd,pre,samp{font-family:var(--font-mono)}",
    ":where(:focus-visible){outline:2px solid var(--ring)}",
    ":focus-visible{outline-width:2px!important;outline-offset:-2px!important}",
    ":where(img:not(a[href] img,button img)){cursor:zoom-in}",
);

/// `HtmlRenderTheme`: the page's appearance and the CSS variables it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlRenderTheme {
    /// `light` or `dark`.
    pub appearance: &'static str,
    /// `--name` and value, in `htmlRenderTheme`'s order.
    pub variables: Vec<(&'static str, String)>,
}

impl HtmlRenderTheme {
    /// `htmlRenderTheme(colors, appearance)`: the app's colour roles, except `--accent` is the
    /// brand colour (moved toward 3:1 on the canvas) rather than a hover surface, with the web's
    /// fixed success, info and chart colours and its default fonts.
    #[must_use]
    pub fn new(colors: &ThemeColors, dark: bool) -> Self {
        let (success_foreground, info_foreground, chart) = if dark {
            (
                "#34d399",
                "#60a5fa",
                ["#2dd4bf", "#fbbf24", "#c084fc", "#fb7185", "#a3e635"],
            )
        } else {
            (
                "#047857",
                "#1d4ed8",
                ["#0d9488", "#d97706", "#9333ea", "#e11d48", "#65a30d"],
            )
        };
        let canvas = css_hex(colors.canvas);
        let accent = graphic_color_on(&css_hex(colors.accent), &canvas);
        let roles = [
            ("--background", colors.canvas),
            ("--foreground", colors.text),
            ("--muted", colors.muted),
            ("--muted-foreground", colors.muted_foreground),
            ("--card", colors.surface),
            ("--card-foreground", colors.text),
            ("--popover", colors.surface_overlay),
            ("--popover-foreground", colors.text),
            ("--secondary", colors.secondary),
            ("--secondary-foreground", colors.secondary_foreground),
            ("--border", colors.border),
            ("--input", colors.input),
            ("--ring", colors.focus),
            ("--primary", colors.message_action),
            ("--primary-foreground", colors.message_action_foreground),
        ];
        let surfaces = [
            ("--accent-foreground", colors.accent_foreground),
            ("--accent-surface", colors.accent_surface),
            (
                "--accent-surface-foreground",
                colors.accent_surface_foreground,
            ),
            ("--destructive", colors.error),
            ("--destructive-foreground", colors.error_foreground),
            ("--destructive-surface", colors.error_surface),
            ("--warning", colors.warning),
            ("--warning-foreground", colors.warning_foreground),
            ("--warning-surface", colors.warning_surface),
        ];
        let mut variables: Vec<(&'static str, String)> = roles
            .into_iter()
            .map(|(name, color)| (name, css_hex(color)))
            .collect();
        variables.push(("--accent", accent.clone()));
        variables.extend(surfaces.map(|(name, color)| (name, css_hex(color))));
        variables.extend([
            ("--success", "#10b981".to_owned()),
            ("--success-foreground", success_foreground.to_owned()),
            ("--info", "#3b82f6".to_owned()),
            ("--info-foreground", info_foreground.to_owned()),
            ("--code-background", css_hex(colors.code_background)),
            ("--code-foreground", css_hex(colors.code_foreground)),
            ("--chart-1", accent),
        ]);
        let chart_names = [
            "--chart-2",
            "--chart-3",
            "--chart-4",
            "--chart-5",
            "--chart-6",
        ];
        variables.extend(
            chart_names
                .into_iter()
                .zip(chart)
                .map(|(name, color)| (name, color.to_owned())),
        );
        variables.extend([
            ("--radius", "0.625rem".to_owned()),
            ("--font-sans", DEFAULT_SANS.to_owned()),
            ("--font-mono", DEFAULT_MONO.to_owned()),
        ]);
        Self {
            appearance: if dark { "dark" } else { "light" },
            variables,
        }
    }

    /// The declarations `--name:value;…`, kept to the names and values the page's bootstrap
    /// accepts (`/^--[a-z0-9-]+$/`, values without `;{}<>`).
    #[must_use]
    pub fn css(&self) -> String {
        self.variables
            .iter()
            .filter(|(name, _)| {
                name.strip_prefix("--").is_some_and(|rest| {
                    !rest.is_empty()
                        && rest
                            .bytes()
                            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                })
            })
            .fold(String::new(), |mut css, (name, value)| {
                css.push_str(name);
                css.push(':');
                css.extend(
                    value
                        .chars()
                        .filter(|character| !matches!(character, ';' | '{' | '}' | '<' | '>')),
                );
                css.push(';');
                css
            })
    }

    /// What tells one theme's snapshots from another's.
    #[must_use]
    pub fn digest(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

impl Hash for HtmlRenderTheme {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.appearance.hash(state);
        self.variables.hash(state);
    }
}

/// `themeColorToHex`: `#rrggbb`, with an alpha byte only when it is not opaque.
fn css_hex(color: Color) -> String {
    let mut hex = color.hex();
    if hex.ends_with("ff") && hex.len() == 9 {
        hex.truncate(7);
    }
    hex
}

/// `#rrggbb` as its channels.
fn parse_hex(color: &str) -> Option<[u8; 3]> {
    let digits = color.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let channel = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// WCAG relative luminance.
fn luminance(rgb: [u8; 3]) -> f64 {
    let [red, green, blue] = rgb.map(|value| {
        let scaled = f64::from(value) / 255.0;
        if scaled <= 0.04045 {
            scaled / 12.92
        } else {
            ((scaled + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (first, second) = (luminance(a), luminance(b));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// `graphicColorOn`: `color` moved toward white or black, in twentieths, until lines drawn
/// with it reach WCAG's 3:1 on `background`.
fn graphic_color_on(color: &str, background: &str) -> String {
    let (Some(ink), Some(paper)) = (parse_hex(color), parse_hex(background)) else {
        return color.to_owned();
    };
    if contrast_ratio(ink, paper) >= 3.0 {
        return color.to_owned();
    }
    let target: u32 = if contrast_ratio([255; 3], paper) >= contrast_ratio([0; 3], paper) {
        255
    } else {
        0
    };
    let mut mixed = ink;
    for step in 1..=20_u32 {
        if contrast_ratio(mixed, paper) >= 3.0 {
            break;
        }
        // `Math.round(value + (target - value) * step / 20)`, in integers.
        mixed = ink.map(|value| {
            let sum = u32::from(value) * (20 - step) + target * step;
            u8::try_from((sum + 10) / 20).unwrap_or(u8::MAX)
        });
    }
    format!("#{:02x}{:02x}{:02x}", mixed[0], mixed[1], mixed[2])
}

/// Where the theme goes in a page, found outside comments, raw-text elements and templates as
/// `injectHtmlRenderBootstrap` finds it.
#[derive(Debug, Default)]
struct Markup {
    /// Just past the first `<head>`.
    head: Option<usize>,
    /// Just past the first `<html>`.
    html: Option<usize>,
    /// The contents of the page's `<style id="t3-theme">`, which its bootstrap rewrites.
    theme: Option<(usize, usize)>,
    /// A `<meta>` names a charset in the first 4 KB.
    charset: bool,
    /// A `<meta name="viewport">`.
    viewport: bool,
}

/// Elements whose contents are text, never markup.
const RAW_TEXT: [&str; 9] = [
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

fn scan_markup(html: &str) -> Markup {
    let bytes = html.as_bytes();
    let mut found = Markup::default();
    let (mut at, mut template) = (0, 0_usize);
    while let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'<') {
        let open = at + offset;
        if html[open..].starts_with("<!--") {
            let Some(end) = html[open + 4..].find("-->") else {
                break;
            };
            at = open + 4 + end + 3;
            continue;
        }
        let closing = bytes.get(open + 1) == Some(&b'/');
        let name_start = open + 1 + usize::from(closing);
        let name_len = bytes[name_start..]
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric())
            .count();
        let attrs_start = name_start + name_len;
        let Some(end) = (name_len > 0)
            .then(|| tag_end(bytes, attrs_start))
            .flatten()
        else {
            at = open + 1;
            continue;
        };
        at = end;
        let name = html[name_start..attrs_start].to_ascii_lowercase();
        let attrs = &html[attrs_start..end - 1];
        match (name.as_str(), closing) {
            ("plaintext", false) => break,
            ("template", true) => template = template.saturating_sub(1),
            ("template", false) => template += 1,
            (raw, false) if RAW_TEXT.contains(&raw) => {
                let close = closing_tag(bytes, end, raw);
                if raw == "style"
                    && template == 0
                    && found.theme.is_none()
                    && attribute(attrs, "id") == Some("t3-theme")
                {
                    found.theme = Some((end, close.map_or(html.len(), |(start, _)| start)));
                }
                let Some((_, after)) = close else {
                    break;
                };
                at = after;
            }
            (tag, false) if template == 0 => {
                let bare = attrs.is_empty() || attrs.starts_with(|c: char| c.is_ascii_whitespace());
                match tag {
                    "head" if bare => {
                        found.head.get_or_insert(end);
                    }
                    "html" if bare => {
                        found.html.get_or_insert(end);
                    }
                    "meta" => {
                        found.charset |= open < 4096
                            && attrs.starts_with(|c: char| c.is_ascii_whitespace())
                            && attrs.to_ascii_lowercase().contains("charset");
                        found.viewport |= attribute(attrs, "name")
                            .is_some_and(|name| name.eq_ignore_ascii_case("viewport"));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    found
}

/// Just past the `>` ending the tag whose attributes start at `from`, skipping quoted values;
/// `None` when a `<` comes first, so it is no tag.
fn tag_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, &byte) in bytes[from..].iter().enumerate() {
        match (quote, byte) {
            (Some(open), _) if byte == open => quote = None,
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return Some(from + offset + 1),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}

/// The `</name>` (any case, spaces before its `>`) closing a raw-text element: where it starts
/// and just past it.
fn closing_tag(bytes: &[u8], from: usize, name: &str) -> Option<(usize, usize)> {
    let mut at = from;
    while let Some(offset) = bytes[at..].windows(2).position(|pair| pair == b"</") {
        let start = at + offset;
        let name_end = start + 2 + name.len();
        if bytes
            .get(start + 2..name_end)
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name.as_bytes()))
        {
            let spaces = bytes[name_end..]
                .iter()
                .take_while(|byte| byte.is_ascii_whitespace())
                .count();
            if bytes.get(name_end + spaces) == Some(&b'>') {
                return Some((start, name_end + spaces + 1));
            }
        }
        at = start + 2;
    }
    None
}

/// The value of the first attribute named `wanted` (any case) in a tag's attribute text, as
/// `hasViewportMeta` reads them; `None` when it has none or no value.
fn attribute<'a>(attrs: &'a str, wanted: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let separator = |byte: u8| byte.is_ascii_whitespace() || b"\"'/<=>".contains(&byte);
    let mut at = 0;
    loop {
        at += bytes[at..]
            .iter()
            .take_while(|&&byte| separator(byte))
            .count();
        if at >= bytes.len() {
            return None;
        }
        let start = at;
        at += bytes[at..]
            .iter()
            .take_while(|&&byte| !separator(byte))
            .count();
        let name = &attrs[start..at];
        let mut look = at
            + bytes[at..]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
        let mut value = None;
        if bytes.get(look) == Some(&b'=') {
            look += 1;
            look += bytes[look..]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            match bytes.get(look) {
                Some(&quote @ (b'"' | b'\'')) => {
                    if let Some(len) = bytes[look + 1..].iter().position(|&byte| byte == quote) {
                        value = Some(&attrs[look + 1..look + 1 + len]);
                        at = look + len + 2;
                    }
                }
                Some(_) => {
                    let len = bytes[look..]
                        .iter()
                        .take_while(|&&byte| !byte.is_ascii_whitespace() && byte != b'>')
                        .count();
                    value = Some(&attrs[look..look + len]);
                    at = look + len;
                }
                None => {}
            }
        }
        if name.eq_ignore_ascii_case(wanted) {
            return value;
        }
    }
}

/// Just past a leading `<!doctype …>`.
fn doctype_end(html: &str) -> Option<usize> {
    let lead = html.len() - html.trim_start().len();
    let rest = &html[lead..];
    let head = rest.get(..9)?;
    if !head.eq_ignore_ascii_case("<!doctype") {
        return None;
    }
    rest.find('>').map(|end| lead + end + 1)
}

/// Themes `html` with `theme_css` (`--name:value;` declarations) in `appearance` (`light`, else
/// `dark`), as the page's bootstrap applies a client theme: the page's own
/// `<style id="t3-theme">` sheet becomes `:root{color-scheme;…}` and the base sheet. A page
/// without one gets the sheet where `injectHtmlRenderBootstrap` puts it (with a UTF-8 charset
/// and a viewport when it names none), so the page's own rules still override it.
#[must_use]
pub fn inject_theme_variables(html: &str, theme_css: &str, appearance: &str) -> String {
    let appearance = if appearance == "light" {
        "light"
    } else {
        "dark"
    };
    let declarations: String = theme_css
        .chars()
        .filter(|character| !matches!(character, '<' | '>' | '{' | '}'))
        .collect();
    let sheet = format!(":root{{color-scheme:{appearance};{declarations}}}{BASE_CSS}");
    let markup = scan_markup(html);
    if let Some((start, end)) = markup.theme {
        return [&html[..start], &sheet, &html[end..]].concat();
    }
    let head = format!(
        "{}{}<style id=\"t3-theme\">{sheet}</style>",
        if markup.charset {
            ""
        } else {
            "<meta charset=\"utf-8\">"
        },
        if markup.viewport {
            ""
        } else {
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
        },
    );
    if let Some(at) = markup.head {
        return [&html[..at], &head, &html[at..]].concat();
    }
    match markup.html.or_else(|| doctype_end(html)) {
        Some(at) => [&html[..at], "<head>", &head, "</head>", &html[at..]].concat(),
        None => ["<!doctype html><head>", &head, "</head>", html].concat(),
    }
}

/// The widest multiple of [`WIDTH_BUCKET`] at or below `width`, from one step up to 2048
/// points: a snapshot is never wider than its card.
#[must_use]
pub fn width_bucket(width: f32) -> u32 {
    let (mut low, mut high) = (1_u16, MAX_WIDTH_STEPS);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if f32::from(mid) * STEP <= width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    u32::from(low) * WIDTH_BUCKET
}

/// One snapshot: a page, at a width bucket, in a theme.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HtmlRenderCacheKey {
    /// The page's attachment.
    pub attachment_id: String,
    /// The width it renders at ([`width_bucket`]).
    pub width_bucket: u32,
    /// [`HtmlRenderTheme::digest`].
    pub theme_digest: u64,
}

impl HtmlRenderCacheKey {
    /// `attachment_id` drawn `width` points wide in `theme`.
    #[must_use]
    pub fn new(attachment_id: &str, width: f32, theme: &HtmlRenderTheme) -> Self {
        Self {
            attachment_id: attachment_id.to_owned(),
            width_bucket: width_bucket(width),
            theme_digest: theme.digest(),
        }
    }

    /// The file name its page and snapshot are written under.
    fn file_stem(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }
}

/// A page's snapshot, decoded.
#[derive(Debug, Clone)]
pub struct RenderedHtmlSurface {
    /// The 2x snapshot.
    pub pixels: Pixels,
    /// Its width in points (the width bucket).
    pub width_pt: f32,
    /// Its height in points: the page's, within `[80, 2000]`.
    pub height_pt: f32,
    /// The themed page it was taken of.
    pub html_path: PathBuf,
}

/// Where a page's snapshot is.
#[derive(Debug, Clone)]
pub enum HtmlRenderState {
    /// Downloading or rendering.
    Pending,
    /// Drawn.
    Ready(RenderedHtmlSurface),
    /// Why it could not be drawn.
    Failed(String),
    /// Nothing draws pages here; it can still be opened.
    Unavailable,
}

/// What [`HtmlRenderEngine::open_interactive`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractiveOpen {
    /// The helper is opening the live page in its own window.
    Opening,
    /// No helper: open this themed page with `Tx::open_path`.
    OpenPath(PathBuf),
    /// The page is not on disk (yet).
    Unavailable,
}

struct Entry {
    state: HtmlRenderState,
    theme: Arc<HtmlRenderTheme>,
    /// The themed page, once written.
    html: Option<PathBuf>,
    /// The clock tick it was last asked for at.
    used: u64,
    /// Its snapshot's decoded size.
    bytes: usize,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<HtmlRenderCacheKey, Entry>,
    clock: u64,
    /// Bumped by [`HtmlRenderEngine::clear`], so work for the previous server never lands.
    generation: u64,
    bytes: usize,
    /// Files of forgotten pages, removed by the worker.
    trash: Vec<PathBuf>,
}

impl Cache {
    /// `key`'s entry, marked as just used.
    fn touch(&mut self, key: &HtmlRenderCacheKey) -> Option<&Entry> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.used = clock;
        Some(entry)
    }

    /// Adds `key`, first forgetting the least recently used pages past [`CACHE_CAPACITY`].
    fn insert(
        &mut self,
        key: HtmlRenderCacheKey,
        state: HtmlRenderState,
        theme: Arc<HtmlRenderTheme>,
    ) {
        while self.entries.len() >= CACHE_CAPACITY && self.evict_lru(&key) {}
        self.clock += 1;
        let entry = Entry {
            state,
            theme,
            html: None,
            used: self.clock,
            bytes: 0,
        };
        self.entries.insert(key, entry);
    }

    /// Sets `key`'s state, when it is still kept in `generation`, then forgets the least
    /// recently used other pages while snapshots exceed [`CACHE_MAX_BYTES`].
    fn settle(
        &mut self,
        key: &HtmlRenderCacheKey,
        generation: u64,
        state: HtmlRenderState,
        bytes: usize,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        let previous = std::mem::replace(&mut entry.bytes, bytes);
        entry.state = state;
        self.bytes = self.bytes - previous + bytes;
        while self.bytes > CACHE_MAX_BYTES && self.evict_lru(key) {}
        true
    }

    /// Forgets the least recently used page other than `keep`; `false` when there is none.
    fn evict_lru(&mut self, keep: &HtmlRenderCacheKey) -> bool {
        let Some(oldest) = self
            .entries
            .iter()
            .filter(|(key, _)| *key != keep)
            .min_by_key(|(_, entry)| entry.used)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        if let Some(entry) = self.entries.remove(&oldest) {
            self.bytes -= entry.bytes;
            self.trash.extend(entry.html);
        }
        true
    }

    /// `key`'s entry, when it is still kept in `generation`.
    fn live(&mut self, key: &HtmlRenderCacheKey, generation: u64) -> Option<&mut Entry> {
        (self.generation == generation)
            .then(|| self.entries.get_mut(key))
            .flatten()
    }
}

struct Shared {
    cache: Mutex<Cache>,
    waker: Waker,
    shutdown: AtomicBool,
    /// The helper could not be started, so pages open in the browser.
    helper_broken: AtomicBool,
}

impl Shared {
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

enum Job {
    Render {
        key: HtmlRenderCacheKey,
        generation: u64,
    },
    Prepare {
        key: HtmlRenderCacheKey,
        generation: u64,
    },
    Open {
        key: HtmlRenderCacheKey,
        title: String,
        generation: u64,
    },
}

/// The window's inline pages: snapshots taken off the UI thread, kept in a bounded LRU, and
/// the live page opened on request. Dropping it closes the helper (its stdin reaches EOF) and
/// removes its temporary folder.
pub struct HtmlRenderEngine {
    shared: Arc<Shared>,
    jobs: Option<mpsc::Sender<Job>>,
    rasterizes: bool,
    dir: PathBuf,
    finished: Option<mpsc::Receiver<()>>,
}

/// The helper to use: [`HELPER_ENV`] when set, else [`HELPER_NAME`] beside the executable;
/// `None` when that file does not exist (any platform without the helper).
#[must_use]
pub fn locate_helper() -> Option<PathBuf> {
    helper_candidate(std::env::var_os(HELPER_ENV), std::env::current_exe().ok())
        .filter(|path| path.is_file())
}

fn helper_candidate(env: Option<OsString>, exe: Option<PathBuf>) -> Option<PathBuf> {
    env.filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(exe?.parent()?.join(HELPER_NAME)))
}

impl HtmlRenderEngine {
    /// Pages read through `source` (attachment id to bytes, called off the UI thread) and drawn
    /// by the helper [`locate_helper`] finds; `waker` redraws the window when one lands.
    pub fn new(source: Arc<Source>, waker: Waker) -> Self {
        Self::with_helper(locate_helper(), source, waker)
    }

    /// [`Self::new`] drawing with `helper`, or with nothing (every page `Unavailable`).
    pub fn with_helper(helper: Option<PathBuf>, source: Arc<Source>, waker: Waker) -> Self {
        let shared = Arc::new(Shared {
            cache: Mutex::default(),
            waker,
            shutdown: AtomicBool::new(false),
            helper_broken: AtomicBool::new(false),
        });
        let rasterizes = helper.is_some();
        let dir = match tempfile::Builder::new().prefix("r3-html-render-").tempdir() {
            Ok(dir) => dir,
            Err(error) => {
                tracing::warn!(%error, "no temporary folder for inline pages");
                return Self {
                    shared,
                    jobs: None,
                    rasterizes,
                    dir: PathBuf::new(),
                    finished: None,
                };
            }
        };
        let path = dir.path().to_path_buf();
        let (jobs, queue) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let worker = Worker {
            shared: Arc::clone(&shared),
            source,
            helper_path: helper,
            dir,
            helper: None,
            next_id: 0,
            images: ImageCache::new(Arc::new(|| {})),
        };
        // A worker that never started drops itself and its folder with the closure.
        let spawned = std::thread::Builder::new()
            .name("r3-html-render".into())
            .spawn(move || {
                worker.run(&queue);
                let _ = done.send(());
            });
        let started = spawned.is_ok();
        Self {
            shared,
            jobs: started.then_some(jobs),
            rasterizes,
            dir: path,
            finished: started.then_some(finished),
        }
    }

    /// Whether pages are drawn here (a helper was found).
    #[must_use]
    pub fn rasterizes(&self) -> bool {
        self.rasterizes
    }

    /// The temporary folder pages and snapshots are written to.
    #[must_use]
    pub fn temp_dir(&self) -> &Path {
        &self.dir
    }

    /// `key`'s snapshot, asking for it in `theme` the first time; marks it as just used.
    pub fn request(&self, key: &HtmlRenderCacheKey, theme: &HtmlRenderTheme) -> HtmlRenderState {
        let mut cache = self.shared.cache();
        if let Some(entry) = cache.touch(key) {
            return entry.state.clone();
        }
        let Some(jobs) = &self.jobs else {
            return HtmlRenderState::Failed("Inline pages could not start.".into());
        };
        let state = if self.rasterizes {
            HtmlRenderState::Pending
        } else {
            HtmlRenderState::Unavailable
        };
        cache.insert(key.clone(), state.clone(), Arc::new(theme.clone()));
        let generation = cache.generation;
        drop(cache);
        let key = key.clone();
        let job = if self.rasterizes {
            Job::Render { key, generation }
        } else {
            Job::Prepare { key, generation }
        };
        if jobs.send(job).is_err() {
            return HtmlRenderState::Failed("Inline pages stopped.".into());
        }
        state
    }

    /// Asks again for a snapshot that failed.
    pub fn retry(&self, key: &HtmlRenderCacheKey) {
        let mut cache = self.shared.cache();
        let generation = cache.generation;
        let Some(entry) = cache.live(key, generation) else {
            return;
        };
        if !matches!(entry.state, HtmlRenderState::Failed(_)) || !self.rasterizes {
            return;
        }
        entry.state = HtmlRenderState::Pending;
        drop(cache);
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Job::Render {
                key: key.clone(),
                generation,
            });
        }
    }

    /// Opens `key`'s live page, titled `title`: in the helper's window when there is one, else
    /// answers the themed page for the caller to open with `Tx::open_path`.
    pub fn open_interactive(&self, key: &HtmlRenderCacheKey, title: &str) -> InteractiveOpen {
        let cache = self.shared.cache();
        let Some(entry) = cache.entries.get(key) else {
            return InteractiveOpen::Unavailable;
        };
        let helper = self.rasterizes && !self.shared.helper_broken.load(Ordering::Acquire);
        if let Some(jobs) = self.jobs.as_ref().filter(|_| helper) {
            let job = Job::Open {
                key: key.clone(),
                title: title.to_owned(),
                generation: cache.generation,
            };
            if jobs.send(job).is_ok() {
                return InteractiveOpen::Opening;
            }
        }
        entry
            .html
            .clone()
            .map_or(InteractiveOpen::Unavailable, InteractiveOpen::OpenPath)
    }

    /// Forgets every page, for a switch to another server, whose attachments differ.
    pub fn clear(&self) {
        let mut cache = self.shared.cache();
        cache.generation += 1;
        let entries = std::mem::take(&mut cache.entries);
        cache
            .trash
            .extend(entries.into_values().filter_map(|entry| entry.html));
        cache.bytes = 0;
    }
}

impl Drop for HtmlRenderEngine {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.jobs.take();
        if let Some(finished) = self.finished.take() {
            let _ = finished.recv_timeout(DROP_WAIT);
        }
    }
}

/// Why a job ended without its result.
enum Miss {
    /// The page was forgotten while the job waited.
    Stale,
    Failed(String),
}

impl From<String> for Miss {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

struct Worker {
    shared: Arc<Shared>,
    source: Arc<Source>,
    helper_path: Option<PathBuf>,
    /// Removed when the worker ends.
    dir: tempfile::TempDir,
    helper: Option<Helper>,
    next_id: u64,
    images: ImageCache,
}

impl Worker {
    fn run(mut self, queue: &mpsc::Receiver<Job>) {
        for job in queue {
            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            let trash = std::mem::take(&mut self.shared.cache().trash);
            for path in trash {
                let _ = std::fs::remove_file(path);
            }
            match job {
                Job::Render { key, generation } => self.render(&key, generation),
                Job::Prepare { key, generation } => {
                    if self.prepare(&key, generation).is_ok() {
                        (self.shared.waker)();
                    }
                }
                Job::Open {
                    key,
                    title,
                    generation,
                } => {
                    if let Err(Miss::Failed(reason)) = self.open(&key, &title, generation) {
                        tracing::warn!(%reason, "could not open the live page");
                    }
                }
            }
        }
        // The helper quits once its stdin closes.
        self.helper = None;
    }

    fn render(&mut self, key: &HtmlRenderCacheKey, generation: u64) {
        let (state, bytes) = match self.snapshot(key, generation) {
            Ok(surface) => {
                let (width, height) = surface.pixels.size();
                let bytes =
                    usize::try_from(u64::from(width) * u64::from(height) * 4).unwrap_or(usize::MAX);
                (HtmlRenderState::Ready(surface), bytes)
            }
            Err(Miss::Failed(reason)) => (HtmlRenderState::Failed(reason), 0),
            Err(Miss::Stale) => return,
        };
        if self.shared.cache().settle(key, generation, state, bytes) {
            (self.shared.waker)();
        }
    }

    fn snapshot(
        &mut self,
        key: &HtmlRenderCacheKey,
        generation: u64,
    ) -> Result<RenderedHtmlSurface, Miss> {
        let pending = self
            .shared
            .cache()
            .live(key, generation)
            .is_some_and(|entry| matches!(entry.state, HtmlRenderState::Pending));
        if !pending {
            return Err(Miss::Stale);
        }
        let html_path = self.prepare(key, generation)?;
        let png_path = self.dir.path().join(format!("{}.png", key.file_stem()));
        self.call(
            json!({
                "op": "render",
                "htmlPath": html_path.to_string_lossy(),
                "width": key.width_bucket,
                "maxHeight": HTML_RENDER_MAX_HEIGHT,
                "scale": RENDER_SCALE,
                "outPngPath": png_path.to_string_lossy(),
            }),
            RENDER_TIMEOUT,
        )?;
        let png = std::fs::read(&png_path)
            .map_err(|error| format!("The page's snapshot could not be read: {error}"))?;
        let _ = std::fs::remove_file(&png_path);
        let image = self.images.load(png);
        let [width, height] = image
            .wait()
            .map_err(|error| format!("The page's snapshot could not be decoded: {error}"))?;
        let points = |pixels: u32| {
            u16::try_from(pixels)
                .map(|pixels| f32::from(pixels) / RENDER_SCALE)
                .map_err(|_| "The page's snapshot is too large.".to_owned())
        };
        Ok(RenderedHtmlSurface {
            pixels: image.pixels().clone(),
            width_pt: points(width)?,
            height_pt: points(height)?,
            html_path,
        })
    }

    /// Writes `key`'s page in its theme, once; answers where it is.
    fn prepare(&mut self, key: &HtmlRenderCacheKey, generation: u64) -> Result<PathBuf, Miss> {
        let theme = {
            let mut cache = self.shared.cache();
            let entry = cache.live(key, generation).ok_or(Miss::Stale)?;
            if let Some(path) = &entry.html {
                return Ok(path.clone());
            }
            Arc::clone(&entry.theme)
        };
        let bytes = (self.source)(&key.attachment_id)
            .ok_or_else(|| "The page could not be downloaded.".to_owned())?;
        let html = inject_theme_variables(
            &String::from_utf8_lossy(&bytes),
            &theme.css(),
            theme.appearance,
        );
        let path = self.dir.path().join(format!("{}.html", key.file_stem()));
        std::fs::write(&path, html)
            .map_err(|error| format!("The page could not be saved: {error}"))?;
        if let Some(entry) = self.shared.cache().live(key, generation) {
            entry.html = Some(path.clone());
            return Ok(path);
        }
        let _ = std::fs::remove_file(&path);
        Err(Miss::Stale)
    }

    fn open(&mut self, key: &HtmlRenderCacheKey, title: &str, generation: u64) -> Result<(), Miss> {
        let html_path = self.prepare(key, generation)?;
        let (width, height) = INTERACTIVE_SIZE;
        self.call(
            json!({
                "op": "open_interactive",
                "htmlPath": html_path.to_string_lossy(),
                "title": title,
                "width": width,
                "height": height,
            }),
            OPEN_TIMEOUT,
        )?;
        Ok(())
    }

    /// Sends `request` (its `id` added) to the helper, starting it the first time, and answers
    /// its reply; a helper that stops or hangs is closed, to start afresh for the next page.
    fn call(&mut self, mut request: Value, timeout: Duration) -> Result<Value, Miss> {
        if self.helper.is_none() {
            let Some(path) = &self.helper_path else {
                return Err(Miss::Failed("Nothing draws pages here.".into()));
            };
            match Helper::spawn(path) {
                Ok(helper) => {
                    self.shared.helper_broken.store(false, Ordering::Release);
                    self.helper = Some(helper);
                }
                Err(error) => {
                    self.shared.helper_broken.store(true, Ordering::Release);
                    return Err(Miss::Failed(format!(
                        "The page renderer could not start: {error}"
                    )));
                }
            }
        }
        self.next_id += 1;
        if let Some(fields) = request.as_object_mut() {
            fields.insert("id".into(), Value::from(self.next_id));
        }
        let Some(helper) = self.helper.as_mut() else {
            return Err(Miss::Stale);
        };
        match helper.call(self.next_id, &request, timeout, &self.shared.shutdown) {
            Ok(reply) => Ok(reply),
            Err(HelperError::Refused(reason)) => Err(Miss::Failed(reason)),
            Err(HelperError::Lost(reason)) => {
                self.helper = None;
                Err(Miss::Failed(reason))
            }
        }
    }
}

enum HelperError {
    /// The helper answered `ok: false`.
    Refused(String),
    /// The helper stopped, hung, or the engine is shutting down.
    Lost(String),
}

/// The running `r3-webkit-helper`: requests go to its stdin, and a reader thread passes each
/// reply line on. Dropping it closes its stdin and waits briefly for it to quit, then kills it.
struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: mpsc::Receiver<Value>,
}

impl Helper {
    fn spawn(path: &Path) -> std::io::Result<Self> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (tx, replies) = mpsc::channel();
        let reader = stdout.map(|stdout| {
            std::thread::Builder::new()
                .name("r3-webkit-helper-replies".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        if tx.send(reply).is_err() {
                            break;
                        }
                    }
                })
        });
        let helper = Self {
            child,
            stdin,
            replies,
        };
        match reader {
            Some(Ok(_)) if helper.stdin.is_some() => Ok(helper),
            Some(Err(error)) => Err(error),
            _ => Err(std::io::Error::other("the helper's pipes did not open")),
        }
    }

    fn call(
        &mut self,
        id: u64,
        request: &Value,
        timeout: Duration,
        shutdown: &AtomicBool,
    ) -> Result<Value, HelperError> {
        let stopped = || HelperError::Lost("The page renderer stopped.".into());
        let stdin = self.stdin.as_mut().ok_or_else(stopped)?;
        let mut line = request.to_string();
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| stopped())?;
        let deadline = Instant::now() + timeout;
        loop {
            if shutdown.load(Ordering::Acquire) {
                return Err(HelperError::Lost("Inline pages are closing.".into()));
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or_else(|| HelperError::Lost("The page took too long to render.".into()))?;
            match self.replies.recv_timeout(left.min(SHUTDOWN_POLL)) {
                Ok(reply) if reply.get("id").and_then(Value::as_u64) == Some(id) => {
                    if reply.get("ok") == Some(&Value::Bool(true)) {
                        return Ok(reply);
                    }
                    let reason = reply
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("The page could not be rendered.");
                    return Err(HelperError::Refused(reason.to_owned()));
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(stopped()),
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::theme::ThemePreset;

    fn theme(dark: bool) -> HtmlRenderTheme {
        HtmlRenderTheme::new(&ThemePreset::T3Code.colors(dark), dark)
    }

    fn variable<'a>(theme: &'a HtmlRenderTheme, name: &str) -> &'a str {
        theme
            .variables
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, value)| value.as_str())
            .expect(name)
    }

    #[test]
    fn the_theme_sets_every_variable_the_web_does_in_its_order() {
        let names: Vec<&str> = theme(true)
            .variables
            .iter()
            .map(|(name, _)| *name)
            .collect();
        // `Object.keys(htmlRenderTheme(...).variables)` from packages/shared.
        let web = "--background,--foreground,--muted,--muted-foreground,--card,--card-foreground,--popover,--popover-foreground,--secondary,--secondary-foreground,--border,--input,--ring,--primary,--primary-foreground,--accent,--accent-foreground,--accent-surface,--accent-surface-foreground,--destructive,--destructive-foreground,--destructive-surface,--warning,--warning-foreground,--warning-surface,--success,--success-foreground,--info,--info-foreground,--code-background,--code-foreground,--chart-1,--chart-2,--chart-3,--chart-4,--chart-5,--chart-6,--radius,--font-sans,--font-mono";
        assert_eq!(names.join(","), web);
        let (dark, light) = (theme(true), theme(false));
        assert_eq!((dark.appearance, light.appearance), ("dark", "light"));
        let colors = ThemePreset::T3Code.colors(true);
        assert_eq!(variable(&dark, "--background"), css_hex(colors.canvas));
        assert_eq!(variable(&dark, "--chart-1"), variable(&dark, "--accent"));
        assert_eq!(
            (variable(&dark, "--chart-2"), variable(&light, "--chart-2")),
            ("#2dd4bf", "#0d9488")
        );
        let css = dark.css();
        assert!(css.starts_with(&format!("--background:{};", css_hex(colors.canvas))));
        assert!(
            css.contains(&format!("--font-mono:{DEFAULT_MONO};")),
            "{css}"
        );
        assert_ne!(dark.digest(), light.digest());
        assert_eq!(dark.digest(), theme(true).digest());
    }

    #[test]
    fn a_faint_accent_moves_toward_three_to_one_on_the_canvas() {
        // `htmlRenderTheme(...)["--accent"]` from packages/shared for each pair.
        for (accent, canvas, web) in [
            ("#222222", "#000000", "#646464"),
            ("#eeeeee", "#ffffff", "#8f8f8f"),
            ("#ffff00", "#fcfcfc", "#8c8c00"),
            ("#346bf1", "#0a0a0a", "#346bf1"),
            ("#22222280", "#000000", "#22222280"),
        ] {
            assert_eq!(
                graphic_color_on(accent, canvas),
                web,
                "case {accent} on {canvas}"
            );
        }
        let mut faint = ThemePreset::T3Code.colors(true);
        faint.accent = faint.canvas;
        let themed = HtmlRenderTheme::new(&faint, true);
        assert_ne!(variable(&themed, "--accent"), css_hex(faint.canvas));
        assert_ne!(
            themed.digest(),
            theme(true).digest(),
            "a theme edit is a new key"
        );
    }

    const CSS: &str = "--background:#fff;";

    #[test]
    fn the_theme_goes_ahead_of_the_pages_own_head() {
        let html = "<!doctype html><html><head><style>:root{--background:red}</style></head><body>x</body></html>";
        let themed = inject_theme_variables(html, CSS, "light");
        let sheet = themed.find(r#"<style id="t3-theme">"#).expect("the sheet");
        assert!(sheet > themed.find("<head>").expect("head"));
        assert!(
            sheet
                < themed
                    .find(":root{--background:red}")
                    .expect("the page's rule")
        );
        assert!(themed.contains(r#"<meta charset="utf-8">"#));
        assert!(themed.contains(r#"name="viewport""#));
        assert!(themed.contains(":root{color-scheme:light;--background:#fff;}html{box-sizing"));
        assert!(themed.ends_with("<body>x</body></html>"));
    }

    #[test]
    fn fragments_get_a_head_and_keep_their_meta_tags() {
        let fragment = r#"<meta charset="utf-8"><meta data-if="a<b" name="viewport" content="width=device-width"><p>hi</p>"#;
        let themed = inject_theme_variables(fragment, CSS, "dark");
        assert!(themed.starts_with("<!doctype html><head>"));
        assert_eq!(themed.matches("charset").count(), 1);
        assert_eq!(themed.matches(r#"name="viewport""#).count(), 1);
        assert!(themed.ends_with("<p>hi</p>"));
        let decoys = "<!-- <head> --><script>'<head>'</script><template><head></template><header>x</header><p>café 📈</p>";
        let themed = inject_theme_variables(decoys, CSS, "dark");
        assert!(themed.starts_with("<!doctype html><head><meta charset"));
        assert!(themed.ends_with(decoys), "inert heads are left alone");
        let html = inject_theme_variables(r#"<html lang="en"><body>x</body></html>"#, CSS, "x");
        assert!(html.starts_with(r#"<html lang="en"><head><meta charset"#));
        assert!(
            html.contains("color-scheme:dark;"),
            "anything but light is dark"
        );
        let doctype = inject_theme_variables("  <!DOCTYPE html>\n<div>x</div>", CSS, "light");
        assert!(doctype.starts_with("  <!DOCTYPE html><head><meta charset"));
        assert!(doctype.ends_with("</head>\n<div>x</div>"));
    }

    #[test]
    fn a_published_pages_theme_sheet_is_rewritten_in_place() {
        let page = concat!(
            r#"<!doctype html><html><head><meta charset="utf-8">"#,
            r#"<style id="t3-theme">:root{color-scheme:dark;--background:#000}html{padding:8px}</style>"#,
            r#"<script>var s=document.getElementById("t3-theme")</script></head><body>x</body></html>"#,
        );
        let themed = inject_theme_variables(page, CSS, "light");
        assert_eq!(themed.matches(r#"id="t3-theme""#).count(), 1, "one sheet");
        assert_eq!(themed.matches("<style").count(), 1);
        assert!(!themed.contains("--background:#000}"));
        assert!(themed.contains(
            r#"<style id="t3-theme">:root{color-scheme:light;--background:#fff;}html{box-sizing"#
        ));
        assert!(themed.contains(r#"<script>var s=document.getElementById("t3-theme")</script>"#));
        assert_eq!(themed.matches("<meta").count(), 1, "nothing else is added");
    }

    #[test]
    fn theme_css_cannot_close_the_sheet() {
        let themed = inject_theme_variables(
            "<p>x</p>",
            "--x:1;}</style><script>alert(1)</script>",
            "dark",
        );
        assert_eq!(themed.matches("</style>").count(), 1);
        assert!(!themed.contains("<script>"));
    }

    #[test]
    fn widths_round_down_to_sixteen_point_buckets() {
        for (width, bucket) in [
            (728.0, 720),
            (735.9, 720),
            (736.0, 736),
            (16.0, 16),
            (15.9, 16),
            (0.0, 16),
            (-4.0, 16),
            (f32::NAN, 16),
            (2048.0, 2048),
            (1e6, 2048),
            (f32::INFINITY, 2048),
        ] {
            assert_eq!(width_bucket(width), bucket, "case {width}");
        }
        let dark = theme(true);
        let key = HtmlRenderCacheKey::new("a", 728.0, &dark);
        assert_eq!(
            key,
            HtmlRenderCacheKey::new("a", 731.5, &dark),
            "a micro-resize"
        );
        assert_ne!(key, HtmlRenderCacheKey::new("a", 744.0, &dark));
        assert_ne!(key, HtmlRenderCacheKey::new("a", 728.0, &theme(false)));
        assert_ne!(key, HtmlRenderCacheKey::new("b", 728.0, &dark));
    }

    fn key(index: usize) -> HtmlRenderCacheKey {
        HtmlRenderCacheKey {
            attachment_id: format!("page-{index}"),
            width_bucket: 720,
            theme_digest: 1,
        }
    }

    #[test]
    fn the_cache_forgets_the_least_recently_used_page_past_64() {
        let mut cache = Cache::default();
        let theme = Arc::new(theme(true));
        for index in 0..CACHE_CAPACITY {
            cache.insert(key(index), HtmlRenderState::Pending, Arc::clone(&theme));
            if let Some(entry) = cache.live(&key(index), 0) {
                entry.html = Some(format!("/tmp/{index}.html").into());
            }
        }
        assert!(cache.touch(&key(0)).is_some());
        cache.insert(
            key(CACHE_CAPACITY),
            HtmlRenderState::Pending,
            Arc::clone(&theme),
        );
        assert_eq!(cache.entries.len(), CACHE_CAPACITY);
        assert!(cache.entries.contains_key(&key(0)), "just used");
        assert!(!cache.entries.contains_key(&key(1)), "least recently used");
        assert_eq!(cache.trash, [PathBuf::from("/tmp/1.html")]);
    }

    #[test]
    fn snapshots_past_the_byte_budget_forget_older_pages() {
        let mut cache = Cache::default();
        let theme = Arc::new(theme(true));
        let half = CACHE_MAX_BYTES / 2 + 1;
        for index in 0..3 {
            cache.insert(key(index), HtmlRenderState::Pending, Arc::clone(&theme));
        }
        let ready = || {
            HtmlRenderState::Ready(RenderedHtmlSurface {
                pixels: Pixels::new(),
                width_pt: 720.0,
                height_pt: 400.0,
                html_path: PathBuf::new(),
            })
        };
        assert!(cache.settle(&key(0), 0, ready(), half));
        assert!(cache.settle(&key(1), 0, ready(), half));
        assert!(!cache.entries.contains_key(&key(0)), "over budget");
        assert_eq!(cache.bytes, half);
        assert!(
            !cache.settle(&key(2), 1, ready(), half),
            "an older generation"
        );
    }

    #[test]
    fn the_helper_is_named_by_env_then_found_beside_the_app() {
        let exe = PathBuf::from("/Applications/R3.app/Contents/MacOS/R3");
        assert_eq!(
            helper_candidate(Some("/opt/helper".into()), Some(exe.clone())),
            Some(PathBuf::from("/opt/helper"))
        );
        assert_eq!(
            helper_candidate(Some(OsString::new()), Some(exe)),
            Some(PathBuf::from(
                "/Applications/R3.app/Contents/MacOS/r3-webkit-helper"
            ))
        );
        assert_eq!(helper_candidate(None, None), None);
    }

    /// A waker that reports each wake, and the end that hears them.
    fn wakes() -> (Waker, mpsc::Receiver<()>) {
        let (wake, woken) = mpsc::channel();
        (
            Arc::new(move || {
                let _ = wake.send(());
            }),
            woken,
        )
    }

    /// `key`'s state once it is no longer pending, waiting on the worker's wakes.
    fn settled(
        engine: &HtmlRenderEngine,
        key: &HtmlRenderCacheKey,
        theme: &HtmlRenderTheme,
        woken: &mpsc::Receiver<()>,
    ) -> HtmlRenderState {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let state = engine.request(key, theme);
            if !matches!(state, HtmlRenderState::Pending) {
                return state;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            woken
                .recv_timeout(left)
                .expect("the worker wakes the window");
        }
    }

    fn page_source() -> Arc<Source> {
        Arc::new(|id: &str| (id == "page").then(|| "<p>café</p>".as_bytes().to_vec()))
    }

    #[test]
    fn without_a_helper_pages_are_unavailable_and_open_in_the_browser() {
        let (waker, woken) = wakes();
        let engine = HtmlRenderEngine::with_helper(None, page_source(), waker);
        assert!(!engine.rasterizes());
        let light = theme(false);
        let key = HtmlRenderCacheKey::new("page", 728.0, &light);
        assert!(matches!(
            engine.request(&key, &light),
            HtmlRenderState::Unavailable
        ));
        woken
            .recv_timeout(Duration::from_secs(30))
            .expect("the page is written");
        let open = engine.open_interactive(&key, "Chart");
        let InteractiveOpen::OpenPath(path) = open else {
            panic!("{open:?}");
        };
        let html = std::fs::read_to_string(&path).expect("the themed page");
        assert!(html.starts_with(r#"<!doctype html><head><meta charset="utf-8">"#));
        assert!(html.contains(&format!(
            "color-scheme:light;--background:{};",
            variable(&light, "--background")
        )));
        assert!(html.ends_with("<p>café</p>"));
        let unknown = HtmlRenderCacheKey::new("other", 728.0, &light);
        assert_eq!(
            engine.open_interactive(&unknown, "x"),
            InteractiveOpen::Unavailable
        );
        let dir = engine.temp_dir().to_path_buf();
        assert!(dir.is_dir());
        drop(engine);
        assert!(!dir.exists(), "the temporary folder goes with the engine");
    }

    #[test]
    fn a_page_that_cannot_be_read_or_drawn_fails_and_can_retry() {
        let (waker, woken) = wakes();
        let missing = PathBuf::from("/nonexistent/r3-webkit-helper");
        let engine = HtmlRenderEngine::with_helper(Some(missing), page_source(), waker);
        let dark = theme(true);
        let gone = HtmlRenderCacheKey::new("gone", 728.0, &dark);
        assert!(matches!(
            engine.request(&gone, &dark),
            HtmlRenderState::Pending
        ));
        let state = settled(&engine, &gone, &dark, &woken);
        assert!(
            matches!(&state, HtmlRenderState::Failed(reason) if reason == "The page could not be downloaded."),
            "{state:?}"
        );
        let key = HtmlRenderCacheKey::new("page", 728.0, &dark);
        let state = settled(&engine, &key, &dark, &woken);
        assert!(
            matches!(&state, HtmlRenderState::Failed(reason) if reason.starts_with("The page renderer could not start")),
            "{state:?}"
        );
        assert!(
            matches!(
                engine.open_interactive(&key, "Chart"),
                InteractiveOpen::OpenPath(_)
            ),
            "a helper that cannot start falls back to the browser"
        );
        while woken.try_recv().is_ok() {}
        engine.retry(&key);
        woken
            .recv_timeout(Duration::from_secs(30))
            .expect("the retry runs again");
        assert!(matches!(
            engine.request(&key, &dark),
            HtmlRenderState::Failed(_)
        ));
        engine.clear();
        assert!(
            matches!(engine.request(&key, &dark), HtmlRenderState::Pending),
            "forgotten"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_renders_opens_and_quits_when_its_stdin_closes() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = tempfile::tempdir().expect("a scratch folder");
        let rgba: Vec<u8> = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255; 4],
        ]
        .repeat(2)
        .concat();
        let png = rune::FramePixels {
            width: 4,
            height: 2,
            scale: 2.0,
            rgba: rgba.clone().into(),
        }
        .to_png()
        .expect("a PNG");
        let fixture = scratch.path().join("snapshot.png");
        std::fs::write(&fixture, png).expect("the fixture");
        let log = scratch.path().join("requests.log");
        let helper = scratch.path().join("fake-helper");
        // Answers each NDJSON request as r3-webkit-helper does, with the fixture as every snapshot.
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{log}'
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  op=$(printf '%s\n' "$line" | sed -n 's/.*"op":"\([a-z_]*\)".*/\1/p')
  case "$op" in
    render)
      out=$(printf '%s\n' "$line" | sed -n 's/.*"outPngPath":"\([^"]*\)".*/\1/p')
      cp '{fixture}' "$out"
      printf '{{"id":%s,"ok":true,"width":2,"height":1,"pngPath":"%s"}}\n' "$id" "$out" ;;
    open_interactive) printf '{{"id":%s,"ok":true}}\n' "$id" ;;
    *) printf '{{"id":%s,"ok":false,"error":"unknown op"}}\n' "$id" ;;
  esac
done
echo eof >> '{log}'
"#,
            log = log.display(),
            fixture = fixture.display(),
        );
        std::fs::write(&helper, script).expect("the fake helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755))
            .expect("executable");

        let (waker, woken) = wakes();
        let engine = HtmlRenderEngine::with_helper(Some(helper), page_source(), waker);
        let dark = theme(true);
        let key = HtmlRenderCacheKey::new("page", 728.0, &dark);
        assert!(matches!(
            engine.request(&key, &dark),
            HtmlRenderState::Pending
        ));
        let state = settled(&engine, &key, &dark, &woken);
        let HtmlRenderState::Ready(surface) = state else {
            panic!("{state:?}");
        };
        assert_eq!(surface.pixels.size(), (4, 2), "the 2x snapshot");
        assert_eq!((surface.width_pt, surface.height_pt), (2.0, 1.0));
        let (_, _, decoded) = surface.pixels.to_rgba().expect("decoded pixels");
        assert_eq!(decoded, rgba);
        let html = std::fs::read_to_string(&surface.html_path).expect("the themed page");
        assert!(html.contains("color-scheme:dark;"));

        assert_eq!(
            engine.open_interactive(&key, "Chart"),
            InteractiveOpen::Opening
        );
        // Jobs run in order, so the open has reached the helper once this lands.
        let wider = HtmlRenderCacheKey::new("page", 1000.0, &dark);
        assert!(matches!(
            settled(&engine, &wider, &dark, &woken),
            HtmlRenderState::Ready(_)
        ));
        let dir = engine.temp_dir().to_path_buf();
        drop(engine);
        assert!(!dir.exists(), "the temporary folder goes with the engine");

        let requests = std::fs::read_to_string(&log).expect("the helper's log");
        let lines: Vec<&str> = requests.lines().collect();
        assert_eq!(lines.len(), 4, "{requests}");
        assert!(
            lines[0].starts_with(r#"{"op":"render","htmlPath":""#),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains(r#""width":720,"maxHeight":2000.0,"scale":2.0"#));
        assert!(lines[1].contains(r#""op":"open_interactive""#));
        assert!(lines[1].contains(r#""title":"Chart","width":960,"height":720"#));
        assert!(lines[2].contains(r#""width":992"#));
        assert_eq!(lines[3], "eof", "the helper saw EOF and quit by itself");
    }
}
