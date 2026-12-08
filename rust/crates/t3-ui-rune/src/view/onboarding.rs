//! Environments: this machine's server and the linked remote ones, switching between them,
//! pairing a new one from a URL and one-time token (or a pasted `…/pair#token=…` link), and the
//! first-run welcome when there is none.

use rune::{El, ScrollSpec, TextEdit, col, row, text};

use crate::icons;
use crate::theme::{Palette, type_};
use crate::view::parts::{
    self, Bind, GLOBE, LAPTOP, LINK, Tone, action_button, banner, card, pill, status_pill,
};
use crate::view::{ButtonLook, button, glyph};

/// How an environment's connection is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// Connected and in sync.
    Live,
    /// Lost, trying again.
    Reconnecting,
    /// Not reachable.
    Offline,
}

/// What a pairing grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Run agents, edit files, use terminals.
    Full,
    /// Watch threads only.
    ReadOnly,
}

impl Access {
    /// The badge's words.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Full access",
            Self::ReadOnly => "Read-only",
        }
    }
}

/// One environment the client knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    /// Its id.
    pub id: String,
    /// Its name (`Mac`).
    pub name: String,
    /// Its host (`localhost:3773`, `boat.tail1234.ts.net`).
    pub host: String,
    /// Whether it is this machine's own server.
    pub local: bool,
    /// How its connection is doing.
    pub connection: Connection,
    /// The last round trip, when known.
    pub latency_ms: Option<u32>,
    /// Its projects.
    pub projects: u32,
    /// Its threads with a run in flight.
    pub active_threads: u32,
    /// What this client may do there.
    pub access: Access,
    /// Whether the window shows it now.
    pub current: bool,
}

/// Where the pairing form stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PairingStatus {
    /// Waiting for input.
    #[default]
    Idle,
    /// Connecting with the token.
    Connecting,
    /// The server refused, with why.
    Failed(String),
}

/// The pairing form.
#[derive(Debug, Clone, Default)]
pub struct Pairing {
    /// The server URL.
    pub server_url: TextEdit,
    /// The one-time token, or a whole pairing link.
    pub token: TextEdit,
    /// What the token grants, once the server said.
    pub access: Option<Access>,
    /// Where it stands.
    pub status: PairingStatus,
}

/// A server and token, ready to connect with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingTarget {
    /// The server's base URL, without a trailing slash.
    pub url: String,
    /// The one-time token.
    pub token: String,
}

/// Why the pairing form cannot connect yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    /// No URL and no pairing link.
    MissingUrl,
    /// The URL is not `http(s)://` or `ws(s)://` with a host.
    InvalidUrl,
    /// No token.
    MissingToken,
}

impl PairingError {
    /// The inline message.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingUrl => "Enter the server's URL, or paste a pairing link.",
            Self::InvalidUrl => "Use an http:// or https:// address with a host.",
            Self::MissingToken => "Paste the one-time pairing token.",
        }
    }
}

fn base_url(url: &str) -> Result<String, PairingError> {
    let url = url.trim();
    if url.is_empty() {
        return Err(PairingError::MissingUrl);
    }
    let rest = ["https://", "http://", "wss://", "ws://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
        .ok_or(PairingError::InvalidUrl)?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(PairingError::InvalidUrl);
    }
    Ok(url.trim_end_matches('/').to_owned())
}

/// The server and token the form names: a pasted `…/pair#token=…` link in either field fills
/// both, otherwise the URL field and the token field.
pub fn parse_pairing(url: &str, token: &str) -> Result<PairingTarget, PairingError> {
    for field in [token.trim(), url.trim()] {
        if let Some((link, fragment)) = field.split_once("#token=") {
            let token = fragment.split('&').next().unwrap_or_default().trim();
            if token.is_empty() {
                return Err(PairingError::MissingToken);
            }
            let link = link.strip_suffix("/pair").unwrap_or(link);
            return Ok(PairingTarget {
                url: base_url(link)?,
                token: token.to_owned(),
            });
        }
    }
    let url = base_url(url)?;
    let token = token.trim();
    if token.is_empty() {
        return Err(PairingError::MissingToken);
    }
    Ok(PairingTarget {
        url,
        token: token.to_owned(),
    })
}

