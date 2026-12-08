//! The MCP panel: the configured servers, how each is reached and doing, and the tools each one
//! offers, searchable across servers.

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;

use rune::{Cursor, Curve, Easing, El, ScrollSpec, TextEdit, col, el, row, text};

use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{
    self, Badge, Bind, LOCK, PLUG, SERVER, Tone, action_button, badge, banner, dot, dot_badge,
    empty_state, fade, glyph_button, group,
};
use crate::view::{ButtonLook, button_chrome, glyph};
use crate::{icons, motion};

/// How the client reaches a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// A child process speaking over stdin and stdout.
    Stdio,
    /// Streamable HTTP.
    Http,
    /// Server-sent events.
    Sse,
}

impl Transport {
    /// The pill's word.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }
}

/// How a server is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// Enabled, and reachable as far as the server knows.
    Connected,
    /// Reachable but failing, with why.
    Degraded(String),
    /// Turned off.
    Disabled,
}

/// One tool a server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpTool {
    /// The tool's name.
    pub name: String,
    /// What it does, in a sentence.
    pub description: String,
    /// Whether it only reads.
    pub read_only: bool,
}

/// One configured server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// Its configuration id.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// How it is reached.
    pub transport: Transport,
    /// The command line or URL, secrets included (they are redacted when drawn).
    pub endpoint: String,
    /// Whether the project's configuration overrides the user's for it.
    pub project_override: bool,
    /// How it is doing.
    pub health: Health,
    /// The tools it lists.
    pub tools: Vec<McpTool>,
}

/// The counts across every server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Servers configured.
    pub servers: usize,
    /// Servers connected.
    pub connected: usize,
    /// Servers degraded.
    pub degraded: usize,
    /// Servers disabled.
    pub disabled: usize,
    /// Tools the enabled servers list.
    pub tools: usize,
}

/// The panel's model.
#[derive(Debug, Clone, Default)]
pub struct McpPanel {
    /// The configured servers.
    pub servers: Vec<McpServer>,
    /// Servers whose tool catalog is open.
    pub expanded: BTreeSet<String>,
    /// Servers the user closed, which a search leaves closed.
    pub collapsed: BTreeSet<String>,
    /// The tool search.
    pub filter: TextEdit,
    /// Whether the add-server card is open.
    pub adding: bool,
    /// Reloads asked for, by server: each turns the server's reload glyph once more.
    pub reloads: BTreeMap<String, u32>,
}

/// What the panel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAction {
    /// Open or close a server's tool catalog.
    Toggle(String),
    /// Turn a server on or off.
    SetEnabled(String, bool),
    /// Restart a server and list its tools again.
    Reload(String),
    /// Configure a new server.
    AddServer,
}

const SECRET_WORDS: [&str; 9] = [
    "token",
    "key",
    "secret",
    "pass",
    "pwd",
    "auth",
    "bearer",
    "credential",
    "cookie",
];
/// `Authorization` schemes whose next word is the credential.
const AUTH_SCHEMES: [&str; 4] = ["bearer", "basic", "token", "digest"];
const MASK: &str = "••••";

fn secret_name(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_lowercase();
    SECRET_WORDS.iter().any(|word| name.contains(word))
}

fn auth_scheme(word: &str) -> bool {
    AUTH_SCHEMES
        .iter()
        .any(|scheme| word.eq_ignore_ascii_case(scheme))
}

/// The endpoint split into shell words, quotes kept, so `"a b"` and `KEY='a b'` stay one word.
fn shell_words(endpoint: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = None;
    let mut quote = None;
    for (at, character) in endpoint.char_indices() {
        match quote {
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None if character == '"' || character == '\'' => {
                quote = Some(character);
                start.get_or_insert(at);
            }
            None if character.is_whitespace() => {
                if let Some(from) = start.take() {
                    words.push(&endpoint[from..at]);
                }
            }
            None => {
                start.get_or_insert(at);
            }
        }
    }
    if let Some(from) = start {
        words.push(&endpoint[from..]);
    }
    words
}

