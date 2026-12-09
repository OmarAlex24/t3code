//! The Environments map's model (`environmentsMap.logic.ts`): one node per machine, a route edge
//! from this app to each environment, a link edge per link an environment holds, the layout that
//! places them in columns, and the view that fits, zooms and pans it. Deterministic and pure.
//!
//! This window holds one connection, so only the connected environment's links are known; the
//! web's stacks, folds and shared rows (which take five or more machines linked from several
//! hosts) are left out.

use std::collections::HashMap;
use std::net::IpAddr;

use t3_client_runtime::peer_links::{PeerAccess, PeerLink, PeerLinkHealth};

/// The node this app is drawn as.
pub const CLIENT_ID: &str = "client";

/// How a route reaches its environment (`ConnectionRouteKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    /// This computer.
    Loopback,
    /// The local network.
    Lan,
    /// A Tailscale address.
    Tailnet,
    /// A shared address space (CGNAT, VPNs).
    Vpn,
    /// A public address.
    Public,
}

fn private_v4(octets: [u8; 4]) -> bool {
    let [a, b, ..] = octets;
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 198 && (18..=19).contains(&b))
}

/// Whether `host` is `domain` or a name under it.
fn within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|head| head.is_empty() || head.ends_with('.'))
}

impl RouteKind {
    /// `directAddressKind` for the host part of `address` (`host:port`, a URL, or a bare name).
    #[must_use]
    pub fn of_address(address: &str) -> Self {
        let rest = address.split("://").nth(1).unwrap_or(address);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let host = if let Some(bracketed) = authority.strip_prefix('[') {
            bracketed.split(']').next().unwrap_or(bracketed)
        } else if authority.matches(':').count() == 1 {
            authority.split(':').next().unwrap_or(authority)
        } else {
            authority
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let ip = host.parse::<IpAddr>().ok();
        if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback()) {
            return Self::Loopback;
        }
        if within(&host, "ts.net")
            || matches!(ip, Some(IpAddr::V6(v6)) if v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0])
        {
            return Self::Tailnet;
        }
        match ip {
            Some(IpAddr::V4(v4))
                if v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]) =>
            {
                Self::Vpn
            }
            Some(IpAddr::V4(v4)) if private_v4(v4.octets()) => Self::Lan,
            Some(IpAddr::V6(v6))
                if (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80 =>
            {
                Self::Lan
            }
            None if ["local", "localhost", "home.arpa"]
                .iter()
                .any(|domain| within(&host, domain))
                || !host.contains('.') =>
            {
                Self::Lan
            }
            Some(_) | None => Self::Public,
        }
    }

    /// Its name on the map (`routeKindLabel`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Loopback => "This device",
            Self::Lan => "LAN",
            Self::Tailnet => "Tailscale",
            Self::Vpn => "VPN",
            Self::Public => "Public",
        }
    }
}

/// How a route is doing, from what the window knows (`FleetRouteState`); it never probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteState {
    /// It carries the connection.
    InUse,
    /// Saved, not carrying traffic.
    Standby,
    /// Dialling.
    Trying,
    /// The environment cannot be reached now.
    Down,
    /// Not dialled.
    Idle,
}

impl RouteState {
    /// Its words (`routeStateLabel`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::InUse => "In use",
            Self::Standby => "Standby",
            Self::Trying => "Connecting",
            Self::Down => "Not connected",
            Self::Idle => "Not in use",
        }
    }
}

/// Where an environment's connection is (`EnvironmentConnectionPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Connected.
    Connected,
    /// Dialling for the first time.
    Connecting,
    /// Lost, dialling again.
    Reconnecting,
    /// Not reachable.
    Offline,
    /// Saved, not dialled.
    Available,
}

impl Phase {
    /// A state short enough for a card (`connectionStateText`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Connecting => "Connecting…",
            Self::Reconnecting => "Reconnecting…",
            Self::Offline => "Offline",
            Self::Available => "Not connected",
        }
    }
}

/// What the window knows of the links an environment holds (`FleetOutgoingLinks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    /// Its links, as listed.
    Loaded(Vec<PeerLink>),
    /// Being listed.
    Loading,
    /// Listing failed.
    Error(String),
    /// Connected, but linked environments is off or unsupported there.
    Off,
    /// Not connected: it may hold links this window cannot see.
    Unknown,
}

/// [`Outgoing`] without its links, as a node keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutgoingState {
    /// Listed.
    Loaded,
    /// Being listed.
    Loading,
    /// Listing failed.
    Error,
    /// Linked environments is off there.
    Off,
    /// Not readable from here.
    Unknown,
}

/// An environment the window knows, as the map reads it (`FleetEnvironmentInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentInput {
    /// The window's own id for it (`local`, `remote`, `saved`), which its actions take.
    pub key: String,
    /// Its environment id, when known; links name machines by it.
    pub environment_id: Option<String>,
    /// Its name.
    pub label: String,
    /// Whether it is this computer's own server.
    pub local: bool,
    /// Its connection.
    pub phase: Phase,
    /// Where the window reaches it (`localhost:3773`).
    pub address: String,
    /// The links it holds.
    pub outgoing: Outgoing,
}

/// What a machine on the map is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// This app.
    Client,
    /// An environment the window knows.
    Environment {
        /// The window's id for it.
        key: String,
        /// Whether it is this computer.
        local: bool,
        /// Its connection.
        phase: Phase,
        /// Where the window reaches it.
        address: String,
        /// What is known of its links.
        outgoing: OutgoingState,
        /// Why its links could not be listed.
        outgoing_error: Option<String>,
    },
    /// Known only as another environment's link target.
    Target {
        /// Where the first environment linking to it reaches it.
        address: Option<String>,
    },
}

/// A machine on the map (`FleetNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Its id on the map.
    pub id: String,
    /// Its environment id, when known.
    pub environment_id: Option<String>,
    /// Its name.
    pub label: String,
    /// What it is.
    pub kind: NodeKind,
}

/// A line on the map (`FleetEdge`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edge {
    /// How this app reaches an environment.
    Route {
        /// Its id.
        id: String,
        /// The environment's node.
        to: String,
        /// How it reaches it.
        kind: RouteKind,
        /// How it is doing.
        state: RouteState,
    },
    /// A link one environment holds to another machine.
    Link {
        /// Its id (`link:<from>><to>`).
        id: String,
        /// The environment holding it.
        from: String,
        /// The machine it reaches.
        to: String,
        /// The link.
        link: PeerLink,
        /// How it is doing.
        health: PeerLinkHealth,
    },
}