/// The panel's model.
#[derive(Debug, Clone, Default)]
pub struct Onboarding {
    /// The environments the client knows.
    pub environments: Vec<Environment>,
    /// The pairing form.
    pub pairing: Pairing,
}

impl Onboarding {
    /// What the form would connect to, or why it can't.
    pub fn target(&self) -> Result<PairingTarget, PairingError> {
        parse_pairing(&self.pairing.server_url.text, &self.pairing.token.text)
    }

    /// The validation message to show: none until something is typed.
    #[must_use]
    pub fn validation(&self) -> Option<PairingError> {
        let typed = !self.pairing.server_url.text.trim().is_empty()
            || !self.pairing.token.text.trim().is_empty();
        if typed { self.target().err() } else { None }
    }

    /// Applies what the panel handles itself; returns whether the host has work to do.
    pub fn reduce(&mut self, action: &EnvironmentAction) -> bool {
        if let EnvironmentAction::Connect(_) = action {
            self.pairing.status = PairingStatus::Connecting;
        }
        true
    }
}

/// What the panel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentAction {
    /// Show this environment.
    Switch(String),
    /// Forget this linked environment.
    Unlink(String),
    /// Try this environment's connection again.
    Reconnect(String),
    /// Pair with a server.
    Connect(PairingTarget),
    /// Start this machine's own server.
    StartLocal,
}

fn connection_pill(environment: &Environment, palette: &Palette) -> El {
    let key = Some(format!("env/{}/connection", environment.id));
    match environment.connection {
        Connection::Live => status_pill(key, "Live", palette.success),
        Connection::Reconnecting => status_pill(key, "Reconnecting", palette.warning),
        Connection::Offline => status_pill(key, "Offline", palette.error),
    }
}

fn fact(value: String, label: &str, palette: &Palette) -> El {
    row()
        .gap(4.0)
        .center_y()
        .child(
            text(value)
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(
            text(label.to_owned())
                .font(type_::SMALL)
                .color(palette.muted),
        )
}

fn environment_title(environment: &Environment, palette: &Palette) -> El {
    let mut title = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .size(32.0, 32.0)
                .center()
                .radius(8.0)
                .fill(palette.foreground.alpha(0.06))
                .child(glyph(
                    if environment.local { &LAPTOP } else { &GLOBE },
                    16.0,
                    palette.muted,
                )),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(environment.name.clone())
                                .font(type_::BODY_MEDIUM)
                                .color(palette.foreground)
                                .truncate()
                                .shrink(),
                        )
                        .child(pill(
                            None,
                            if environment.local { "Local" } else { "Linked" },
                            if environment.local {
                                palette.muted
                            } else {
                                palette.info
                            },
                        )),
                )
                .child(
                    text(environment.host.clone())
                        .font(type_::MONO_SMALL)
                        .color(palette.secondary)
                        .truncate(),
                ),
        )
        .child(connection_pill(environment, palette));
    if environment.current {
        title = title.child(
            glyph(&icons::CHECK, 15.0, palette.primary)
                .key(format!("env/{}/current", environment.id)),
        );
    }
    title
}