/// `word` without the quotes around it, and the quote (`""` when bare).
fn unquote(word: &str) -> (&str, &str) {
    for quote in ["\"", "'"] {
        if word.len() >= 2 && word.starts_with(quote) && word.ends_with(quote) {
            return (quote, &word[1..word.len() - 1]);
        }
    }
    ("", word)
}

fn redact_pairs(pairs: &str, redacted: &mut usize) -> String {
    pairs
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) if !value.is_empty() && secret_name(name) => {
                *redacted += 1;
                format!("{name}={MASK}")
            }
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// A URL with its userinfo and secret query and fragment pairs masked. The authority ends at
/// the first `/`, `?` or `#`, so an `@` or `/` in the query is never taken for credentials.
fn redact_url(url: &str, redacted: &mut usize) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let mut shown = format!("{scheme}://");
    match authority.rsplit_once('@') {
        Some((_, host)) => {
            *redacted += 1;
            shown.push_str(MASK);
            shown.push('@');
            shown.push_str(host);
        }
        None => shown.push_str(authority),
    }
    let (tail, fragment) = match tail.split_once('#') {
        Some((tail, fragment)) => (tail, Some(fragment)),
        None => (tail, None),
    };
    match tail.split_once('?') {
        Some((path, query)) => {
            shown.push_str(path);
            shown.push('?');
            shown.push_str(&redact_pairs(query, redacted));
        }
        None => shown.push_str(tail),
    }
    if let Some(fragment) = fragment {
        shown.push('#');
        shown.push_str(&redact_pairs(fragment, redacted));
    }
    Some(shown)
}

/// A quoted header such as `Authorization: Bearer x`, `X-Api-Key: x` or `Bearer x`, masked.
fn redact_header(inner: &str, redacted: &mut usize) -> Option<String> {
    let (first, rest) = inner.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    let named = first.len() > 1 && first.ends_with(':') && secret_name(&first[..first.len() - 1]);
    if named {
        *redacted += 1;
        return Some(match rest.split_once(char::is_whitespace) {
            Some((scheme, _)) if auth_scheme(scheme) => format!("{first} {scheme} {MASK}"),
            _ => format!("{first} {MASK}"),
        });
    }
    if auth_scheme(first) {
        *redacted += 1;
        return Some(format!("{first} {MASK}"));
    }
    None
}

fn redact_word(word: &str, redacted: &mut usize) -> String {
    let (quote, inner) = unquote(word);
    if let Some(shown) = redact_header(inner, redacted) {
        return format!("{quote}{shown}{quote}");
    }
    if let Some((name, value)) = inner.split_once('=')
        && !name.is_empty()
        && !name.contains("://")
        && !name.contains(char::is_whitespace)
    {
        if secret_name(name) && !unquote(value).1.is_empty() {
            *redacted += 1;
            return format!("{quote}{name}={MASK}{quote}");
        }
        return format!("{quote}{name}={}{quote}", redact_word(value, redacted));
    }
    match redact_url(inner, redacted) {
        Some(shown) => format!("{quote}{shown}{quote}"),
        None => word.to_owned(),
    }
}

/// What the previous word says about this one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    Anything,
    /// A secret: after `--token`, `-api-key` or `Bearer`.
    Secret,
    /// A header value: after `Authorization:`.
    HeaderValue,
}

/// `endpoint` with secret-looking values masked, and how many were: `NAME=…` and `--name=…`
/// pairs, the value after a secret flag (`--token x`, `-api-key x`, even a dash-led one),
/// `Authorization: Bearer …` headers bare or quoted, URL userinfo, and secret query and
/// fragment pairs.
#[must_use]
pub fn redact(endpoint: &str) -> (String, usize) {
    let mut redacted = 0;
    let mut expect = Expect::Anything;
    let mut shown = Vec::new();
    for word in shell_words(endpoint) {
        let inner = unquote(word).1;
        match std::mem::replace(&mut expect, Expect::Anything) {
            Expect::Secret if !inner.starts_with("--") => {
                redacted += 1;
                shown.push(MASK.to_owned());
                continue;
            }
            Expect::HeaderValue if auth_scheme(inner) => {
                expect = Expect::Secret;
                shown.push(word.to_owned());
                continue;
            }
            Expect::HeaderValue => {
                redacted += 1;
                shown.push(MASK.to_owned());
                continue;
            }
            _ => {}
        }
        let flag = inner.len() > 1 && inner.starts_with('-') && !inner.contains('=');
        if (flag && secret_name(inner)) || inner.eq_ignore_ascii_case("bearer") {
            expect = Expect::Secret;
            shown.push(word.to_owned());
        } else if inner.len() > 1
            && inner.ends_with(':')
            && !inner.contains(char::is_whitespace)
            && secret_name(&inner[..inner.len() - 1])
        {
            expect = Expect::HeaderValue;
            shown.push(word.to_owned());
        } else {
            shown.push(redact_word(word, &mut redacted));
        }
    }
    (shown.join(" "), redacted)
}