impl Edge {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Route { id, .. } | Self::Link { id, .. } => id,
        }
    }
}

/// A link edge's parts, borrowed.
#[derive(Debug, Clone, Copy)]
pub struct LinkEdge<'a> {
    /// Its id.
    pub id: &'a str,
    /// The environment holding it.
    pub from: &'a str,
    /// The machine it reaches.
    pub to: &'a str,
    /// The link.
    pub link: &'a PeerLink,
    /// How it is doing.
    pub health: &'a PeerLinkHealth,
}

/// Every machine and line (`FleetGraph`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    /// This app first, then the environments, then machines known only through links.
    pub nodes: Vec<Node>,
    /// Routes, then links.
    pub edges: Vec<Edge>,
}

impl Graph {
    /// The node `id`.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// Its name, or nothing.
    #[must_use]
    pub fn label(&self, id: &str) -> &str {
        self.node(id).map_or("", |node| node.label.as_str())
    }

    /// The links, in order.
    pub fn links(&self) -> impl Iterator<Item = LinkEdge<'_>> {
        self.edges.iter().filter_map(|edge| match edge {
            Edge::Link {
                id,
                from,
                to,
                link,
                health,
            } => Some(LinkEdge {
                id,
                from,
                to,
                link,
                health,
            }),
            Edge::Route { .. } => None,
        })
    }

    /// The link `id`.
    #[must_use]
    pub fn link(&self, id: &str) -> Option<LinkEdge<'_>> {
        self.links().find(|link| link.id == id)
    }
}

/// An environment's node id (`fleetEnvironmentNodeId`).
#[must_use]
pub fn environment_node_id(environment_id: &str) -> String {
    format!("env:{environment_id}")
}

fn route_state(phase: Phase) -> RouteState {
    match phase {
        Phase::Connected => RouteState::InUse,
        Phase::Connecting => RouteState::Trying,
        Phase::Reconnecting | Phase::Offline => RouteState::Down,
        Phase::Available => RouteState::Idle,
    }
}

fn node_id_of(environment: &EnvironmentInput) -> String {
    environment_node_id(
        environment
            .environment_id
            .as_deref()
            .unwrap_or(&environment.key),
    )
}

/// `buildFleetGraph`: one node per machine however often it is named. An environment listed twice
/// and a link to a machine the window knows land on one node.
#[must_use]
pub fn build_graph(client_label: &str, environments: &[EnvironmentInput], now_ms: i64) -> Graph {
    let mut graph = Graph {
        nodes: vec![Node {
            id: CLIENT_ID.to_owned(),
            environment_id: None,
            label: client_label.to_owned(),
            kind: NodeKind::Client,
        }],
        edges: Vec::new(),
    };
    let mut seen: Vec<&EnvironmentInput> = Vec::new();
    for environment in environments {
        let id = node_id_of(environment);
        if graph.node(&id).is_some() {
            continue;
        }
        let (outgoing, outgoing_error) = match &environment.outgoing {
            Outgoing::Loaded(_) => (OutgoingState::Loaded, None),
            Outgoing::Loading => (OutgoingState::Loading, None),
            Outgoing::Error(message) => (OutgoingState::Error, Some(message.clone())),
            Outgoing::Off => (OutgoingState::Off, None),
            Outgoing::Unknown => (OutgoingState::Unknown, None),
        };
        graph.edges.push(Edge::Route {
            id: format!("route:{id}"),
            to: id.clone(),
            kind: RouteKind::of_address(&environment.address),
            state: route_state(environment.phase),
        });
        graph.nodes.push(Node {
            id,
            environment_id: environment.environment_id.clone(),
            label: environment.label.clone(),
            kind: NodeKind::Environment {
                key: environment.key.clone(),
                local: environment.local,
                phase: environment.phase,
                address: environment.address.clone(),
                outgoing,
                outgoing_error,
            },
        });
        seen.push(environment);
    }
    for environment in seen {
        let Outgoing::Loaded(links) = &environment.outgoing else {
            continue;
        };
        let from = node_id_of(environment);
        for link in links {
            let to = environment_node_id(&link.environment_id);
            let id = format!("link:{from}>{to}");
            if to == from || graph.edges.iter().any(|edge| edge.id() == id) {
                continue;
            }
            if graph.node(&to).is_none() {
                graph.nodes.push(Node {
                    id: to.clone(),
                    environment_id: Some(link.environment_id.clone()),
                    label: link.label.clone(),
                    kind: NodeKind::Target {
                        address: link.urls.first().cloned(),
                    },
                });
            }
            graph.edges.push(Edge::Link {
                id,
                from: from.clone(),
                to,
                health: PeerLinkHealth::of(link, now_ms),
                link: link.clone(),
            });
        }
    }
    graph
}

/// The setup in numbers (`fleetSummary` and the links needing attention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Every machine but this app.
    pub machines: usize,
    /// Every link, when the total is known: a list loading, none read or one failed is not "no
    /// links".
    pub links: Option<usize>,
    /// A list is still loading.
    pub loading: bool,
    /// Links that want the user's attention.
    pub attention: usize,
}

/// `fleetSummary`.
#[must_use]
pub fn summary(graph: &Graph) -> Summary {
    let connected: Vec<OutgoingState> = graph
        .nodes
        .iter()
        .filter_map(|node| match &node.kind {
            NodeKind::Environment {
                phase: Phase::Connected,
                outgoing,
                ..
            } => Some(*outgoing),
            _ => None,
        })
        .collect();
    let loading = connected.contains(&OutgoingState::Loading);
    let known = !loading
        && connected.contains(&OutgoingState::Loaded)
        && !connected.contains(&OutgoingState::Error);
    Summary {
        machines: graph.nodes.len().saturating_sub(1),
        links: known.then(|| graph.links().count()),
        loading,
        attention: graph
            .links()
            .filter(|link| link.health.needs_attention())
            .count(),
    }
}

/// Whether `label` holds `query` (`fleetNameMatches`); an empty query matches nothing.
#[must_use]
pub fn name_matches(label: &str, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    !needle.is_empty() && label.to_lowercase().contains(&needle)
}

/// Machines whose name holds `query`, in name order (`fleetSearch`).
#[must_use]
pub fn search(graph: &Graph, query: &str) -> Vec<String> {
    let mut found: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|node| node.kind != NodeKind::Client && name_matches(&node.label, query))
        .collect();
    found.sort_by_key(|node| node.label.to_lowercase());
    found.into_iter().map(|node| node.id.clone()).collect()
}

// ---------------------------------------------------------------------------------------------
// Layout

