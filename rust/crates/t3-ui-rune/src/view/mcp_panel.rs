//! The MCP panel: the configured servers, how each is reached and doing, and the tools each one
//! offers, searchable across servers.

use std::collections::BTreeSet;

use rune::{El, ScrollSpec, TextEdit, col, row, text};

use crate::icons;
use crate::theme::{Palette, type_};
use crate::view::parts::{
    self, Badge, Bind, LOCK, PLUG, SERVER, Tone, action_button, badge, banner, dot, dot_badge,
    empty_state, fade, glyph_button, group,
};
use crate::view::{ButtonLook, glyph, icon_button};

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

fn card_title<S: 'static>(
    server: &McpServer,
    bind: Bind<S, McpPanel, McpAction>,
    palette: &Palette,
) -> El {
    let enabled = server.health != Health::Disabled;
    let mut name = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(glyph(&SERVER, 16.0, palette.muted))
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
        .child(
            icon_button(
                &format!("mcp/server/{}/reload", server.id),
                &format!("Reload {}", server.name),
                &icons::REFRESH,
                palette,
            )
            .on_press(bind.send(McpAction::Reload(server.id.clone()))),
        )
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
    let mut body = col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(6.0)
        .child(card_title(server, bind, palette))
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
                .hover(palette.accent)
                .on_press(bind.send(McpAction::Toggle(server.id.clone())))
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.0,
                    palette.muted,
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
        item = item.child(catalog(server, &tools, palette));
    }
    if !enabled {
        item = item.opacity(0.7);
    }
    item
}

/// The panel, filling its parent.
pub fn render<S: 'static>(
    model: &McpPanel,
    palette: &Palette,
    bind: Bind<S, McpPanel, McpAction>,
) -> El {
    let add = glyph_button("mcp/add", "Add server", &icons::PLUS, palette)
        .on_press(bind.send(McpAction::AddServer));
    let mut panel = col()
        .key("mcp")
        .role("region")
        .label("MCP servers")
        .w_full()
        .h_full()
        .fill(palette.background);
    if model.servers.is_empty() {
        return panel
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
            ));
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