impl McpPanel {
    /// The counts across every server.
    #[must_use]
    pub fn summary(&self) -> Summary {
        let mut summary = Summary {
            servers: self.servers.len(),
            ..Summary::default()
        };
        for server in &self.servers {
            match server.health {
                Health::Connected => summary.connected += 1,
                Health::Degraded(_) => summary.degraded += 1,
                Health::Disabled => summary.disabled += 1,
            }
            if server.health != Health::Disabled {
                summary.tools += server.tools.len();
            }
        }
        summary
    }

    /// A server's tools matching the search (all of them when it matches by name).
    #[must_use]
    pub fn visible_tools<'a>(&self, server: &'a McpServer) -> Vec<&'a McpTool> {
        let needle = parts::query(&self.filter);
        if parts::matches(&needle, &[&server.name]) {
            return server.tools.iter().collect();
        }
        server
            .tools
            .iter()
            .filter(|tool| parts::matches(&needle, &[&tool.name, &tool.description]))
            .collect()
    }

    /// The servers to show: all of them, or those the search finds by name or tool.
    #[must_use]
    pub fn visible_servers(&self) -> Vec<&McpServer> {
        let needle = parts::query(&self.filter);
        self.servers
            .iter()
            .filter(|server| {
                needle.is_empty()
                    || parts::matches(&needle, &[&server.name])
                    || !self.visible_tools(server).is_empty()
            })
            .collect()
    }

    /// Whether a server's catalog shows: opened, or opened by a search, unless the user closed it.
    #[must_use]
    pub fn is_expanded(&self, server: &McpServer) -> bool {
        self.is_open(&server.id)
    }

    fn is_open(&self, id: &str) -> bool {
        !self.collapsed.contains(id)
            && (self.expanded.contains(id) || !parts::query(&self.filter).is_empty())
    }

    /// Applies what the panel handles itself; returns whether the host has work to do.
    pub fn reduce(&mut self, action: &McpAction) -> bool {
        match action {
            McpAction::Toggle(id) => {
                if self.is_open(id) {
                    self.expanded.remove(id);
                    self.collapsed.insert(id.clone());
                } else {
                    self.collapsed.remove(id);
                    self.expanded.insert(id.clone());
                }
                false
            }
            _ => true,
        }
    }
}

fn stat(key: &str, label: &str, value: usize, ink: Option<rune::Color>, palette: &Palette) -> El {
    col()
        .key(format!("mcp/stat/{key}"))
        .grow(1.0)
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .gap(2.0)
        .child(
            text(value.to_string())
                .font(type_::TITLE)
                .color(palette.foreground),
        )
        .child(
            row().gap(6.0).center_y().children(ink.map(dot)).child(
                text(label.to_owned())
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .truncate()
                    .min_w(0.0),
            ),
        )
}

fn summary_bar(summary: Summary, palette: &Palette) -> El {
    let divider = || row().w(1.0).h(32.0).fill(fade(palette.border, 0.5));
    let stats = row()
        .w_full()
        .center_y()
        .child(stat("servers", "Servers", summary.servers, None, palette))
        .child(divider())
        .child(stat(
            "connected",
            "Connected",
            summary.connected,
            Some(palette.success),
            palette,
        ))
        .child(divider())
        .child(stat(
            "degraded",
            "Errors",
            summary.degraded,
            Some(palette.error),
            palette,
        ))
        .child(divider())
        .child(stat(
            "disabled",
            "Disabled",
            summary.disabled,
            Some(palette.muted),
            palette,
        ))
        .child(divider())
        .child(stat("tools", "Tools", summary.tools, None, palette));
    group("mcp/summary".to_owned(), vec![stats], palette)
}