fn environment_footer<S: 'static>(
    environment: &Environment,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    let key = format!("env/{}", environment.id);
    let latency = match (environment.connection, environment.latency_ms) {
        (Connection::Live, Some(ms)) => format!("{ms} ms"),
        _ => "—".to_owned(),
    };
    let mut facts = row()
        .w_full()
        .gap(14.0)
        .center_y()
        .child(fact(latency, "latency", palette))
        .child(fact(
            environment.projects.to_string(),
            if environment.projects == 1 {
                "project"
            } else {
                "projects"
            },
            palette,
        ))
        .child(fact(
            environment.active_threads.to_string(),
            "running",
            palette,
        ))
        .child(row().grow(1.0).h(1.0));
    if !environment.local {
        facts = facts.child(pill(
            Some(format!("{key}/access")),
            environment.access.label(),
            if environment.access == Access::Full {
                palette.warning
            } else {
                palette.muted
            },
        ));
        facts = facts.child(action_button(
            &format!("{key}/unlink"),
            "Unlink",
            ButtonLook::Ghost,
            true,
            bind.send(EnvironmentAction::Unlink(environment.id.clone())),
            palette,
        ));
    }
    if environment.connection == Connection::Offline {
        facts.child(action_button(
            &format!("{key}/reconnect"),
            "Reconnect",
            ButtonLook::Outline,
            true,
            bind.send(EnvironmentAction::Reconnect(environment.id.clone())),
            palette,
        ))
    } else {
        facts.child(action_button(
            &format!("{key}/switch"),
            if environment.current {
                "Current"
            } else {
                "Switch"
            },
            if environment.current {
                ButtonLook::Outline
            } else {
                ButtonLook::Primary
            },
            !environment.current,
            bind.send(EnvironmentAction::Switch(environment.id.clone())),
            palette,
        ))
    }
}

fn environment_card<S: 'static>(
    environment: &Environment,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    let mut item = card(format!("env/{}", environment.id), palette)
        .padding(14.0)
        .gap(12.0)
        .child(environment_title(environment, palette))
        .child(environment_footer(environment, bind, palette));
    if environment.current {
        item = item.border(1.0, palette.primary.alpha(0.55));
    }
    item
}

fn labelled(label: &str, key: &str, field: El, palette: &Palette) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(
            text(label.to_owned())
                .font(type_::LABEL)
                .color(palette.muted),
        )
        .child(row().key(key.to_owned()).w_full().child(field))
}

fn pairing_fields<S: 'static>(
    model: &Onboarding,
    validation: Option<PairingError>,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> [El; 2] {
    let kit = palette.kit();
    let url = bind
        .field(
            &model.pairing.server_url,
            |model| &mut model.pairing.server_url,
            "https://my-server.tailnet.ts.net",
            "Server URL",
        )
        .leading_icon(&GLOBE)
        .invalid(matches!(
            validation,
            Some(PairingError::MissingUrl | PairingError::InvalidUrl)
        ))
        .build(&kit);
    let token = bind
        .field(
            &model.pairing.token,
            |model| &mut model.pairing.token,
            "Pairing token, or a …/pair#token=… link",
            "Pairing token",
        )
        .leading_icon(&LINK)
        .invalid(validation == Some(PairingError::MissingToken))
        .build(&kit);
    [
        labelled("Server URL", "pair/url", url, palette),
        labelled("Pairing token", "pair/token", token, palette),
    ]
}

fn connect_button<S: 'static>(
    model: &Onboarding,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    let connecting = model.pairing.status == PairingStatus::Connecting;
    let label = if connecting {
        "Connecting…"
    } else {
        "Connect"
    };
    let control = button("pair/connect", label, ButtonLook::Primary, palette);
    match model.target() {
        Ok(target) if !connecting => {
            control.on_press(bind.send(EnvironmentAction::Connect(target)))
        }
        _ => control.busy(connecting).disabled(true).opacity(0.5),
    }
}