/// A box on the map, in map points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left.
    pub x: f32,
    /// Top.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Whether it comes within `gap` of `other`.
    #[must_use]
    pub fn overlaps(self, other: Self, gap: f32) -> bool {
        other.x < self.x + self.w + gap
            && self.x < other.x + other.w + gap
            && other.y < self.y + self.h + gap
            && self.y < other.y + other.h + gap
    }
}

/// One step of a line, in map points (an SVG path's absolute commands).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    /// Starts a line.
    Move([f32; 2]),
    /// A straight run.
    Line([f32; 2]),
    /// A quadratic turn: control, end.
    Quad([f32; 2], [f32; 2]),
    /// A cubic Bézier: two controls, end.
    Cubic([f32; 2], [f32; 2], [f32; 2]),
}

/// A line's steps.
pub type Wire = Vec<Seg>;

/// An arrowhead's tip and the way it points (`FleetArrow`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arrow {
    /// Tip.
    pub x: f32,
    /// Tip.
    pub y: f32,
    /// `1.0` points right, `-1.0` left.
    pub dir: f32,
}

/// A route's line and where its kind is named (`FleetRouteGeometry`).
#[derive(Debug, Clone, PartialEq)]
pub struct RouteGeometry {
    /// The line.
    pub wire: Wire,
    /// The name's pill, on the wire just before the environment.
    pub pill: Rect,
}

/// Where a link between environments names its access (`FleetLinkBadge`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Badge {
    /// Its room.
    pub rect: Rect,
    /// It hangs off its lane rightward; otherwise leftward, its right edge at the lane.
    pub grows_right: bool,
    /// No clear place: shown only while its link is selected.
    pub on_demand: bool,
}

/// A link's line (`FleetLinkGeometry`).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkGeometry {
    /// The line.
    pub wire: Wire,
    /// Its arrowhead.
    pub arrow: Arrow,
    /// Where a link between two environments names its access; a target's card shows its own.
    pub badge: Option<Badge>,
}

/// A column's heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    /// This app.
    Client,
    /// The environments.
    Environments,
    /// Machines known only through links.
    Targets,
}

impl Column {
    /// Its heading (`COLUMN_TITLES`).
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Client => "This app",
            Self::Environments => "Environments",
            Self::Targets => "Linked machines",
        }
    }
}

/// Where everything is drawn (`FleetLayout`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    /// Every machine's card.
    pub nodes: HashMap<String, Rect>,
    /// Every route's line and name.
    pub routes: HashMap<String, RouteGeometry>,
    /// Every link's line.
    pub links: HashMap<String, LinkGeometry>,
    /// Where an environment's link handle sits, on its right edge.
    pub handles: HashMap<String, [f32; 2]>,
    /// Where each column starts.
    pub columns: Vec<(Column, f32)>,
    /// The map's extent.
    pub width: f32,
    /// The map's extent.
    pub height: f32,
}

const HEADER: f32 = 28.0;
const CLIENT_HEIGHT: f32 = 44.0;
const PILL_HEIGHT: f32 = 18.0;
const ROUTE_PITCH: f32 = 22.0;
const PILL_OVERHANG: f32 = 9.0;
const CARD_HEIGHT: f32 = 56.0;
const CARD_TWO_LINES: f32 = 68.0;
/// The most characters of a name the narrowest card sets on one line.
const CARD_NAME_LINE: usize = 13;
const ROUTE_ENTRY_PITCH: f32 = 4.0;
const ROUTE_ENTRY_SPREAD: f32 = 10.0;
const TARGET_HEIGHT: f32 = 44.0;
const GROUP_GAP: f32 = 28.0;
const BAY_GAP: f32 = 12.0;
const ARROW_LENGTH: f32 = 6.0;
const ENTRY_PITCH: f32 = 14.0;
const BETWEEN_STEP: f32 = 14.0;
const LANE_PITCH: f32 = 12.0;
const PORT_FIRST: f32 = 10.0;
const PORT_MARGIN: f32 = 4.0;
const CORNER: f32 = 8.0;
const BADGE_WIDTH: f32 = 120.0;
const BADGE_HEIGHT: f32 = 20.0;
const BADGE_OVERHANG: f32 = 5.0;
const BADGE_GAP: f32 = 4.0;

/// Every horizontal measure the map can give up or take (`FleetMetrics`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    app: f32,
    wire: f32,
    pill: f32,
    pill_gap: f32,
    card: f32,
    target: f32,
    link_run: f32,
    between_first: f32,
    between_last: f32,
}

const REGULAR: Metrics = Metrics {
    app: 136.0,
    wire: 72.0,
    pill: 82.0,
    pill_gap: 20.0,
    card: 164.0,
    target: 188.0,
    link_run: 92.0,
    between_first: 16.0,
    between_last: 6.0,
};
const COMPACT: Metrics = Metrics {
    app: 124.0,
    wire: 28.0,
    pill: 72.0,
    pill_gap: 14.0,
    card: 148.0,
    target: 146.0,
    link_run: 36.0,
    between_first: 14.0,
    between_last: 4.0,
};
const ROOMY: Metrics = Metrics {
    app: 148.0,
    wire: 112.0,
    pill: 88.0,
    pill_gap: 26.0,
    card: 180.0,
    target: 220.0,
    link_run: 132.0,
    between_first: 16.0,
    between_last: 6.0,
};

fn mix(from: Metrics, to: Metrics, t: f32) -> Metrics {
    let at = |a: f32, b: f32| (a + (b - a) * t).floor();
    Metrics {
        app: at(from.app, to.app),
        wire: at(from.wire, to.wire),
        pill: at(from.pill, to.pill),
        pill_gap: at(from.pill_gap, to.pill_gap),
        card: at(from.card, to.card),
        target: at(from.target, to.target),
        link_run: at(from.link_run, to.link_run),
        between_first: at(from.between_first, to.between_first),
        between_last: at(from.between_last, to.between_last),
    }
}

/// The canvas width a layout is made for: steps of 16, so a resize relays it rarely.
#[must_use]
pub fn layout_width(canvas_width: f32) -> f32 {
    (canvas_width / 16.0).floor() * 16.0
}

/// `layoutFleetGraph`: the map at `canvas_width`, giving up wire runs and card width before the
/// fit has to shrink it, and taking more of each on a wide canvas, up to a point.
#[must_use]
pub fn layout(graph: &Graph, canvas_width: Option<f32>) -> Layout {
    let regular = layout_at(graph, REGULAR);
    let Some(canvas_width) = canvas_width else {
        return regular;
    };
    let room = canvas_width - fit_padding(canvas_width) * 2.0;
    let narrow = room < regular.width;
    let wanted = if narrow { room } else { room / FIT_MAX_SCALE };
    if !narrow && wanted <= regular.width {
        return regular;
    }
    let limit = if narrow { COMPACT } else { ROOMY };
    let end = layout_at(graph, limit);
    if (narrow && end.width >= wanted) || (!narrow && end.width <= wanted) {
        return end;
    }
    let t = (wanted - regular.width) / (end.width - regular.width);
    layout_at(graph, mix(REGULAR, limit, t))
}