fn health_pill(server: &McpServer, palette: &Palette) -> El {
    let key = Some(format!("mcp/server/{}/health", server.id));
    match &server.health {
        Health::Connected => dot_badge(key, "Connected", palette.success, palette),
        Health::Degraded(_) => dot_badge(key, "Error", palette.error, palette),
        Health::Disabled => dot_badge(key, "Disabled", palette.muted, palette),
    }
}

fn tool_row(server: &McpServer, tool: &McpTool, palette: &Palette) -> El {
    row()
        .key(format!("mcp/server/{}/tool/{}", server.id, tool.name))
        .w_full()
        .min_h(30.0)
        .px(16.0)
        .py(5.0)
        .gap(12.0)
        .center_y()
        .child(
            text(tool.name.clone())
                .font(type_::MONO_SMALL)
                .color(palette.foreground)
                .w(180.0)
                .truncate(),
        )
        .child(
            text(tool.description.clone())
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .child(if tool.read_only {
            badge(None, "Read-only", Badge::Tint(palette.muted), palette)
        } else {
            badge(None, "Writes", Badge::Tint(palette.warning), palette)
        })
}

fn endpoint_line(server: &McpServer, palette: &Palette) -> El {
    let (endpoint, secrets) = redact(&server.endpoint);
    let mut meta = row().w_full().gap(8.0).center_y().child(
        text(endpoint)
            .key(format!("mcp/server/{}/endpoint", server.id))
            .font(type_::MONO_SMALL)
            .color(palette.muted)
            .truncate()
            .grow(1.0)
            .shrink(),
    );
    if secrets > 0 {
        meta = meta.child(
            row()
                .key(format!("mcp/server/{}/redacted", server.id))
                .gap(4.0)
                .center_y()
                .child(glyph(&LOCK, 12.0, palette.secondary))
                .child(
                    text(format!(
                        "{secrets} secret{} hidden",
                        if secrets == 1 { "" } else { "s" }
                    ))
                    .font(type_::SMALL)
                    .color(palette.secondary),
                ),
        );
    }
    meta
}

/// One full turn of the reload glyph per press: the press answers at once, and the turn ends
/// on its own rather than spinning until the server answers.
const RELOAD_TURN: Curve = Curve::tween(0.6, Easing::cubic(0.4, 0.0, 0.2, 1.0));

fn reload_button<S: 'static>(
    server: &McpServer,
    turns: u32,
    bind: Bind<S, McpPanel, McpAction>,
    palette: &Palette,
) -> El {
    #[allow(clippy::cast_precision_loss)] // reason: a count of presses stays far below 2^24.
    let angle = turns as f32 * TAU;
    let id = server.id.clone();
    let control = el()
        .key(format!("mcp/server/{}/reload", server.id))
        .role("button")
        .label(format!("Reload {}", server.name))
        .help("Reload".to_owned())
        .size(metrics::CONTROL_HEIGHT_SM, metrics::CONTROL_HEIGHT_SM)
        .radius(metrics::CONTROL_RADIUS)
        .center()
        .child(
            glyph(&icons::REFRESH, 16.0, palette.icon_muted)
                .rotate(angle)
                .rotate_motion(RELOAD_TURN),
        );
    button_chrome(control, ButtonLook::Ghost, palette)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut S| {
            *(bind.model)(state).reloads.entry(id.clone()).or_default() += 1;
            (bind.dispatch)(state, McpAction::Reload(id.clone()));
        })
}