fn pairing_panel<S: 'static>(
    model: &Onboarding,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    let validation = model.validation();
    let pairing = &model.pairing;
    let mut title = row().w_full().gap(8.0).center_y().child(
        text("Pair a server")
            .font(type_::TITLE)
            .color(palette.foreground)
            .grow(1.0),
    );
    if let Some(access) = pairing.access {
        title = title.child(pill(
            Some("pair/access".to_owned()),
            access.label(),
            if access == Access::Full {
                palette.warning
            } else {
                palette.muted
            },
        ));
    }
    let mut form = card("pair".to_owned(), palette)
        .role("form")
        .label("Pair a server")
        .padding(16.0)
        .gap(12.0)
        .child(title)
        .child(
            text("On the other machine, run t3 pair and paste the link or token it prints.")
                .font(type_::SMALL)
                .color(palette.muted)
                .wrap(),
        )
        .children(pairing_fields(model, validation, bind, palette));
    if let Some(error) = validation {
        form = form.child(
            text(error.message())
                .key("pair/validation")
                .role("alert")
                .font(type_::SMALL)
                .color(palette.error),
        );
    }
    if let PairingStatus::Failed(reason) = &pairing.status {
        form = form.child(banner(
            "pair/error",
            Tone::Error,
            "The server refused the pairing",
            reason,
            palette,
        ));
    }
    form.child(
        row()
            .w_full()
            .justify_end()
            .child(connect_button(model, bind, palette)),
    )
}

fn welcome<S: 'static>(
    model: &Onboarding,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    col()
        .key("env/welcome")
        .w_full()
        .max_w(460.0)
        .gap(16.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    row()
                        .gap(0.0)
                        .child(text("T3").font(type_::BRAND).color(palette.foreground))
                        .child(text(" Code").font(type_::BRAND_LIGHT).color(palette.muted)),
                )
                .child(
                    text("Connect to a server to start")
                        .font(type_::TITLE)
                        .color(palette.foreground),
                )
                .child(
                    text("Agents run where your code lives: on this machine, or on a server you pair with.")
                        .font(type_::BODY)
                        .color(palette.muted)
                        .wrap()
                        .align(rune::Align::Center),
                ),
        )
        .child(
            card("env/start-local".to_owned(), palette)
                .padding(16.0)
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .center_y()
                        .child(glyph(&LAPTOP, 18.0, palette.muted))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    text("Use this machine")
                                        .font(type_::BODY_MEDIUM)
                                        .color(palette.foreground),
                                )
                                .child(
                                    text("Start a local server for projects on this computer.")
                                        .font(type_::SMALL)
                                        .color(palette.muted)
                                        .wrap(),
                                ),
                        )
                        .child(action_button(
                            "env/start-local/button",
                            "Start",
                            ButtonLook::Outline,
                            true,
                            bind.send(EnvironmentAction::StartLocal),
                            palette,
                        )),
                ),
        )
        .child(pairing_panel(model, bind, palette))
}

/// The panel, filling its parent.
pub fn render<S: 'static>(
    model: &Onboarding,
    palette: &Palette,
    bind: Bind<S, Onboarding, EnvironmentAction>,
) -> El {
    let panel = col()
        .key("env")
        .role("region")
        .label("Environments")
        .w_full()
        .h_full()
        .fill(palette.background);
    if model.environments.is_empty() {
        return panel.child(
            col()
                .key("env/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .px(32.0)
                .pt(96.0)
                .pb(32.0)
                .scroll(ScrollSpec::default())
                .child(welcome(model, bind, palette)),
        );
    }
    let live = model
        .environments
        .iter()
        .filter(|environment| environment.connection == Connection::Live)
        .count();
    let mut cards = col()
        .key("env/list")
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .child(parts::section(
            "Environments",
            Some(model.environments.len()),
            palette,
        ));
    for environment in &model.environments {
        cards = cards.child(environment_card(environment, bind, palette));
    }
    panel
        .child(parts::header(
            "env/header",
            &parts::SERVER,
            "Environments",
            &format!("{live} of {} live", model.environments.len()),
            Vec::new(),
            palette,
        ))
        .child(
            col()
                .key("env/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    row()
                        .w_full()
                        .padding(20.0)
                        .gap(20.0)
                        .items_start()
                        .child(cards)
                        .child(
                            col()
                                .w(380.0)
                                .gap(12.0)
                                .child(parts::section("Add an environment", None, palette))
                                .child(pairing_panel(model, bind, palette)),
                        ),
                ),
        )
}