/// Straight to `fan_x`, then a curve that leaves and arrives level (`sCurve`).
fn s_curve(x0: f32, y0: f32, x1: f32, y1: f32, fan_x: f32) -> Wire {
    let reach = ((x1 - fan_x) * 0.6).min(24.0).max((x1 - fan_x) / 2.0);
    let mut wire = vec![Seg::Move([x0, y0])];
    if fan_x > x0 {
        wire.push(Seg::Line([fan_x, y0]));
    }
    wire.push(Seg::Cubic([fan_x + reach, y0], [x1 - reach, y1], [x1, y1]));
    wire
}

/// Across, down a vertical run at `via_x`, across again, with rounded turns (`elbowPath`).
fn elbow(x0: f32, y0: f32, via_x: f32, x1: f32, y1: f32) -> Wire {
    let dy = y1 - y0;
    if dy.abs() < 1.0 {
        return vec![Seg::Move([x0, y0]), Seg::Line([x1, y0])];
    }
    let r = CORNER
        .min(dy.abs() / 2.0)
        .min((via_x - x0).abs())
        .min((x1 - via_x).abs());
    let sy = dy.signum();
    let in_x = (via_x - x0).signum();
    let out_x = (x1 - via_x).signum();
    vec![
        Seg::Move([x0, y0]),
        Seg::Line([via_x - in_x * r, y0]),
        Seg::Quad([via_x, y0], [via_x, y0 + sy * r]),
        Seg::Line([via_x, y1 - sy * r]),
        Seg::Quad([via_x, y1], [via_x + out_x * r, y1]),
        Seg::Line([x1, y1]),
    ]
}

struct BayItem<'a> {
    target: &'a str,
    label: &'a str,
    access: PeerAccess,
    entries: Vec<LinkEdge<'a>>,
}

/// Counts as points: a map has a handful of machines and lanes.
#[allow(clippy::cast_precision_loss)]
fn points(count: usize) -> f32 {
    count as f32
}