fn card_title<S: 'static>(
    server: &McpServer,
    turns: u32,
    bind: Bind<S, McpPanel, McpAction>,
    palette: &Palette,
) -> El {
    let enabled = server.health != Health::Disabled;
    let mut name = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(glyph(&SERVER, 16.0, palette.muted).group_color(palette.foreground))
        .child(
            text(server.name.clone())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0),
        )
        .child(badge(
            None,
            server.transport.label(),
            Badge::Outline,
            palette,
        ));
    if server.project_override {
        name = name.child(badge(
            Some(format!("mcp/server/{}/override", server.id)),
            "Project override",
            Badge::Tint(palette.info),
            palette,
        ));
    }
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(name)
        .child(health_pill(server, palette))
        .child(reload_button(server, turns, bind, palette))
        .child(action_button(
            &format!("mcp/server/{}/enabled", server.id),
            if enabled { "Disable" } else { "Enable" },
            ButtonLook::Outline,
            true,
            bind.send(McpAction::SetEnabled(server.id.clone(), !enabled)),
            palette,
        ))
}

fn catalog(server: &McpServer, tools: &[&McpTool], palette: &Palette) -> El {
    let mut catalog = col()
        .key(format!("mcp/server/{}/tools", server.id))
        .w_full()
        .pb(6.0);
    if tools.is_empty() {
        catalog = catalog.child(
            text("This server lists no tools.")
                .font(type_::SMALL)
                .color(palette.muted)
                .px(16.0)
                .py(6.0),
        );
    }
    for tool in tools {
        catalog = catalog.child(tool_row(server, tool, palette));
    }
    catalog
}

fn server_card<S: 'static>(
    model: &McpPanel,
    server: &McpServer,
    bind: Bind<S, McpPanel, McpAction>,
    palette: &Palette,
) -> El {
    let expanded = model.is_expanded(server);
    let enabled = server.health != Health::Disabled;
    let turns = model.reloads.get(&server.id).copied().unwrap_or_default();
    let mut body = col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(6.0)
        .child(card_title(server, turns, bind, palette))
        .child(endpoint_line(server, palette));
    if let Health::Degraded(reason) = &server.health {
        body = body.child(
            text(reason.clone())
                .key(format!("mcp/server/{}/reason", server.id))
                .font(type_::SMALL)
                .color(palette.error)
                .wrap(),
        );
    }
    let tools = model.visible_tools(server);
    let mut item = col()
        .key(format!("mcp/server/{}", server.id))
        .w_full()
        .hover_group()
        .child(body)
        .child(
            row()
                .key(format!("mcp/server/{}/toggle", server.id))
                .role("button")
                .label(format!("{} tools", server.name))
                .expanded(expanded)
                .w_full()
                .h(34.0)
                .px(16.0)
                .gap(6.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], fade(palette.border, 0.5))
                .hover_fill(fade(palette.accent, 0.8))
                .cursor(Cursor::Pointer)
                .on_press(bind.send(McpAction::Toggle(server.id.clone())))
                .child(motion::turn(
                    glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted),
                    expanded,
                ))
                .child(
                    text({
                        let total = server.tools.len();
                        let noun = if total == 1 { "tool" } else { "tools" };
                        if tools.len() == total {
                            format!("{total} {noun}")
                        } else {
                            format!("{} of {total} {noun}", tools.len())
                        }
                    })
                    .font(type_::SMALL_MEDIUM)
                    .color(palette.muted),
                ),
        );
    if expanded {
        item = item.child(motion::fold(catalog(server, &tools, palette)));
    }
    if !enabled {
        item = item.opacity(0.7);
    }
    item
}

/// How a server is added, as `settings.json` takes it (`McpServerConfig`).
const ADD_EXAMPLE: [&str; 5] = [
    "\"mcpServers\": {",
    "  \"browser\": { \"transport\": {",
    "    \"type\": \"stdio\", \"command\": \"npx\",",
    "    \"args\": [\"-y\", \"@playwright/mcp\"] } }",
    "}",
];

