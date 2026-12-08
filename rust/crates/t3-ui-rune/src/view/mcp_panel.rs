//! The MCP panel: the configured servers, how each is reached and doing, and the tools each one
//! offers, searchable across servers.

use std::collections::BTreeSet;

use rune::{El, ScrollSpec, TextEdit, col, row, text};

use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{
    self, Bind, LOCK, PLUG, SERVER, Tone, action_button, banner, card, empty_state, pill,
    status_pill, tag,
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
    /// Connected and listing tools.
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

const SECRET_WORDS: [&str; 6] = ["token", "key", "secret", "password", "auth", "bearer"];

fn secret_name(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_lowercase();
    SECRET_WORDS.iter().any(|word| name.contains(word))
}

fn redact_pairs(pairs: &str, separator: char, redacted: &mut usize) -> String {
    pairs
        .split(separator)
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) if !value.is_empty() && secret_name(name) => {
                *redacted += 1;
                format!("{name}=••••")
            }
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(&separator.to_string())
}

/// `endpoint` with secret-looking values (`API_KEY=…`, `--token=…`, `?access_token=…`, a
/// value after `--token`, URL credentials) masked, and how many were.
#[must_use]
pub fn redact(endpoint: &str) -> (String, usize) {
    let mut redacted = 0;
    let mut previous_named_secret = false;
    let words: Vec<String> = endpoint
        .split_whitespace()
        .map(|word| {
            if std::mem::take(&mut previous_named_secret) && !word.starts_with('-') {
                redacted += 1;
                return "••••".to_owned();
            }
            if let Some((scheme, rest)) = word.split_once("://") {
                let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
                let authority = match authority.rsplit_once('@') {
                    Some((_, host)) => {
                        redacted += 1;
                        format!("••••@{host}")
                    }
                    None => authority.to_owned(),
                };
                let path = match path.split_once('?') {
                    Some((path, query)) => {
                        format!("{path}?{}", redact_pairs(query, '&', &mut redacted))
                    }
                    None => path.to_owned(),
                };
                let slash = if rest.contains('/') { "/" } else { "" };
                return format!("{scheme}://{authority}{slash}{path}");
            }
            if word.starts_with("--") && !word.contains('=') && secret_name(word) {
                previous_named_secret = true;
                return word.to_owned();
            }
            redact_pairs(word, '\u{0}', &mut redacted)
        })
        .collect();
    (words.join(" "), redacted)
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
            .filter(|server| needle.is_empty() || !self.visible_tools(server).is_empty())
            .collect()
    }

    /// Whether a server's catalog shows: opened, or opened by a search that found its tools.
    #[must_use]
    pub fn is_expanded(&self, server: &McpServer) -> bool {
        self.expanded.contains(&server.id) || !parts::query(&self.filter).is_empty()
    }

    /// Applies what the panel handles itself; returns whether the host has work to do.
    pub fn reduce(&mut self, action: &McpAction) -> bool {
        match action {
            McpAction::Toggle(id) => {
                if !self.expanded.remove(id) {
                    self.expanded.insert(id.clone());
                }
                false
            }
            _ => true,
        }
    }
}

fn stat(key: &str, label: &str, value: usize, ink: rune::Color, palette: &Palette) -> El {
    col()
        .key(format!("mcp/stat/{key}"))
        .grow(1.0)
        .min_w(0.0)
        .px(14.0)
        .py(10.0)
        .gap(2.0)
        .child(text(value.to_string()).font(type_::TITLE).color(ink))
        .child(
            text(label.to_owned())
                .font(type_::SMALL)
                .color(palette.muted),
        )
}

fn summary_bar(summary: Summary, palette: &Palette) -> El {
    let divider = || row().w(1.0).h(32.0).fill(palette.border);
    row()
        .key("mcp/summary")
        .w_full()
        .center_y()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(stat(
            "servers",
            "Servers",
            summary.servers,
            palette.foreground,
            palette,
        ))
        .child(divider())
        .child(stat(
            "connected",
            "Connected",
            summary.connected,
            palette.success,
            palette,
        ))
        .child(divider())
        .child(stat(
            "degraded",
            "Degraded",
            summary.degraded,
            palette.warning,
            palette,
        ))
        .child(divider())
        .child(stat(
            "disabled",
            "Disabled",
            summary.disabled,
            palette.muted,
            palette,
        ))
        .child(divider())
        .child(stat(
            "tools",
            "Tools",
            summary.tools,
            palette.foreground,
            palette,
        ))
}

fn health_pill(server: &McpServer, palette: &Palette) -> El {
    let key = Some(format!("mcp/server/{}/health", server.id));
    match &server.health {
        Health::Connected => status_pill(key, "Connected", palette.success),
        Health::Degraded(_) => status_pill(key, "Degraded", palette.warning),
        Health::Disabled => status_pill(key, "Disabled", palette.muted),
    }
}

fn tool_row(server: &McpServer, tool: &McpTool, palette: &Palette) -> El {
    row()
        .key(format!("mcp/server/{}/tool/{}", server.id, tool.name))
        .w_full()
        .min_h(30.0)
        .px(14.0)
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
            pill(None, "Read-only", palette.info)
        } else {
            pill(None, "Writes", palette.warning)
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
    let mut title = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(glyph(&SERVER, 15.0, palette.muted))
        .child(
            text(server.name.clone())
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .shrink(),
        )
        .child(tag(server.transport.label(), true, palette));
    if server.project_override {
        title = title.child(pill(
            Some(format!("mcp/server/{}/override", server.id)),
            "Project override",
            palette.info,
        ));
    }
    title = title
        .child(row().grow(1.0).h(1.0))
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
        ));
    title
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
                .px(14.0)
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
        .padding(14.0)
        .gap(8.0)
        .child(card_title(server, bind, palette))
        .child(endpoint_line(server, palette));
    if let Health::Degraded(reason) = &server.health {
        body = body.child(
            text(reason.clone())
                .key(format!("mcp/server/{}/reason", server.id))
                .font(type_::SMALL)
                .color(palette.warning)
                .wrap(),
        );
    }
    let tools = model.visible_tools(server);
    let mut item = card(format!("mcp/server/{}", server.id), palette)
        .child(body)
        .child(
            row()
                .key(format!("mcp/server/{}/toggle", server.id))
                .role("button")
                .label(format!("{} tools", server.name))
                .expanded(expanded)
                .w_full()
                .h(34.0)
                .px(14.0)
                .gap(6.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], palette.border)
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
                    text(if tools.len() == server.tools.len() {
                        format!("{} tools", server.tools.len())
                    } else {
                        format!("{} of {} tools", tools.len(), server.tools.len())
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
    let add = action_button(
        "mcp/add",
        "Add MCP server",
        ButtonLook::Primary,
        true,
        bind.send(McpAction::AddServer),
        palette,
    );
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
            "Agents can still use the connected servers. Reload a degraded one after fixing its configuration.",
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
    for server in shown {
        list = list.child(server_card(model, server, bind, palette));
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
