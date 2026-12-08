//! Environments: this machine's server and the linked remote ones, switching between them,
//! pairing a new one from a URL and one-time token (or a pasted `…/pair#token=…` link), and the
//! first-run welcome when there is none.

use rune::{El, ScrollSpec, TextEdit, col, row, text};
use url::Url;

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
    /// Saved, not connected now.
    Idle,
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
    /// Whether its session is saved, so the app reconnects to it on launch.
    pub saved: bool,
}

/// The server a T3 Code install (Nightly or Stable) runs on this computer, which the app can
/// share by pairing once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveServer {
    /// Its label.
    pub label: String,
    /// Its origin (`http://127.0.0.1:3773`).
    pub origin: String,
    /// Its version, when it said.
    pub version: Option<String>,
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
    /// A token with spaces or control characters in it.
    InvalidToken,
    /// An `https://` link naming an `http://` server: pairing would send the token unencrypted
    /// without the user choosing to.
    InsecureDowngrade,
    /// An `https://` or `wss://` server, which this app cannot reach yet.
    TlsUnsupported,
}

impl PairingError {
    /// The inline message.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingUrl => "Enter the server's URL, or paste a pairing link.",
            Self::InvalidUrl => "Use an http:// address with a host.",
            Self::MissingToken => "Paste the one-time pairing token.",
            Self::InvalidToken => "The pairing token has spaces or control characters in it.",
            Self::InsecureDowngrade => {
                "This https link points at an http:// server. To pair without encryption, enter \
that address and the token yourself."
            }
            Self::TlsUnsupported => {
                "https:// servers are not supported yet. Use the server's http:// address on your \
network or tailnet."
            }
        }
    }
}

fn clean(value: &str) -> bool {
    !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// A strictly parsed `http(s)://` or `ws(s)://` URL with a host and no userinfo.
fn server_url(raw: &str) -> Result<Url, PairingError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(PairingError::MissingUrl);
    }
    // `Url::parse` drops tabs and newlines silently; a pasted value with them is not a URL.
    if !clean(raw) {
        return Err(PairingError::InvalidUrl);
    }
    let url = Url::parse(raw).map_err(|_| PairingError::InvalidUrl)?;
    let supported = matches!(url.scheme(), "http" | "https" | "ws" | "wss");
    let has_host = url.host_str().is_some_and(|host| !host.is_empty());
    if !supported || !has_host || !url.username().is_empty() || url.password().is_some() {
        return Err(PairingError::InvalidUrl);
    }
    Ok(url)
}