/// The card "Add server" folds open (the web's `Add an MCP server` dialog, inline): servers are
/// written in the server's `settings.json`, so it shows the entry to add and where the file is,
/// rather than a form that could not save.
fn add_card<S: 'static>(bind: Bind<S, McpPanel, McpAction>, palette: &Palette) -> El {
    let example = col()
        .key("mcp/add-form/example")
        .w_full()
        .px(12.0)
        .py(10.0)
        .radius(metrics::RADIUS_MD)
        .fill(palette.code)
        .border(1.0, fade(palette.border, 0.6))
        .clip_rounded(metrics::RADIUS_MD)
        .children(ADD_EXAMPLE.map(|line| {
            text(line)
                .font(type_::MONO_SMALL)
                .color(palette.code_foreground)
                .truncate()
        }));
    let close = move |state: &mut S| (bind.model)(state).adding = false;
    group("mcp/add-form".to_owned(), Vec::new(), palette)
        .role("region")
        .label("Add an MCP server")
        .padding(16.0)
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text("Add an MCP server")
                        .font(type_::BODY_MEDIUM)
                        .color(palette.foreground),
                )
                .child(
                    text("Every agent in this environment gets it. Add it under mcpServers in the server's settings.json, then reload it here.")
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .wrap(),
                ),
        )
        .child(example)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .justify_end()
                .child(action_button(
                    "mcp/add-form/cancel",
                    "Cancel",
                    ButtonLook::Ghost,
                    true,
                    close,
                    palette,
                ))
                .child(action_button(
                    "mcp/add-form/locate",
                    "Show settings.json",
                    ButtonLook::Primary,
                    true,
                    move |state: &mut S| {
                        (bind.model)(state).adding = false;
                        (bind.dispatch)(state, McpAction::AddServer);
                    },
                    palette,
                )),
        )
}

/// The panel with no server yet: why to add one, and the add card under it once opened.
fn empty_panel(panel: El, add: El, adding: Option<El>, palette: &Palette) -> El {
    panel
        .child(parts::header(
            "mcp/header",
            &PLUG,
            "MCP servers",
            "",
            Vec::new(),
            palette,
        ))
        .child(empty_state(
            "mcp/empty",
            &PLUG,
            "No MCP servers configured",
            "MCP servers give agents extra tools, such as a browser, a database or your issue tracker.",
            Some(add),
            palette,
        ))
        .children(adding.map(|card| {
            row()
                .w_full()
                .px(20.0)
                .pb(24.0)
                .justify_center()
                .child(col().w_full().max_w(480.0).child(card))
        }))
}

/// The panel, filling its parent.
pub fn render<S: 'static>(
    model: &McpPanel,
    palette: &Palette,
    bind: Bind<S, McpPanel, McpAction>,
) -> El {
    let add = glyph_button("mcp/add", "Add server", &icons::PLUS, palette)
        .expanded(model.adding)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut S| {
            let model = (bind.model)(state);
            model.adding = !model.adding;
        });
    let adding = model.adding.then(|| motion::fold(add_card(bind, palette)));
    let mut panel = col()
        .key("mcp")
        .role("region")
        .label("MCP servers")
        .w_full()
        .h_full()
        .fill(palette.background);
    if model.servers.is_empty() {
        return empty_panel(panel, add, adding, palette);
    }
    panel = panel.child(parts::header(
        "mcp/header",
        &PLUG,
        "MCP servers",
        "Tools agents can call in this project",
        vec![add],
        palette,
    ));
    let summary = model.summary();
    let search = bind
        .field(
            &model.filter,
            |model| &mut model.filter,
            "Search tools",
            "Search tools",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
    let mut list = col()
        .key("mcp/list")
        .w_full()
        .max_w(880.0)
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .children(adding)
        .child(summary_bar(summary, palette))
        .child(row().key("mcp/search").w_full().child(search));
    if summary.degraded > 0 {
        list = list.child(banner(
            "mcp/degraded",
            Tone::Warning,
            &format!(
                "{} server{} attention",
                summary.degraded,
                if summary.degraded == 1 { " needs" } else { "s need" }
            ),
            "Agents can still use the connected servers. Reload a failing one after fixing its configuration.",
            palette,
        ));
    }
    let shown = model.visible_servers();
    if shown.is_empty() {
        list = list.child(
            text("No server or tool matches the search.")
                .key("mcp/no-match")
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    if !shown.is_empty() {
        list = list.child(group(
            "mcp/servers".to_owned(),
            shown
                .into_iter()
                .map(|server| server_card(model, server, bind, palette))
                .collect(),
            palette,
        ));
    }
    panel.child(
        col()
            .key("mcp/scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .scroll(ScrollSpec::default())
            .child(list),
    )
}