#[allow(clippy::too_many_lines)] // One pass, in the web's order, so the two read side by side.
fn layout_at(graph: &Graph, metrics: Metrics) -> Layout {
    let mut out = Layout::default();
    let hosts: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, NodeKind::Environment { .. }))
        .collect();
    let host_index: HashMap<&str, usize> = hosts
        .iter()
        .enumerate()
        .map(|(index, host)| (host.id.as_str(), index))
        .collect();
    let index_of = |id: &str| host_index.get(id).copied().unwrap_or(0);
    let mut routes_of: HashMap<&str, Vec<&Edge>> = HashMap::new();
    for edge in &graph.edges {
        if let Edge::Route { to, .. } = edge {
            routes_of.entry(to.as_str()).or_default().push(edge);
        }
    }
    let links: Vec<LinkEdge<'_>> = graph.links().collect();

    // Machines known only through links, each in the bay of the middle host linking to it.
    let mut items: Vec<BayItem<'_>> = Vec::new();
    for node in &graph.nodes {
        if !matches!(node.kind, NodeKind::Target { .. }) {
            continue;
        }
        let mut entries: Vec<LinkEdge<'_>> = links
            .iter()
            .copied()
            .filter(|link| link.to == node.id)
            .collect();
        if entries.is_empty() {
            continue;
        }
        entries.sort_by_key(|link| index_of(link.from));
        items.push(BayItem {
            target: &node.id,
            label: &node.label,
            access: entries[0].link.access,
            entries,
        });
    }
    items.sort_by(|left, right| {
        right
            .access
            .cmp(&left.access)
            .then_with(|| left.label.to_lowercase().cmp(&right.label.to_lowercase()))
            .then_with(|| left.target.cmp(right.target))
    });
    let mut bay_of: HashMap<&str, Vec<BayItem<'_>>> = HashMap::new();
    for item in items {
        let host = item.entries[(item.entries.len() - 1) / 2].from;
        bay_of.entry(host).or_default().push(item);
    }

    // Links between environments: shorter ones nearer the cards; two share a lane when no host
    // lies between both pairs.
    let reach = |link: &LinkEdge<'_>| index_of(link.to).abs_diff(index_of(link.from));
    let low = |link: &LinkEdge<'_>| index_of(link.from).min(index_of(link.to));
    let high = |link: &LinkEdge<'_>| index_of(link.from).max(index_of(link.to));
    let mut between: Vec<LinkEdge<'_>> = links
        .iter()
        .copied()
        .filter(|link| host_index.contains_key(link.from) && host_index.contains_key(link.to))
        .collect();
    between.sort_by(|left, right| reach(left).cmp(&reach(right)).then(left.id.cmp(right.id)));
    let mut lanes: Vec<Vec<LinkEdge<'_>>> = Vec::new();
    let mut lane_of: HashMap<&str, usize> = HashMap::new();
    for link in &between {
        let mut index = 0;
        while lanes.get(index).is_some_and(|lane| {
            lane.iter()
                .any(|other| low(other).max(low(link)) < high(other).min(high(link)))
        }) {
            index += 1;
        }
        lane_of.insert(link.id, index);
        if lanes.len() <= index {
            lanes.push(Vec::new());
        }
        lanes[index].push(*link);
    }
    // Each arrowhead has its own port, the outer lane's nearer the middle; links out on a side
    // share one.
    let side = |from: &str, to: &str| -> i8 {
        match index_of(to).cmp(&index_of(from)) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    };
    let mut leaves: Vec<(&str, i8)> = Vec::new();
    let mut arrivals: HashMap<(&str, i8), Vec<&str>> = HashMap::new();
    for link in &between {
        let down = side(link.from, link.to);
        leaves.push((link.from, down));
        arrivals.entry((link.to, -down)).or_default().push(link.id);
    }
    for ports in arrivals.values_mut() {
        ports.sort_by_key(|id| std::cmp::Reverse(lane_of[id]));
    }
    let routes_into = |id: &str| routes_of.get(id).map_or(0, Vec::len);
    let card_height = |host: &Node| {
        if host.label.chars().count() > CARD_NAME_LINE {
            CARD_TWO_LINES
        } else {
            CARD_HEIGHT
        }
    };
    let route_entry_pitch = |id: &str| {
        let count = routes_into(id);
        if count < 2 {
            0.0
        } else {
            ROUTE_ENTRY_PITCH.min(ROUTE_ENTRY_SPREAD / points(count - 1))
        }
    };
    let routes_extent = |id: &str| points(routes_into(id).max(1) - 1) * route_entry_pitch(id) * 0.5;
    let port_pitch = |host: &Node, side: i8| {
        let key = (host.id.as_str(), side);
        let ports = usize::from(leaves.contains(&key)) + arrivals.get(&key).map_or(0, Vec::len);
        let room = card_height(host) / 2.0 - PORT_MARGIN - routes_extent(&host.id) - PORT_FIRST;
        if ports < 2 {
            0.0
        } else {
            LANE_PITCH.min(room / points(ports - 1))
        }
    };
    let pills_height = |id: &str| points(routes_into(id).max(1) - 1) * ROUTE_PITCH + PILL_HEIGHT;

    let pill_x = metrics.app + metrics.wire;
    let card_x = pill_x
        + metrics.pill
        + metrics.pill_gap
        + if lanes.is_empty() {
            0.0
        } else {
            metrics.between_last + points(lanes.len() - 1) * BETWEEN_STEP + metrics.between_first
        };
    let card_right = card_x + metrics.card;

    // Rows top to bottom: a card, and the machines it links to beside it.
    let mut anchors: HashMap<&str, f32> = HashMap::new();
    let mut rest_centers: Vec<f32> = Vec::new();
    let mut placed: Vec<(&BayItem<'_>, f32, f32)> = Vec::new();
    let mut y = HEADER;
    let mut card_floor = f32::NEG_INFINITY;
    let mut bay_floor = f32::NEG_INFINITY;
    for host in &hosts {
        let own = card_height(host);
        let rest = own.max(pills_height(&host.id) - PILL_OVERHANG * 2.0);
        let bay = bay_of.get(host.id.as_str());
        let sizes: Vec<f32> = bay.map_or_else(Vec::new, |items| {
            items
                .iter()
                .map(|item| TARGET_HEIGHT.max(20.0 + points(item.entries.len() - 1) * ENTRY_PITCH))
                .collect()
        });
        let bay_height = sizes.iter().map(|height| height + BAY_GAP).sum::<f32>() - BAY_GAP;
        let row_height = rest.max(bay_height);
        let rest_y = y + (row_height - rest) / 2.0;
        let card_y = rest_y.max(card_floor);
        let anchor = card_y + rest / 2.0;
        out.nodes.insert(
            host.id.clone(),
            Rect {
                x: card_x,
                y: anchor - own / 2.0,
                w: metrics.card,
                h: own,
            },
        );
        anchors.insert(&host.id, anchor);
        out.handles.insert(host.id.clone(), [card_right, anchor]);
        rest_centers.push(rest_y + rest / 2.0);
        card_floor = card_y + rest + GROUP_GAP;
        let mut item_y = y + (row_height - bay_height) / 2.0;
        if let Some(items) = bay {
            for (item, height) in items.iter().zip(&sizes) {
                let at = item_y.max(bay_floor);
                placed.push((item, at, *height));
                bay_floor = at + height + BAY_GAP;
                item_y += height + BAY_GAP;
            }
        }
        y += row_height + GROUP_GAP;
    }
    let mut height = (HEADER + CLIENT_HEIGHT)
        .max(y - GROUP_GAP)
        .max(card_floor - GROUP_GAP)
        .max(bay_floor - BAY_GAP);
    let center_of = |id: &str| anchors.get(id).copied().unwrap_or(HEADER);

    // Lines into machines known only through links.
    let fan_x = card_right;
    let bay_x = fan_x + metrics.link_run;
    let end_x = bay_x - ARROW_LENGTH;
    let mut width = fan_x;
    for (item, item_y, item_height) in &placed {
        width = width.max(bay_x + metrics.target);
        out.nodes.insert(
            item.target.to_owned(),
            Rect {
                x: bay_x,
                y: *item_y,
                w: metrics.target,
                h: *item_height,
            },
        );
        let count = points(item.entries.len());
        for (index, entry) in item.entries.iter().enumerate() {
            let target_y =
                item_y + item_height / 2.0 + (points(index) - (count - 1.0) / 2.0) * ENTRY_PITCH;
            out.links.insert(
                entry.id.to_owned(),
                LinkGeometry {
                    wire: s_curve(card_right, center_of(entry.from), end_x, target_y, fan_x),
                    arrow: Arrow {
                        x: bay_x,
                        y: target_y,
                        dir: 1.0,
                    },
                    badge: None,
                },
            );
        }
    }

    let client_y = match (rest_centers.first(), rest_centers.last()) {
        (Some(first), Some(last)) => f32::midpoint(*first, *last),
        _ => HEADER + CLIENT_HEIGHT / 2.0,
    };
    out.nodes.insert(
        CLIENT_ID.to_owned(),
        Rect {
            x: 0.0,
            y: client_y - CLIENT_HEIGHT / 2.0,
            w: metrics.app,
            h: CLIENT_HEIGHT,
        },
    );

    // Wires leave this app a little apart, in the order they arrive, so they never cross; each
    // is named in a column beside its card, then closes up into the card's edge.
    let mut wires: Vec<(&Edge, f32, f32)> = Vec::new();
    for host in &hosts {
        let center = center_of(&host.id);
        let routes = routes_of.get(host.id.as_str()).cloned().unwrap_or_default();
        let count = points(routes.len());
        for (index, edge) in routes.into_iter().enumerate() {
            let offset = points(index) - (count - 1.0) / 2.0;
            wires.push((
                edge,
                center + offset * ROUTE_PITCH,
                center + offset * route_entry_pitch(&host.id),
            ));
        }
    }
    let pill_right = pill_x + metrics.pill;
    let close_x = pill_right + metrics.pill_gap;
    let fan = (CLIENT_HEIGHT - 20.0).min(points(wires.len().saturating_sub(1)) * 4.0);
    let last = points(wires.len().saturating_sub(1).max(1));
    let mut pills: Vec<Rect> = Vec::new();
    for (index, (edge, port_y, entry_y)) in wires.iter().enumerate() {
        let start_y = if wires.len() < 2 {
            client_y
        } else {
            client_y + (points(index) / last - 0.5) * fan
        };
        let mut wire = s_curve(metrics.app, start_y, pill_x, *port_y, metrics.app);
        wire.push(Seg::Line([pill_right, *port_y]));
        if (entry_y - port_y).abs() > f32::EPSILON {
            wire.push(Seg::Cubic(
                [pill_right + metrics.pill_gap / 2.0, *port_y],
                [close_x - metrics.pill_gap / 2.0, *entry_y],
                [close_x, *entry_y],
            ));
        }
        wire.push(Seg::Line([card_x, *entry_y]));
        let pill = Rect {
            x: pill_x,
            y: port_y - PILL_HEIGHT / 2.0,
            w: metrics.pill,
            h: PILL_HEIGHT,
        };
        height = height.max(pill.y + pill.h);
        pills.push(pill);
        out.routes
            .insert(edge.id().to_owned(), RouteGeometry { wire, pill });
    }

    // A link between environments names its access on its own lane, in a gap between two cards,
    // clear of every other lane, name, card and route pill; where none is, only while selected.
    let port_y = |link: &LinkEdge<'_>, host_id: &str| {
        let other = if link.from == host_id {
            link.to
        } else {
            link.from
        };
        let side = side(host_id, other);
        let key = (host_id, side);
        let port = if link.from == host_id {
            0
        } else {
            usize::from(leaves.contains(&key))
                + arrivals
                    .get(&key)
                    .and_then(|ports| ports.iter().position(|id| *id == link.id))
                    .unwrap_or(0)
        };
        let pitch = graph
            .node(host_id)
            .map_or(0.0, |host| port_pitch(host, side));
        center_of(host_id)
            + f32::from(side) * (routes_extent(host_id) + PORT_FIRST + points(port) * pitch)
    };
    let runs: Vec<(LinkEdge<'_>, f32, f32, f32)> = between
        .iter()
        .map(|link| {
            (
                *link,
                card_x - metrics.between_first - points(lane_of[link.id]) * BETWEEN_STEP,
                port_y(link, link.from),
                port_y(link, link.to),
            )
        })
        .collect();
    let mut badges: Vec<Rect> = Vec::new();
    for (link, x, from_y, to_y) in &runs {
        let mut gaps: Vec<f32> = Vec::new();
        for index in low(link)..high(link) {
            let above = out.nodes[&hosts[index].id];
            let below = out.nodes[&hosts[index + 1].id];
            gaps.push(above.y + above.h + GROUP_GAP / 2.0);
            gaps.push(below.y - GROUP_GAP / 2.0);
        }
        if index_of(link.to) < index_of(link.from) {
            gaps.reverse();
        }
        let place = |at: f32, right: bool| Rect {
            x: if right {
                x - BADGE_OVERHANG
            } else {
                x + BADGE_OVERHANG - BADGE_WIDTH
            },
            y: at - BADGE_HEIGHT / 2.0,
            w: BADGE_WIDTH,
            h: BADGE_HEIGHT,
        };
        let options: Vec<(Rect, bool)> = gaps
            .iter()
            .flat_map(|at| [(place(*at, true), true), (place(*at, false), false)])
            .collect();
        let clear = options.iter().copied().find(|(option, _)| {
            let lanes_clear = !runs.iter().any(|(other, other_x, a, b)| {
                other.id != link.id
                    && *other_x > option.x
                    && *other_x < option.x + option.w
                    && a.min(*b) < option.y + option.h
                    && a.max(*b) > option.y
            });
            lanes_clear
                && !badges
                    .iter()
                    .any(|badge| badge.overlaps(*option, BADGE_GAP))
                && !pills.iter().any(|pill| pill.overlaps(*option, 0.0))
                && !out.nodes.values().any(|card| card.overlaps(*option, 0.0))
        });
        if let Some((clear, _)) = clear {
            badges.push(clear);
        }
        let badge = clear
            .map(|(rect, grows_right)| Badge {
                rect,
                grows_right,
                on_demand: false,
            })
            .or_else(|| {
                options.first().map(|(rect, grows_right)| Badge {
                    rect: *rect,
                    grows_right: *grows_right,
                    on_demand: true,
                })
            });
        out.links.insert(
            link.id.to_owned(),
            LinkGeometry {
                wire: elbow(card_x, *from_y, *x, card_x - ARROW_LENGTH, *to_y),
                arrow: Arrow {
                    x: card_x,
                    y: *to_y,
                    dir: 1.0,
                },
                badge,
            },
        );
    }

    out.columns.push((Column::Client, 0.0));
    if !hosts.is_empty() {
        out.columns.push((Column::Environments, card_x));
    }
    if !placed.is_empty() {
        out.columns.push((Column::Targets, bay_x));
    }
    out.width = width;
    out.height = height;
    out
}