/// The server's origin: scheme, host and port, without path, query or fragment.
fn base_url(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The `http://` origin the app connects to: `ws://` names the same server, and a TLS server is
/// refused before anything is reset or any token is sent.
fn reachable_origin(url: &Url) -> Result<String, PairingError> {
    match url.scheme() {
        "http" => Ok(base_url(url)),
        "ws" => {
            let mut http = url.clone();
            http.set_scheme("http")
                .map_err(|()| PairingError::InvalidUrl)?;
            Ok(base_url(&http))
        }
        _ => Err(PairingError::TlsUnsupported),
    }
}

fn is_tls(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
}

/// A hosted pairing link's `host` parameter; a bare host means `https://`, as on the web.
fn hosted_url(host: &str) -> Result<Url, PairingError> {
    let host = host.trim().trim_start_matches('/');
    if host.contains("://") {
        server_url(host)
    } else {
        server_url(&format!("https://{host}"))
    }
}

fn param(pairs: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(pairs?.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The server and token a pairing link names: the token from the fragment, else the query;
/// the server from a hosted link's `host` parameter, else the link's own origin. `None` when
/// `link` is not a pairing link at all.
fn pairing_link(link: &str) -> Option<Result<PairingTarget, PairingError>> {
    let url = match server_url(link) {
        Ok(url) => url,
        Err(error) => return link.contains("://").then_some(Err(error)),
    };
    let token = param(url.fragment(), "token").or_else(|| param(url.query(), "token"));
    let pair_path = matches!(url.path(), "/pair" | "/pair/");
    if token.is_none() && !pair_path {
        return None;
    }
    let server = match param(url.query(), "host").filter(|host| !host.trim().is_empty()) {
        Some(host) => hosted_url(&host).and_then(|server| {
            if is_tls(&url) && !is_tls(&server) {
                Err(PairingError::InsecureDowngrade)
            } else {
                Ok(server)
            }
        }),
        None => Ok(url),
    };
    Some(server.and_then(|server| {
        let token = checked_token(&token.unwrap_or_default())?;
        Ok(PairingTarget {
            url: reachable_origin(&server)?,
            token,
        })
    }))
}

fn checked_token(token: &str) -> Result<String, PairingError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(PairingError::MissingToken);
    }
    if !clean(token) {
        return Err(PairingError::InvalidToken);
    }
    Ok(token.to_owned())
}

/// The server and token the form names: a pasted pairing link (`…/pair#token=…`,
/// `…/pair?host=…#token=…`, `…?token=…`) in either field fills both, otherwise the URL field
/// and the token field.
pub fn parse_pairing(url: &str, token: &str) -> Result<PairingTarget, PairingError> {
    if token.contains("://") {
        return pairing_link(token.trim()).unwrap_or(Err(PairingError::MissingToken));
    }
    if let Some(target) = pairing_link(url.trim())
        && (token.trim().is_empty() || target != Err(PairingError::MissingToken))
    {
        return target;
    }
    let url = server_url(url)?;
    let token = checked_token(token)?;
    Ok(PairingTarget {
        url: reachable_origin(&url)?,
        token,
    })
}

/// The panel's model.
#[derive(Debug, Clone, Default)]
pub struct Onboarding {
    /// The environments the client knows.
    pub environments: Vec<Environment>,
    /// The pairing form.
    pub pairing: Pairing,
    /// The T3 Code server running on this computer, when the window is not on it.
    pub live: Option<LiveServer>,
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
        match action {
            EnvironmentAction::Connect(_) => self.pairing.status = PairingStatus::Connecting,
            EnvironmentAction::UseLiveServer(origin) => {
                self.pairing.server_url = TextEdit::new(origin.clone());
                self.pairing.token.focused = true;
                self.pairing.status = PairingStatus::Idle;
                return false;
            }
            EnvironmentAction::FocusPairing => {
                self.pairing.server_url.focused = true;
                return false;
            }
            _ => {}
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
    /// Forget the saved session; the window goes back to its own server.
    ForgetSaved,
    /// Fill the pairing form with this server's origin and move to the token.
    UseLiveServer(String),
    /// Move to the pairing form.
    FocusPairing,
}

fn connection_pill(environment: &Environment, palette: &Palette) -> El {
    let key = Some(format!("env/{}/connection", environment.id));
    match environment.connection {
        Connection::Live => status_pill(key, "Live", palette.success),
        Connection::Reconnecting => status_pill(key, "Reconnecting", palette.warning),
        Connection::Offline => status_pill(key, "Offline", palette.error),
        Connection::Idle => status_pill(key, "Not connected", palette.muted),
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
                )
                .children(environment.saved.then(|| {
                    text("Saved session · auto-connects on launch")
                        .key(format!("env/{}/saved", environment.id))
                        .font(type_::SMALL)
                        .color(palette.muted)
                        .truncate()
                })),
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
    let facts = row()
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
        ));
    let mut actions = row().grow(1.0).gap(8.0).center_y().justify_end();
    if !environment.local {
        actions = actions.child(pill(
            Some(format!("{key}/access")),
            environment.access.label(),
            if environment.access == Access::Full {
                palette.warning
            } else {
                palette.muted
            },
        ));
        actions = actions.child(if environment.saved {
            action_button(
                &format!("{key}/forget"),
                if environment.current {
                    "Disconnect & use local server"
                } else {
                    "Forget"
                },
                ButtonLook::Ghost,
                true,
                bind.send(EnvironmentAction::ForgetSaved),
                palette,
            )
        } else {
            action_button(
                &format!("{key}/unlink"),
                "Unlink",
                ButtonLook::Ghost,
                true,
                bind.send(EnvironmentAction::Unlink(environment.id.clone())),
                palette,
            )
        });
    }
    let actions = if environment.connection == Connection::Offline {
        actions.child(action_button(
            &format!("{key}/reconnect"),
            "Reconnect",
            ButtonLook::Outline,
            true,
            bind.send(EnvironmentAction::Reconnect(environment.id.clone())),
            palette,
        ))
    } else {
        actions.child(action_button(
            &format!("{key}/switch"),
            match (environment.current, environment.connection) {
                (true, _) => "Current",
                (false, Connection::Idle) => "Connect",
                (false, _) => "Switch",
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
    };
    // Wraps the actions under the facts when the card is too narrow for both on one line.
    row()
        .w_full()
        .flex_wrap()
        .gaps(10.0, 14.0)
        .center_y()
        .child(facts)
        .child(actions)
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
            "http://my-server.tailnet.ts.net:3773",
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
        .secure()
        .invalid(matches!(
            validation,
            Some(PairingError::MissingToken | PairingError::InvalidToken)
        ))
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

/// The T3 Code server running on this computer, and how to share it: pair once, and the app
/// reconnects on every launch while the other app keeps running.
fn live_card<S: 'static>(
    live: &LiveServer,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> El {
    let origin = live
        .origin
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    let address = match &live.version {
        Some(version) => format!("{origin} · v{version}"),
        None => origin,
    };
    card("env/live".to_owned(), palette)
        .role("region")
        .label("T3 Code is running on this computer")
        .padding(16.0)
        .gap(12.0)
        .border(1.0, palette.info.alpha(0.4))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    row()
                        .size(32.0, 32.0)
                        .center()
                        .radius(8.0)
                        .fill(palette.info.alpha(0.12))
                        .child(glyph(&LAPTOP, 16.0, palette.info)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(format!("{} is running on this computer", live.label))
                                .font(type_::BODY_MEDIUM)
                                .color(palette.foreground)
                                .truncate(),
                        )
                        .child(
                            text(address)
                                .key("env/live/origin")
                                .font(type_::MONO_SMALL)
                                .color(palette.secondary)
                                .truncate(),
                        ),
                ),
        )
        .child(
            text(
                "Share it with this app while T3 Code keeps running: create a pairing link in \
T3 Code (or run t3 pair), paste it once, and this app reconnects on every launch.",
            )
            .font(type_::SMALL)
            .color(palette.muted)
            .wrap(),
        )
        .child(row().w_full().justify_end().child(action_button(
            "env/live/use",
            "Connect to this server",
            ButtonLook::Primary,
            true,
            bind.send(EnvironmentAction::UseLiveServer(live.origin.clone())),
            palette,
        )))
}

/// What to do when the paired server the window is on does not answer: it may just be stopped.
fn recovery<S: 'static>(
    model: &Onboarding,
    bind: Bind<S, Onboarding, EnvironmentAction>,
    palette: &Palette,
) -> Option<El> {
    let lost = model.environments.iter().find(|environment| {
        !environment.local
            && environment.current
            && matches!(
                environment.connection,
                Connection::Offline | Connection::Reconnecting
            )
    })?;
    let local = model
        .environments
        .iter()
        .find(|environment| environment.local)?;
    let (tone, title) = if lost.connection == Connection::Offline {
        (Tone::Error, format!("{} is not answering", lost.name))
    } else {
        (Tone::Warning, format!("Reconnecting to {}…", lost.name))
    };
    Some(
        col()
            .key("env/recovery")
            .w_full()
            .gap(10.0)
            .child(banner(
                "env/recovery/banner",
                tone,
                &title,
                "It may be stopped (if it is T3 Code on this computer, open it again). Retry, pair \
another server, or work on this computer's own server meanwhile.",
                palette,
            ))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(8.0)
                    .justify_end()
                    .child(action_button(
                        "env/recovery/retry",
                        "Retry",
                        ButtonLook::Primary,
                        true,
                        bind.send(EnvironmentAction::Reconnect(lost.id.clone())),
                        palette,
                    ))
                    .child(action_button(
                        "env/recovery/pair",
                        "Pair another server",
                        ButtonLook::Outline,
                        true,
                        bind.send(EnvironmentAction::FocusPairing),
                        palette,
                    ))
                    .child(action_button(
                        "env/recovery/local",
                        "Switch to local server",
                        ButtonLook::Outline,
                        true,
                        bind.send(EnvironmentAction::Switch(local.id.clone())),
                        palette,
                    )),
            ),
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
        .children(model.live.as_ref().map(|live| live_card(live, bind, palette)))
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
    // The 1000:1 grow keeps the pairing column at its 380-point minimum beside the cards, and
    // lets it fill the line once the wrap stacks it under them (below about 860 points).
    let mut cards = col()
        .key("env/list")
        .grow(1000.0)
        .min_w(420.0)
        .gap(12.0)
        .child(parts::section(
            "Environments",
            Some(model.environments.len()),
            palette,
        ))
        .children(recovery(model, bind, palette));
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
                        .flex_wrap()
                        .items_start()
                        .child(cards)
                        .child(
                            col()
                                .key("env/pairing")
                                .grow(1.0)
                                .min_w(380.0)
                                .gap(12.0)
                                .child(parts::section("Add an environment", None, palette))
                                .children(
                                    model
                                        .live
                                        .as_ref()
                                        .map(|live| live_card(live, bind, palette)),
                                )
                                .child(pairing_panel(model, bind, palette)),
                        ),
                ),
        )
}