// ---------------------------------------------------------------------------------------------
// The view

/// How the map is drawn into its canvas: map point `p` lands at `p * scale + (x, y)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewTransform {
    /// Offset.
    pub x: f32,
    /// Offset.
    pub y: f32,
    /// Scale.
    pub scale: f32,
}

impl ViewTransform {
    /// Map point `[x, y]` in canvas points.
    #[must_use]
    pub fn point(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [x * self.scale + self.x, y * self.scale + self.y]
    }

    /// `rect` in canvas points.
    #[must_use]
    pub fn rect(self, rect: Rect) -> Rect {
        let [x, y] = self.point([rect.x, rect.y]);
        Rect {
            x,
            y,
            w: rect.w * self.scale,
            h: rect.h * self.scale,
        }
    }
}

const MIN_SCALE: f32 = 0.3;
const MAX_SCALE: f32 = 2.0;
/// A small setup is enlarged to fill the canvas, but not until two machines look like a poster.
const FIT_MAX_SCALE: f32 = 1.15;
/// The canvas's least and most height.
pub const CANVAS_HEIGHT: (f32, f32) = (180.0, 840.0);
/// What one press of zoom in multiplies the scale by; zoom out divides by it.
pub const ZOOM_STEP: f32 = 1.25;

fn fit_padding(canvas_width: f32) -> f32 {
    if canvas_width < 720.0 { 16.0 } else { 28.0 }
}

fn fit_scale(available: f32, extent: f32, padding: f32) -> f32 {
    ((available - padding * 2.0) / extent.max(1.0)).max(0.01)
}

/// `fitFleetLayout`: the whole map centred at the largest scale that shows all of it.
#[must_use]
pub fn fit(layout: &Layout, viewport: (f32, f32)) -> ViewTransform {
    let padding = fit_padding(viewport.0);
    let scale = FIT_MAX_SCALE
        .min(fit_scale(viewport.0, layout.width, padding))
        .min(fit_scale(viewport.1, layout.height, padding));
    ViewTransform {
        scale,
        x: (viewport.0 - layout.width * scale) / 2.0,
        y: (viewport.1 - layout.height * scale) / 2.0,
    }
}

/// `fleetCanvasHeight`: the fitted map plus padding, within [`CANVAS_HEIGHT`].
#[must_use]
pub fn canvas_height(layout: &Layout, width: f32) -> f32 {
    let padding = fit_padding(width);
    let scale = FIT_MAX_SCALE.min(fit_scale(width, layout.width, padding));
    (layout.height * scale + padding * 2.0)
        .ceil()
        .clamp(CANVAS_HEIGHT.0, CANVAS_HEIGHT.1)
}

/// `zoomFleetView`: zooms by `factor`, keeping the map point under `anchor` where it is. Zooming
/// out stops at the fit when that is below the manual least.
#[must_use]
pub fn zoom(view: ViewTransform, factor: f32, anchor: [f32; 2], fit_scale: f32) -> ViewTransform {
    let floor = MIN_SCALE.min(fit_scale).min(view.scale);
    let scale = (view.scale * factor).clamp(floor, MAX_SCALE);
    let ratio = scale / view.scale;
    ViewTransform {
        scale,
        x: anchor[0] - (anchor[0] - view.x) * ratio,
        y: anchor[1] - (anchor[1] - view.y) * ratio,
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing helpers

fn bezier_steps(from: [f32; 2], to: [f32; 2], scale: f32) -> u16 {
    let length = ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt() * scale;
    // Held to 6..=48 before the cast, so it always fits.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = (length / 3.0).ceil().clamp(6.0, 48.0) as u16;
    steps
}

/// The Bernstein sum of `points` under `weights`.
fn blend(points: &[[f32; 2]], weights: &[f32]) -> [f32; 2] {
    points
        .iter()
        .zip(weights)
        .fold([0.0, 0.0], |[x, y], (point, weight)| {
            [x + point[0] * weight, y + point[1] * weight]
        })
}

/// Points along `wire` in canvas points, curves cut into runs of about three points.
#[must_use]
pub fn flatten(wire: &[Seg], view: ViewTransform) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut at = [0.0, 0.0];
    for seg in wire {
        match *seg {
            Seg::Move(p) | Seg::Line(p) => {
                at = p;
                out.push(view.point(p));
            }
            Seg::Quad(control, end) => {
                let steps = bezier_steps(at, end, view.scale);
                for step in 1..=steps {
                    let t = f32::from(step) / f32::from(steps);
                    let rest = 1.0 - t;
                    let weights = [rest * rest, 2.0 * rest * t, t * t];
                    out.push(view.point(blend(&[at, control, end], &weights)));
                }
                at = end;
            }
            Seg::Cubic(first, second, end) => {
                let steps = bezier_steps(at, end, view.scale);
                for step in 1..=steps {
                    let t = f32::from(step) / f32::from(steps);
                    let rest = 1.0 - t;
                    let weights = [
                        rest * rest * rest,
                        3.0 * rest * rest * t,
                        3.0 * rest * t * t,
                        t * t * t,
                    ];
                    out.push(view.point(blend(&[at, first, second, end], &weights)));
                }
                at = end;
            }
        }
    }
    out.dedup();
    out
}

/// `points` cut into dashes of `pattern` (on, off, on, off…), as `stroke-dasharray` does.
#[must_use]
pub fn dashes(line: &[[f32; 2]], pattern: &[f32]) -> Vec<Vec<[f32; 2]>> {
    if pattern.is_empty() || pattern.iter().sum::<f32>() <= 0.0 || line.len() < 2 {
        return vec![line.to_vec()];
    }
    let mut runs: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut index = 0;
    let mut left = pattern[0];
    let mut on = true;
    let mut current = vec![line[0]];
    for pair in line.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        let mut length = ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt();
        while length > left {
            let t = left / length;
            let cut = [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
            ];
            if on {
                current.push(cut);
                runs.push(std::mem::take(&mut current));
            } else {
                current = vec![cut];
            }
            on = !on;
            length -= left;
            from = cut;
            index = (index + 1) % pattern.len();
            left = pattern[index];
        }
        left -= length;
        if on {
            current.push(to);
        }
    }
    if on && current.len() > 1 {
        runs.push(current);
    }
    runs
}

#[cfg(test)]
mod tests {
    use t3_client_runtime::peer_links::PeerLinkStatus;

    use super::*;

    const NOW: i64 = 1_796_649_600_000;
    const DAY: i64 = 86_400_000;

    fn link(id: &str, label: &str, access: PeerAccess, error: Option<&str>) -> PeerLink {
        PeerLink {
            environment_id: id.to_owned(),
            label: label.to_owned(),
            urls: vec![format!("https://{id}.tail.ts.net")],
            access,
            linked_at_ms: NOW - DAY,
            expires_at_ms: NOW + 90 * DAY,
            last_reached_at_ms: Some(NOW),
            last_error: error.map(str::to_owned),
            status: PeerLinkStatus::Reachable,
        }
    }

    fn environment(
        key: &str,
        id: &str,
        label: &str,
        phase: Phase,
        outgoing: Outgoing,
    ) -> EnvironmentInput {
        EnvironmentInput {
            key: key.to_owned(),
            environment_id: Some(id.to_owned()),
            label: label.to_owned(),
            local: key == "local",
            phase,
            address: if key == "local" {
                "127.0.0.1:3773".to_owned()
            } else {
                format!("{id}.example.com")
            },
            outgoing,
        }
    }

    fn fleet() -> Graph {
        build_graph(
            "This device",
            &[
                environment(
                    "local",
                    "mac",
                    "Omar's MacBook Pro",
                    Phase::Connected,
                    Outgoing::Loaded(vec![
                        link("boat", "Boat", PeerAccess::FullAccess, None),
                        link(
                            "insta",
                            "InstaBox",
                            PeerAccess::ReadOnly,
                            Some("Session revoked"),
                        ),
                    ]),
                ),
                environment("saved", "boat", "Boat", Phase::Available, Outgoing::Unknown),
            ],
            NOW,
        )
    }

    #[test]
    fn the_graph_has_one_node_per_machine_and_a_line_per_route_and_link() {
        let graph = fleet();
        let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["client", "env:mac", "env:boat", "env:insta"]);
        assert!(matches!(graph.nodes[3].kind, NodeKind::Target { .. }));
        let routes: Vec<(RouteKind, RouteState)> = graph
            .edges
            .iter()
            .filter_map(|edge| match edge {
                Edge::Route { kind, state, .. } => Some((*kind, *state)),
                Edge::Link { .. } => None,
            })
            .collect();
        assert_eq!(
            routes,
            [
                (RouteKind::Loopback, RouteState::InUse),
                (RouteKind::Public, RouteState::Idle)
            ]
        );
        let links: Vec<(&str, &str, bool)> = graph
            .links()
            .map(|link| (link.from, link.to, link.health.needs_attention()))
            .collect();
        assert_eq!(
            links,
            [
                ("env:mac", "env:boat", false),
                ("env:mac", "env:insta", true)
            ]
        );
        assert_eq!(
            summary(&graph),
            Summary {
                machines: 3,
                links: Some(2),
                loading: false,
                attention: 1
            }
        );
    }

    #[test]
    fn a_loading_or_failed_list_is_not_no_links() {
        let one = |outgoing| {
            build_graph(
                "This device",
                &[environment(
                    "local",
                    "mac",
                    "Mac",
                    Phase::Connected,
                    outgoing,
                )],
                NOW,
            )
        };
        let loading = summary(&one(Outgoing::Loading));
        assert_eq!((loading.links, loading.loading), (None, true));
        assert_eq!(summary(&one(Outgoing::Error("no".into()))).links, None);
        let alone = summary(&one(Outgoing::Loaded(Vec::new())));
        assert_eq!((alone.links, alone.machines), (Some(0), 1));
    }

    #[test]
    fn search_finds_machines_by_name_in_name_order() {
        let graph = fleet();
        assert_eq!(search(&graph, "box"), ["env:insta"]);
        assert_eq!(search(&graph, "  O "), ["env:boat", "env:insta", "env:mac"]);
        assert!(search(&graph, "").is_empty());
        assert!(
            search(&graph, "device").is_empty(),
            "this app is not a machine to find"
        );
    }

    #[test]
    fn route_kinds_follow_the_address() {
        for (address, kind) in [
            ("localhost:3773", RouteKind::Loopback),
            ("http://127.0.0.1:3773", RouteKind::Loopback),
            ("[::1]:3773", RouteKind::Loopback),
            ("boat.tail1234.ts.net", RouteKind::Tailnet),
            ("100.101.1.2:3773", RouteKind::Vpn),
            ("192.168.1.20:3773", RouteKind::Lan),
            ("mac.local", RouteKind::Lan),
            ("https://t3.example.com", RouteKind::Public),
            ("8.8.8.8", RouteKind::Public),
        ] {
            assert_eq!(RouteKind::of_address(address), kind, "{address}");
        }
    }

    #[test]
    fn the_layout_puts_environments_in_a_column_with_links_left_and_targets_right() {
        let graph = fleet();
        let layout = layout(&graph, None);
        let client = layout.nodes["client"];
        let mac = layout.nodes["env:mac"];
        let boat = layout.nodes["env:boat"];
        let insta = layout.nodes["env:insta"];
        assert!(
            (mac.x - boat.x).abs() < f32::EPSILON,
            "environments share a column"
        );
        assert!(mac.y + mac.h < boat.y, "and stack in order");
        assert!(client.x + client.w < mac.x, "this app is left of them");
        assert!(
            insta.x > mac.x + mac.w,
            "a machine known by a link is right of them"
        );
        let between = &layout.links["link:env:mac>env:boat"];
        let identity = ViewTransform {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
        };
        assert!(
            flatten(&between.wire, identity)
                .iter()
                .all(|[x, _]| *x <= mac.x),
            "a link between environments keeps left of the cards"
        );
        assert!(
            (between.arrow.x - boat.x).abs() < f32::EPSILON,
            "and points into its target's edge"
        );
        let badge = between.badge.expect("a link names its access");
        assert!(!badge.on_demand, "with room to spare");
        assert!(layout.links["link:env:mac>env:insta"].badge.is_none());
        for (id, route) in &layout.routes {
            for (other, rect) in &layout.nodes {
                assert!(!route.pill.overlaps(*rect, 0.0), "{id} pill clears {other}");
            }
            assert!(
                !route.pill.overlaps(badge.rect, 0.0),
                "{id} pill clears the badge"
            );
        }
        let columns: Vec<Column> = layout.columns.iter().map(|(column, _)| *column).collect();
        assert_eq!(
            columns,
            [Column::Client, Column::Environments, Column::Targets]
        );
        assert!(layout.width >= insta.x + insta.w && layout.height >= boat.y + boat.h);
    }

    #[test]
    fn the_view_fits_zooms_about_a_point_and_stays_within_its_bounds() {
        let layout = layout(&fleet(), Some(800.0));
        let fitted = fit(&layout, (800.0, 360.0));
        assert!(fitted.scale <= FIT_MAX_SCALE);
        assert!(
            (fitted.x * 2.0 + layout.width * fitted.scale - 800.0).abs() < 0.01,
            "centred"
        );
        let anchor = [400.0, 180.0];
        let zoomed = zoom(fitted, ZOOM_STEP, anchor, fitted.scale);
        assert!((zoomed.scale - fitted.scale * ZOOM_STEP).abs() < 1e-4);
        let under = |view: ViewTransform| {
            [
                (anchor[0] - view.x) / view.scale,
                (anchor[1] - view.y) / view.scale,
            ]
        };
        let (before, after) = (under(fitted), under(zoomed));
        assert!((before[0] - after[0]).abs() < 1e-3 && (before[1] - after[1]).abs() < 1e-3);
        let mut outward = zoomed;
        for _ in 0..40 {
            outward = zoom(outward, 1.0 / ZOOM_STEP, anchor, fitted.scale);
        }
        assert!(
            (outward.scale - MIN_SCALE.min(fitted.scale)).abs() < 1e-4,
            "out stops at the floor"
        );
        let mut inward = fitted;
        for _ in 0..40 {
            inward = zoom(inward, ZOOM_STEP, anchor, fitted.scale);
        }
        assert!((inward.scale - MAX_SCALE).abs() < 1e-4, "in stops at twice");
        let height = canvas_height(&layout, 800.0);
        assert!((CANVAS_HEIGHT.0..=CANVAS_HEIGHT.1).contains(&height));
    }

    #[test]
    fn dashes_follow_the_pattern_along_the_line() {
        let runs = dashes(&[[0.0, 0.0], [20.0, 0.0]], &[4.0, 4.0]);
        let starts: Vec<f32> = runs.iter().map(|run| run[0][0]).collect();
        assert_eq!(starts, [0.0, 8.0, 16.0]);
        assert!(runs.iter().all(|run| run.len() >= 2));
        assert_eq!(dashes(&[[0.0, 0.0], [5.0, 0.0]], &[]).len(), 1);
    }
}
