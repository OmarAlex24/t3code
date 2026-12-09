//! The map card (`EnvironmentsMap`): the toolbar with `Find a machine`, the dotted canvas with
//! this app, the environments and the machines they link to, the legend with the zoom controls,
//! and the details of what is selected or the setup's summary.
//!
//! Everything on the canvas is placed in canvas points from the view, so zooming sets the text
//! at its new size instead of stretching a raster, and the lines are one static shape.

use rune::tok::TextStyle;
use rune::{Align, Color, Cursor, El, LineCap, Phase as DragPhase, Shape, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::peer_links::{PeerAccess, PeerLink, PeerLinkHealth};

use super::fleet::{
    self, CLIENT_ID, Column, Edge, Graph, Layout, LinkEdge, Node, NodeKind, OutgoingState, Phase,
    Rect, RouteState, ViewTransform,
};
use super::{Focus, HELP_MENU, quiet};
use crate::app::{App, Panel, env_dispatch};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::onboarding::EnvironmentAction;
use crate::view::parts::{fade, when_enabled};
use crate::view::settings::controls::{action, menu_aligned};
use crate::view::{ButtonLook, button_chrome, glyph};

/// One ordinal scale for access, read only to full access: heavier and darker as it grows.
const ACCESS_WIDTHS: [f32; 5] = [1.25, 1.75, 2.25, 2.75, 3.5];
const ACCESS_OPACITIES: [f32; 5] = [0.4, 0.5, 0.62, 0.76, 0.9];
/// The dotted grid's pitch at scale 1.
const GRID: f32 = 24.0;

const NAME: TextStyle = TextStyle::new(12.0, 600.0).lh(16.0);
const NAME_MEDIUM: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
const DETAIL: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0);
const DETAIL_MEDIUM: TextStyle = TextStyle::new(11.0, 500.0).lh(14.0);

fn scaled(style: TextStyle, scale: f32, palette: &Palette) -> TextStyle {
    palette.ui(crate::theme::scaled_text_style(style, scale))
}

/// The canvas's width in a window `window_width` wide: the dialog less the navigation, the
/// page's padding and the card's hairlines.
fn canvas_width(window_width: f32) -> f32 {
    let (dialog, _) = crate::view::dialog_size((window_width, f32::MAX));
    (dialog - crate::view::settings::NAV_WIDTH - 48.0).min(896.0 - 48.0) - 2.0
}

/// Changes exactly when the layout would (`fleetShapeKey`), so a held view lasts while it holds.
fn shape_key(graph: &Graph) -> String {
    let mut key = String::new();
    for node in &graph.nodes {
        key.push_str(&node.id);
        key.push('\u{0}');
        key.push_str(&node.label);
        key.push('\n');
    }
    for edge in &graph.edges {
        key.push_str(edge.id());
        key.push('\n');
    }
    key
}

/// What a selection lights: its links and the machines at their ends (`fleetNeighborhood`).
struct Lit {
    nodes: Vec<String>,
    edges: Vec<String>,
}

fn lit(graph: &Graph, focus: Option<&Focus>) -> Option<Lit> {
    let focus = focus?;
    let mut lit = Lit {
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    for edge in &graph.edges {
        let (id, from, to) = match edge {
            Edge::Route { id, to, .. } => (id, CLIENT_ID, to.as_str()),
            Edge::Link { id, from, to, .. } => (id, from.as_str(), to.as_str()),
        };
        let touches = match focus {
            Focus::Node(node) => from == node || to == node,
            Focus::Edge(edge) => id == edge,
        };
        if touches {
            lit.edges.push(id.clone());
            lit.nodes.push(from.to_owned());
            lit.nodes.push(to.to_owned());
        }
    }
    if let Focus::Node(node) = focus {
        lit.nodes.push(node.clone());
    }
    Some(lit)
}

fn route_style(state: RouteState, palette: &Palette) -> (Color, f32, &'static [f32]) {
    match state {
        RouteState::InUse => (palette.success, 1.75, &[]),
        RouteState::Standby => (fade(palette.muted, 0.6), 1.0, &[]),
        RouteState::Trying => (palette.warning, 1.0, &[1.0, 4.0]),
        RouteState::Down => (fade(palette.muted, 0.6), 1.0, &[4.0, 4.0]),
        RouteState::Idle => (fade(palette.muted, 0.4), 1.0, &[4.0, 4.0]),
    }
}

/// Colour says how a link is doing; a healthy one stays neutral so trouble stands out.
fn health_tone(health: &PeerLinkHealth, palette: &Palette) -> Color {
    match health {
        PeerLinkHealth::Expired | PeerLinkHealth::Failing { .. } => palette.error,
        PeerLinkHealth::Unreachable { .. } => palette.muted,
        PeerLinkHealth::Reachable {
            expires_in_days: Some(_),
        } => palette.warning,
        PeerLinkHealth::Reachable {
            expires_in_days: None,
        } => fade(palette.foreground, 0.7),
    }
}

/// Dashes repeat a link's health without colour, one pattern per kind of trouble.
fn health_dash(health: &PeerLinkHealth) -> &'static [f32] {
    match health {
        PeerLinkHealth::Expired => &[1.0, 5.0],
        PeerLinkHealth::Failing { .. } => &[8.0, 3.0, 1.0, 3.0],
        PeerLinkHealth::Unreachable { .. } => &[5.0, 4.0],
        PeerLinkHealth::Reachable { .. } => &[],
    }
}

fn stroke(
    shape: Shape,
    line: &[[f32; 2]],
    width: f32,
    dash: &[f32],
    scale: f32,
    color: Color,
) -> Shape {
    let pattern: Vec<f32> = dash.iter().map(|step| step * scale).collect();
    fleet::dashes(line, &pattern)
        .into_iter()
        .fold(shape, |shape, run| {
            shape.stroke_with(run, false, width * scale, LineCap::Round, color)
        })
}

fn arrowhead(shape: Shape, arrow: fleet::Arrow, view: ViewTransform, color: Color) -> Shape {
    let tip = view.point([arrow.x, arrow.y]);
    let back = 7.0 * view.scale * arrow.dir;
    let half = 4.0 * view.scale;
    shape.fill(
        vec![
            [tip[0] - back, tip[1] - half],
            tip,
            [tip[0] - back, tip[1] + half],
        ],
        color,
    )
}

/// The dotted grid under the map (`radial-gradient(circle, var(--border) 1px, transparent 1.5px)`
/// every 24 points), moving and scaling with the view.
fn grid(mut shape: Shape, size: (f32, f32), view: ViewTransform, palette: &Palette) -> Shape {
    let pitch = GRID * view.scale;
    if pitch < 6.0 {
        return shape;
    }
    let mut y = view.y.rem_euclid(pitch);
    while y < size.1 {
        let mut x = view.x.rem_euclid(pitch);
        while x < size.0 {
            shape = shape.rounded_rect([x - 1.0, y - 1.0, 2.0, 2.0], 1.0, palette.border);
            x += pitch;
        }
        y += pitch;
    }
    shape
}

/// Every line, painted once: the grid, the routes, then the links over them.
fn lines(
    graph: &Graph,
    layout: &Layout,
    view: ViewTransform,
    size: (f32, f32),
    lit: Option<&Lit>,
    palette: &Palette,
) -> Shape {
    let mut shape = grid(Shape::new(), size, view, palette);
    let quiet = |color: Color, on: bool| if on { color } else { fade(color, 0.3) };
    for edge in &graph.edges {
        let Edge::Route { id, state, .. } = edge else {
            continue;
        };
        let Some(geometry) = layout.routes.get(id) else {
            continue;
        };
        let (color, width, dash) = route_style(*state, palette);
        let on = lit.is_none_or(|lit| lit.edges.contains(id));
        let line = fleet::flatten(&geometry.wire, view);
        shape = stroke(shape, &line, width, dash, view.scale, quiet(color, on));
    }
    for link in graph.links() {
        let Some(geometry) = layout.links.get(link.id) else {
            continue;
        };
        let level = link.link.access.level();
        let on = lit.is_none_or(|lit| lit.edges.iter().any(|edge| edge == link.id));
        let selected = lit.is_some() && on;
        let tone = if link.health.needs_attention() {
            health_tone(link.health, palette)
        } else {
            palette.foreground
        };
        let alpha = if selected {
            1.0
        } else {
            ACCESS_OPACITIES[level]
        };
        let color = quiet(fade(tone, alpha), on);
        let line = fleet::flatten(&geometry.wire, view);
        shape = stroke(
            shape,
            &line,
            ACCESS_WIDTHS[level],
            health_dash(link.health),
            view.scale,
            color,
        );
        shape = arrowhead(shape, geometry.arrow, view, color);
    }
    shape
}

/// Five rising bars, filled up to the access a link grants (`AccessMeter`).
fn access_meter(access: PeerAccess, scale: f32, color: Color) -> El {
    let mut shape = Shape::new();
    for index in 0..5_u8 {
        let step = f32::from(index);
        let ink = if usize::from(index) <= access.level() {
            color
        } else {
            fade(color, 0.22)
        };
        shape = shape.rounded_rect(
            [
                step * 4.0 * scale,
                (8.0 - step * 2.0) * scale,
                3.0 * scale,
                (4.0 + step * 2.0) * scale,
            ],
            0.75 * scale,
            ink,
        );
    }
    rune::canvas(shape).size(19.0 * scale, 12.0 * scale)
}

/// `HealthGlyph`: a dot when fine, a mark for each kind of trouble.
fn health_glyph(health: &PeerLinkHealth, size: f32, palette: &Palette) -> El {
    let tone = health_tone(health, palette);
    match health {
        PeerLinkHealth::Expired => glyph(&icons::X, size, tone),
        PeerLinkHealth::Failing { .. } => glyph(&icons::TRIANGLE_ALERT, size, tone),
        PeerLinkHealth::Unreachable { .. } => el()
            .size(size * 0.67, size * 0.67)
            .radius(size)
            .border(1.0, palette.muted),
        PeerLinkHealth::Reachable {
            expires_in_days: None,
        } => el()
            .size(size * 0.67, size * 0.67)
            .radius(size)
            .fill(palette.success),
        PeerLinkHealth::Reachable { .. } => glyph(&icons::CLOCK, size, tone),
    }
}

fn phase_dot(phase: Phase, palette: &Palette) -> Color {
    match phase {
        Phase::Connected => palette.success,
        Phase::Connecting | Phase::Reconnecting => palette.warning,
        Phase::Offline => palette.error,
        Phase::Available => fade(palette.muted, 0.4),
    }
}

fn links_out(count: usize) -> String {
    match count {
        0 => "No links out".to_owned(),
        1 => "1 link out".to_owned(),
        n => format!("{n} links out"),
    }
}

/// What an environment's card says under its name (`environmentStatusText`).
fn status_text(phase: Phase, outgoing: OutgoingState, links: usize) -> String {
    if phase != Phase::Connected {
        return phase.label().to_owned();
    }
    match outgoing {
        OutgoingState::Loading => "Loading links…".to_owned(),
        OutgoingState::Error => "Links could not be loaded".to_owned(),
        OutgoingState::Off => "Linked environments is off".to_owned(),
        OutgoingState::Unknown => "Links not readable from here".to_owned(),
        OutgoingState::Loaded => links_out(links),
    }
}

fn select(app: &mut App, focus: Focus) {
    let ui = &mut app.environments_map;
    ui.selection = if ui.selection.as_ref() == Some(&focus) {
        None
    } else {
        Some(focus)
    };
}

fn node_key(id: &str) -> String {
    format!("settings/env/map/node/{id}")
}

/// A card's outline: in the ring while selected or found, else `rest`.
fn outline(
    id: &str,
    selected: Option<&Focus>,
    found: &[String],
    rest: Color,
    palette: &Palette,
) -> Color {
    if selected == Some(&Focus::Node(id.to_owned())) || found.iter().any(|hit| hit == id) {
        palette.primary
    } else {
        rest
    }
}

/// The machine's glyph on a muted tile, its connection's dot ringed in the card at the corner.
fn machine_tile(local: bool, phase: Phase, s: f32, palette: &Palette) -> El {
    let tile = Shape::new()
        .rounded_rect(
            [0.0, 2.0 * s, 24.0 * s, 24.0 * s],
            6.0 * s,
            palette.surface_muted,
        )
        .rounded_rect(
            [17.0 * s, 17.0 * s, 10.0 * s, 10.0 * s],
            5.0 * s,
            palette.card,
        )
        .rounded_rect(
            [19.0 * s, 19.0 * s, 6.0 * s, 6.0 * s],
            3.0 * s,
            phase_dot(phase, palette),
        );
    el().size(28.0 * s, 28.0 * s).shape(tile).child(
        glyph(
            if local { &icons::LAPTOP } else { &icons::CLOUD },
            14.0 * s,
            fade(palette.foreground, 0.8),
        )
        .absolute(5.0 * s, 7.0 * s),
    )
}

/// The `(+)` astride a card's right edge, where its links leave.
fn link_handle(id: &str, label: &str, rect: Rect, s: f32, palette: &Palette) -> El {
    let handle = 9.0 * s;
    let target = id.to_owned();
    el().key(format!("{}/link", node_key(id)))
        .role("button")
        .label(format!("Link {label} to another machine"))
        .absolute(rect.w - handle, rect.h / 2.0 - handle)
        .size(handle * 2.0, handle * 2.0)
        .radius(handle)
        .fill(palette.primary)
        .center()
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| {
            app.environments_map.selection = Some(Focus::Node(target.clone()));
        })
        .child(glyph(&icons::PLUS, 12.0 * s, palette.primary_foreground))
}

struct Scene<'a> {
    graph: &'a Graph,
    layout: &'a Layout,
    view: ViewTransform,
    selection: Option<&'a Focus>,
    lit: Option<Lit>,
    found: Vec<String>,
    searching: bool,
    palette: &'a Palette,
}

impl Scene<'_> {
    fn dimmed(&self, id: &str) -> bool {
        (self.searching && !self.found.iter().any(|hit| hit == id))
            || self
                .lit
                .as_ref()
                .is_some_and(|lit| !lit.nodes.iter().any(|node| node == id))
    }

    fn rect(&self, id: &str) -> Option<Rect> {
        self.layout.nodes.get(id).map(|rect| self.view.rect(*rect))
    }

    fn place(&self, element: El, rect: Rect, id: &str) -> El {
        let element = element.absolute(rect.x, rect.y).size(rect.w, rect.h);
        if self.dimmed(id) {
            element.opacity(0.45)
        } else {
            element
        }
    }

    /// Everything drawn over the lines: column headings, route names, cards and link names.
    fn items(&self, canvas_width: f32) -> Vec<El> {
        let (graph, view, palette) = (self.graph, self.view, self.palette);
        let mut items: Vec<El> = Vec::new();
        for (column, x) in &self.layout.columns {
            let [left, top] = view.point([*x, 0.0]);
            items.push(
                text(column.title().to_owned())
                    .key(format!(
                        "settings/env/map/column/{}",
                        match column {
                            Column::Client => "client",
                            Column::Environments => "environments",
                            Column::Targets => "targets",
                        }
                    ))
                    .font(scaled(DETAIL_MEDIUM, view.scale, palette))
                    .color(palette.muted)
                    .absolute(left, top),
            );
        }
        for edge in &graph.edges {
            if let Edge::Route {
                id,
                to,
                kind,
                state,
                ..
            } = edge
            {
                items.extend(self.route_pill(id, to, kind.label(), *state));
            }
        }
        for node in &graph.nodes {
            items.extend(match &node.kind {
                NodeKind::Client => self.client(&node.id, &node.label),
                NodeKind::Environment { .. } => self.environment(node),
                NodeKind::Target { .. } => self.target(&node.id, &node.label),
            });
        }
        for link in graph.links() {
            items.extend(self.badge(link, canvas_width));
        }
        items
    }

    fn client(&self, id: &str, label: &str) -> Option<El> {
        let (rect, s, palette) = (self.rect(id)?, self.view.scale, self.palette);
        let card = row()
            .key(node_key(id))
            .role("button")
            .label(label.to_owned())
            .px(14.0 * s)
            .gap(8.0 * s)
            .center_y()
            .radius(rect.h)
            .fill(palette.card)
            .border(
                1.0,
                outline(
                    id,
                    self.selection,
                    &self.found,
                    fade(palette.foreground, 0.25),
                    palette,
                ),
            )
            .cursor(Cursor::Pointer)
            .on_press({
                let id = id.to_owned();
                move |app: &mut App| select(app, Focus::Node(id.clone()))
            })
            .child(glyph(&icons::APP_WINDOW, 16.0 * s, palette.icon_muted))
            .child(
                text(label.to_owned())
                    .font(scaled(NAME, s, palette))
                    .color(palette.foreground)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );
        Some(self.place(card, rect, id))
    }

    fn environment(&self, node: &Node) -> Option<El> {
        let NodeKind::Environment {
            local,
            phase,
            outgoing,
            ..
        } = &node.kind
        else {
            return None;
        };
        let (id, label, phase, outgoing) =
            (node.id.as_str(), node.label.as_str(), *phase, *outgoing);
        let ready = phase == Phase::Connected && outgoing == OutgoingState::Loaded;
        let (rect, s, palette) = (self.rect(id)?, self.view.scale, self.palette);
        let links = self.graph.links().filter(|link| link.from == id).count();
        let status = status_text(phase, outgoing, links);
        let dimmed = phase != Phase::Connected && phase != Phase::Available;
        let border = outline(
            id,
            self.selection,
            &self.found,
            fade(palette.foreground, if dimmed { 0.25 } else { 0.2 }),
            palette,
        );
        // The card paints its own box so the link handle can straddle its edge as a child.
        let handle = 9.0 * s;
        let radius = 8.0 * s;
        // `shadow-sm/5`, drawn here: the element's box runs on under the handle.
        let body = Shape::new()
            .rounded_rect([0.0, 1.0, rect.w, rect.h], radius, Color::BLACK.alpha(0.05))
            .rounded_rect([0.0, 0.0, rect.w, rect.h], radius, border)
            .rounded_rect(
                [1.0, 1.0, rect.w - 2.0, rect.h - 2.0],
                (radius - 1.0).max(0.0),
                palette.card,
            );
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                text(label.to_owned())
                    .font(scaled(NAME, s, palette))
                    .color(palette.foreground)
                    .wrap()
                    .max_lines(2),
            )
            .child(
                text(status.clone())
                    .font(scaled(DETAIL, s, palette))
                    .color(
                        if outgoing == OutgoingState::Error && phase == Phase::Connected {
                            palette.error
                        } else {
                            palette.muted
                        },
                    )
                    .truncate(),
            );
        let mut card = el()
            .key(node_key(id))
            .role("button")
            .label(format!("{label}, {status}"))
            .shape(body)
            .cursor(Cursor::Pointer)
            .on_press({
                let id = id.to_owned();
                move |app: &mut App| select(app, Focus::Node(id.clone()))
            })
            .child(
                row()
                    .absolute(0.0, 0.0)
                    .size(if ready { rect.w - handle } else { rect.w }, rect.h)
                    .pl(10.0 * s)
                    .pr(if ready { 4.0 * s } else { 10.0 * s })
                    .gap(8.0 * s)
                    .center_y()
                    .child(machine_tile(*local, phase, s, palette))
                    .child(words),
            );
        if ready {
            card = card.child(link_handle(id, label, rect, s, palette));
        }
        let rect = Rect {
            w: rect.w + if ready { handle } else { 0.0 },
            ..rect
        };
        Some(self.place(card, rect, id))
    }

    fn target(&self, id: &str, label: &str) -> Option<El> {
        let (rect, s, palette) = (self.rect(id)?, self.view.scale, self.palette);
        let mut incoming: Vec<LinkEdge<'_>> =
            self.graph.links().filter(|link| link.to == id).collect();
        incoming.sort_by_key(|link| link.health.trouble_rank());
        let first = incoming.first()?;
        let fine = !first.health.needs_attention();
        let border = match first.health {
            PeerLinkHealth::Expired | PeerLinkHealth::Failing { .. } => fade(palette.error, 0.7),
            PeerLinkHealth::Unreachable { .. } => fade(palette.foreground, 0.35),
            PeerLinkHealth::Reachable {
                expires_in_days: Some(_),
            } => fade(palette.warning, 0.7),
            PeerLinkHealth::Reachable { .. } => palette.border,
        };
        let detail = if incoming.len() > 1 {
            format!("{} links in", incoming.len())
        } else if fine {
            first.link.access.label().to_owned()
        } else {
            format!("{} · {}", first.link.access.label(), first.health.label())
        };
        let mut card = row()
            .key(node_key(id))
            .role("button")
            .label(format!(
                "{label}, known only through a link, {}",
                first.health.label()
            ))
            .px(10.0 * s)
            .gap(8.0 * s)
            .center_y()
            .radius(8.0 * s)
            .fill(palette.card)
            .border(
                1.0,
                outline(id, self.selection, &self.found, border, palette),
            )
            .cursor(Cursor::Pointer)
            .on_press({
                let id = id.to_owned();
                move |app: &mut App| select(app, Focus::Node(id.clone()))
            })
            .child(
                el().w(12.0 * s)
                    .center()
                    .child(health_glyph(first.health, 12.0 * s, palette)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(label.to_owned())
                            .font(scaled(NAME_MEDIUM, s, palette))
                            .color(fade(palette.foreground, 0.9))
                            .truncate(),
                    )
                    .child(
                        text(detail)
                            .font(scaled(DETAIL, s, palette))
                            .color(if fine {
                                palette.muted
                            } else {
                                health_tone(first.health, palette)
                            })
                            .truncate(),
                    ),
            );
        if incoming.len() == 1 {
            card = card.child(access_meter(
                first.link.access,
                s,
                fade(palette.foreground, 0.7),
            ));
        }
        Some(self.place(card, rect, id))
    }

    fn route_pill(&self, edge_id: &str, to: &str, words: &str, state: RouteState) -> Option<El> {
        let geometry = self.layout.routes.get(edge_id)?;
        let (rect, s, palette) = (self.view.rect(geometry.pill), self.view.scale, self.palette);
        let on = self
            .lit
            .as_ref()
            .is_none_or(|lit| lit.edges.iter().any(|edge| edge == edge_id));
        let (border, ink, weight) = match state {
            RouteState::InUse if on => (
                fade(palette.success, 0.7),
                palette.foreground,
                DETAIL_MEDIUM,
            ),
            _ => (palette.border, palette.muted, DETAIL),
        };
        let pill = row()
            .key(format!("settings/env/map/route/{to}"))
            .label(format!("{words}: {}", state.label()))
            .px(6.0 * s)
            .center()
            .radius(rect.h)
            .fill(palette.background)
            .border(1.0, border)
            .child(
                text(words.to_owned())
                    .font(scaled(weight, s, palette))
                    .color(ink)
                    .truncate(),
            );
        let pill = pill.absolute(rect.x, rect.y).size(rect.w, rect.h);
        Some(if on { pill } else { pill.opacity(0.45) })
    }

    fn badge(&self, link: LinkEdge<'_>, canvas_width: f32) -> Option<El> {
        let badge = self.layout.links.get(link.id)?.badge?;
        let selected = self.selection == Some(&Focus::Edge(link.id.to_owned()));
        if badge.on_demand && !selected {
            return None;
        }
        let (rect, s, palette) = (self.view.rect(badge.rect), self.view.scale, self.palette);
        let tone = if selected {
            palette.primary
        } else {
            health_tone(link.health, palette)
        };
        let id = link.id.to_owned();
        let chip = row()
            .key(format!("settings/env/map/badge/{}", link.id))
            .role("button")
            .label(format!(
                "Link from {} to {}: {}, {}",
                self.graph.label(link.from),
                self.graph.label(link.to),
                link.link.access.label(),
                link.health.label()
            ))
            .h(rect.h)
            .max_w(rect.w)
            .px(6.0 * s)
            .gap(6.0 * s)
            .center_y()
            .radius(rect.h)
            .fill(palette.card)
            .border(
                1.0,
                if selected {
                    palette.primary
                } else {
                    palette.border
                },
            )
            .cursor(Cursor::Pointer)
            .on_press(move |app: &mut App| select(app, Focus::Edge(id.clone())))
            .child(access_meter(link.link.access, s, tone))
            .child(
                text(link.link.access.label().to_owned())
                    .font(scaled(DETAIL, s, palette))
                    .color(tone)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );
        let chip = if badge.grows_right {
            chip.absolute(rect.x, rect.y)
        } else {
            chip.pin(
                None,
                Some(rect.y),
                Some(canvas_width - rect.x - rect.w),
                None,
            )
        };
        Some(
            if self
                .lit
                .as_ref()
                .is_some_and(|lit| !lit.edges.iter().any(|edge| edge == link.id))
            {
                chip.opacity(0.45)
            } else {
                chip
            },
        )
    }
}

/// The whole card.
pub fn card(app: &App, palette: &Palette, window_width: f32) -> El {
    let graph = fleet::build_graph("This device", &super::inputs(app), app.now_ms);
    let width = canvas_width(window_width);
    let layout = fleet::layout(&graph, Some(fleet::layout_width(width)));
    let height = fleet::canvas_height(&layout, width);
    let fitted = fleet::fit(&layout, (width, height));
    let ui = &app.environments_map;
    let key = shape_key(&graph);
    let held = ui
        .held
        .filter(|_| ui.held_key.borrow().as_str() == key.as_str());
    let view = held.unwrap_or(fitted);
    ui.drawn
        .set(Some((view, fitted.scale, [width / 2.0, height / 2.0])));
    *ui.drawn_key.borrow_mut() = key;
    let found = fleet::search(&graph, &ui.query.text);
    let selection = ui.selection.as_ref().filter(|focus| match focus {
        Focus::Node(id) => graph.node(id).is_some(),
        Focus::Edge(id) => graph.link(id).is_some(),
    });
    let scene = Scene {
        graph: &graph,
        layout: &layout,
        view,
        selection,
        lit: lit(&graph, selection),
        found,
        searching: !ui.query.text.trim().is_empty(),
        palette,
    };
    let shape = lines(
        &graph,
        &layout,
        view,
        (width, height),
        scene.lit.as_ref(),
        palette,
    );
    let items = scene.items(width);
    let canvas = el()
        .key("settings/env/map/canvas")
        .role("group")
        .label("Map of your machines")
        .w_full()
        .h(height)
        .fill(fade(palette.background, 0.5))
        .shape(shape)
        .clip_soft(0.0)
        .cursor(Cursor::Grab)
        .on_drag(pan)
        .children(items);
    col()
        .key("settings/env/map")
        .w_full()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card.alpha(palette.card.a * 0.4))
        .border(1.0, palette.hairline(0.6))
        .clip_rounded(metrics::RADIUS_LG)
        .child(toolbar(app, &graph, &scene.found, palette))
        .child(canvas)
        .child(legend_strip(app, palette))
        .child(details(app, &graph, selection, palette))
}

/// Dragging empty canvas pans the map; the view then holds until the map changes shape.
fn pan(app: &mut App, drag: &mut rune::Drag, _: &mut Tx) {
    let ui = &mut app.environments_map;
    match drag.phase {
        DragPhase::Down => {
            ui.pan_from = ui.drawn.get().map(|(view, ..)| view);
        }
        DragPhase::Move | DragPhase::Up => {
            if let Some(from) = ui.pan_from {
                ui.held = Some(ViewTransform {
                    x: from.x + drag.dx,
                    y: from.y + drag.dy,
                    ..from
                });
                ui.held_key.borrow_mut().clone_from(&ui.drawn_key.borrow());
            }
            if drag.phase == DragPhase::Up {
                ui.pan_from = None;
            }
        }
    }
}

/// Zooms by `factor` about the canvas's middle.
pub fn zoom_by(app: &mut App, factor: f32) {
    let ui = &mut app.environments_map;
    let Some((view, fit_scale, middle)) = ui.drawn.get() else {
        return;
    };
    ui.held = Some(fleet::zoom(view, factor, middle, fit_scale));
    ui.held_key.borrow_mut().clone_from(&ui.drawn_key.borrow());
}

/// Back to the fit.
pub fn fit(app: &mut App) {
    app.environments_map.held = None;
}

fn search_field(app: &App, palette: &Palette) -> El {
    let input = TextInput::new(&app.environments_map.query)
        .placeholder("Find a machine")
        .label("Find a machine on the map")
        .plain()
        .width(None)
        .height(26.0)
        .on_edit(|app: &mut App| &mut app.environments_map.query)
        .on_submit(|app: &mut App, _: &mut Tx| {
            let graph = fleet::build_graph("This device", &super::inputs(app), app.now_ms);
            if let Some(first) = fleet::search(&graph, &app.environments_map.query.text).first() {
                app.environments_map.selection = Some(Focus::Node(first.clone()));
            }
        })
        .build(&palette.kit());
    row()
        .key("settings/env/map/search")
        .w(192.0)
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .border(1.0, palette.input)
        .fill(if palette.dark {
            palette.input.alpha(palette.input.a * 0.32)
        } else {
            palette.background
        })
        .cursor(Cursor::Text)
        .child(glyph(&icons::SEARCH, 14.0, palette.icon_muted))
        .child(el().grow(1.0).min_w(0.0).child(input))
}

fn small_button(key: &str, label: &str, palette: &Palette) -> El {
    let control = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(24.0)
        .px(8.0)
        .center()
        .radius(metrics::RADIUS_MD - 2.0)
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        );
    button_chrome(control, ButtonLook::Outline, palette).cursor(Cursor::Pointer)
}

fn icon_xs(key: &str, label: &str, icon: &'static rune::Icon, palette: &Palette) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .size(24.0, 24.0)
        .radius(metrics::RADIUS_MD - 2.0)
        .center()
        .child(glyph(icon, 14.0, palette.icon_muted));
    button_chrome(control, ButtonLook::Ghost, palette)
}

/// The toolbar inside the card's top: search, what it found, `Link several…` and the help.
fn toolbar(app: &App, graph: &Graph, found: &[String], palette: &Palette) -> El {
    let query = app.environments_map.query.text.trim();
    let status = if query.is_empty() {
        None
    } else {
        Some(match found.len() {
            0 => "No machine by that name".to_owned(),
            1 => "1 match".to_owned(),
            n => format!("{n} matches"),
        })
    };
    let source = graph.nodes.iter().find(|node| {
        matches!(
            node.kind,
            NodeKind::Environment {
                phase: Phase::Connected,
                outgoing: OutgoingState::Loaded,
                ..
            }
        )
    });
    let mut trailing = row().gap(8.0).center_y();
    if let Some(source) = source {
        let id = source.id.clone();
        trailing = trailing.child(
            small_button("settings/env/map/link-several", "Link several…", palette).on_press(
                move |app: &mut App| {
                    app.environments_map.selection = Some(Focus::Node(id.clone()));
                },
            ),
        );
    }
    let help_open = app.settings_ui.menu == Some(HELP_MENU);
    trailing = trailing.child(
        icon_xs(
            &format!("settings/{HELP_MENU}"),
            "How to use the map",
            &icons::CIRCLE_HELP,
            palette,
        )
        .expanded(help_open)
        .cursor(Cursor::Pointer)
        .on_press(|app: &mut App| app.toggle_settings_menu(HELP_MENU)),
    );
    row()
        .key("settings/env/map/toolbar")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .fill(fade(palette.background, 0.5))
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.hairline(0.6))
        .child(search_field(app, palette))
        .children(status.map(|words| quiet(words, palette).key("settings/env/map/found")))
        .child(el().grow(1.0).h(1.0))
        .child(trailing)
}

/// The `(?)` popover (`How to use the map`).
pub fn help_menu(_: &App, palette: &Palette) -> El {
    let lines = [
        "Select a machine to manage it.",
        "Plus and minus zoom; drag the map to move it.",
        "A link reaches one machine and stops there.",
    ];
    let items = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            row()
                .key(format!("settings/{HELP_MENU}/{index}"))
                .w_full()
                .px(8.0)
                .py(3.0)
                .gap(6.0)
                .child(
                    text("•".to_owned())
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted),
                )
                .child(
                    text((*line).to_owned())
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
        })
        .collect();
    menu_aligned(HELP_MENU, 264.0, items, Align::End, palette)
}

fn legend_sample(state: RouteState, palette: &Palette) -> El {
    let (color, width, dash) = route_style(state, palette);
    let shape = stroke(
        Shape::new(),
        &[[1.0, 2.0], [17.0, 2.0]],
        width + 0.25,
        dash,
        1.0,
        color,
    );
    rune::canvas(shape).size(18.0, 4.0)
}

/// Below the canvas, not over it: how to read the lines, and the zoom.
fn legend_strip(app: &App, palette: &Palette) -> El {
    let item = |key: &str, sample: El, words: &str| {
        row()
            .key(format!("settings/env/map/legend/{key}"))
            .gap(6.0)
            .center_y()
            .child(sample)
            .child(quiet(words, palette))
    };
    let link = rune::canvas(Shape::new().fill(
        vec![[0.0, 3.0], [22.0, 0.5], [22.0, 5.5]],
        fade(palette.foreground, 0.7),
    ))
    .size(22.0, 6.0);
    let legend = row()
        .key("settings/env/map/legend")
        .label("How to read the lines")
        .gap(12.0)
        .center_y()
        .min_w(0.0)
        .child(item(
            "in-use",
            legend_sample(RouteState::InUse, palette),
            "In use",
        ))
        .child(item(
            "standby",
            legend_sample(RouteState::Standby, palette),
            "Standby",
        ))
        .child(item(
            "offline",
            legend_sample(RouteState::Down, palette),
            "Offline",
        ))
        .child(item("link", link, "Link"));
    let held = app.environments_map.held.is_some();
    let zoom = row()
        .key("settings/env/map/zoom")
        .gap(2.0)
        .padding(2.0)
        .radius(metrics::RADIUS_MD)
        .border(1.0, palette.hairline(0.6))
        .fill(fade(palette.popover, 0.9))
        .child(
            icon_xs(
                "settings/env/map/zoom-out",
                "Zoom out",
                &icons::MINUS,
                palette,
            )
            .cursor(Cursor::Pointer)
            .on_press(|app: &mut App| zoom_by(app, 1.0 / fleet::ZOOM_STEP)),
        )
        .child(
            icon_xs("settings/env/map/zoom-in", "Zoom in", &icons::PLUS, palette)
                .cursor(Cursor::Pointer)
                .on_press(|app: &mut App| zoom_by(app, fleet::ZOOM_STEP)),
        )
        .child(when_enabled(
            icon_xs(
                "settings/env/map/fit",
                "Fit the map to view",
                &icons::MAXIMIZE,
                palette,
            ),
            held,
            fit,
        ));
    row()
        .key("settings/env/map/strip")
        .w_full()
        .px(12.0)
        .py(4.0)
        .gap(12.0)
        .center_y()
        .fill(fade(palette.background, 0.5))
        .child(legend)
        .child(el().grow(1.0).h(1.0))
        .child(zoom)
}

fn heading(title: &str, detail: Option<(String, Color)>, palette: &Palette) -> El {
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(title.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .children(detail.map(|(words, ink)| {
            text(words)
                .font(palette.ui(type_::SMALL))
                .color(ink)
                .truncate()
                .min_w(0.0)
                .shrink()
        }))
}

fn details_box(key: &str, children: Vec<El>, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .min_h(80.0)
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.hairline(0.6))
        .children(children)
}

/// What is selected, with the controls the list has for it, or the setup's summary.
fn details(app: &App, graph: &Graph, selection: Option<&Focus>, palette: &Palette) -> El {
    match selection {
        Some(Focus::Edge(id)) => match graph.link(id) {
            Some(link) => details_box(
                "settings/env/map/details",
                vec![link_details(app, graph, link, palette)],
                palette,
            ),
            None => summary(graph, palette),
        },
        Some(Focus::Node(id)) => node_details(app, graph, id, palette),
        None => summary(graph, palette),
    }
}

/// `FleetSummary`: `3 machines, 2 links` and how many need attention.
fn summary(graph: &Graph, palette: &Palette) -> El {
    let summary = fleet::summary(graph);
    let machines = match summary.machines {
        1 => "1 machine".to_owned(),
        n => format!("{n} machines"),
    };
    let title = match summary.links {
        Some(0) => format!("{machines}, no links"),
        Some(1) => format!("{machines}, 1 link"),
        Some(n) => format!("{machines}, {n} links"),
        None => machines,
    };
    let detail = if summary.loading {
        Some(("Loading links…".to_owned(), palette.muted))
    } else if summary.attention > 0 {
        Some((
            match summary.attention {
                1 => "1 needs attention".to_owned(),
                n => format!("{n} need attention"),
            },
            palette.warning,
        ))
    } else {
        None
    };
    details_box(
        "settings/env/map/summary",
        vec![heading(&title, detail, palette).key("settings/env/map/summary/title")],
        palette,
    )
}

fn date(ms: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let iso = t3_contracts_time(ms);
    let mut parts = iso.split(['-', 'T']);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(year), Some(month), Some(day)) => {
            let month = month.parse::<usize>().unwrap_or(1).clamp(1, 12);
            let day = day.parse::<u32>().unwrap_or(1);
            format!("{} {day}, {year}", MONTHS[month - 1])
        }
        _ => iso,
    }
}

/// An instant as `YYYY-MM-DD…` (UTC).
fn t3_contracts_time(ms: i64) -> String {
    // Days from the civil calendar's epoch (Howard Hinnant's `civil_from_days`).
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T")
}

fn term_row(term: &str, value: El, palette: &Palette) -> El {
    row()
        .w_full()
        .gap(16.0)
        .child(
            text(term.to_owned())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .w(96.0),
        )
        .child(col().grow(1.0).min_w(0.0).child(value))
}

/// `LinkDetails`: `A → B`, Forget, and the link's access, status, expiry and addresses.
fn link_details(app: &App, graph: &Graph, link: LinkEdge<'_>, palette: &Palette) -> El {
    let endpoint = |id: &str| {
        let target = id.to_owned();
        text(graph.label(id).to_owned())
            .key(format!("settings/env/map/details/to/{id}"))
            .role("button")
            .font(palette.ui(type_::BODY_MEDIUM))
            .color(palette.foreground)
            .cursor(Cursor::Pointer)
            .on_press(move |app: &mut App| {
                app.environments_map.selection = Some(Focus::Node(target.clone()));
            })
    };
    let from_connected = graph.node(link.from).is_some_and(|node| {
        matches!(
            node.kind,
            NodeKind::Environment {
                phase: Phase::Connected,
                ..
            }
        )
    });
    let mut actions = row().gap(8.0).center_y();
    if from_connected {
        let forgetting =
            app.environments_map.forgetting.as_deref() == Some(link.link.environment_id.as_str());
        let environment_id = link.link.environment_id.clone();
        actions = actions.child(when_enabled(
            action(
                "settings/env/map/details/forget",
                if forgetting {
                    "Forgetting…"
                } else {
                    "Forget"
                },
                ButtonLook::Destructive,
                palette,
            ),
            !forgetting,
            move |app: &mut App| super::forget(app, environment_id.clone()),
        ));
    }
    let facts = link_facts(link, palette);
    col()
        .key(format!("settings/env/map/link/{}", link.id))
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(endpoint(link.from))
                .child(glyph(&icons::ARROW_RIGHT, 14.0, palette.muted))
                .child(endpoint(link.to))
                .child(el().grow(1.0).h(1.0))
                .child(actions),
        )
        .children(facts)
        .children(
            app.environments_map
                .unlink_error
                .as_ref()
                .filter(|_| from_connected)
                .map(|error| {
                    text(format!("Could not forget the link: {error}"))
                        .font(palette.ui(type_::SMALL))
                        .color(palette.error)
                        .wrap()
                }),
        )
}

/// A link's access, status, expiry, addresses and dates (`LinkDetails`' list).
fn link_facts(link: LinkEdge<'_>, palette: &Palette) -> Vec<El> {
    let small = |words: String| {
        text(words)
            .font(palette.ui(type_::SMALL))
            .color(palette.foreground)
    };
    let attention = link.health.needs_attention();
    let status = row()
        .gap(6.0)
        .center_y()
        .child(health_glyph(link.health, 12.0, palette))
        .child(
            text(link.health.status_text())
                .font(palette.ui(type_::SMALL))
                .color(if attention {
                    health_tone(link.health, palette)
                } else {
                    palette.foreground
                })
                .wrap()
                .min_w(0.0)
                .shrink(),
        );
    let access = col()
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(access_meter(
                    link.link.access,
                    1.0,
                    fade(palette.foreground, 0.8),
                ))
                .child(
                    text(link.link.access.label().to_owned())
                        .font(palette.ui(type_::SMALL_MEDIUM))
                        .color(palette.foreground),
                ),
        )
        .child(
            text(link.link.access.description().to_owned())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .wrap(),
        );
    let addresses = col().children(link.link.urls.iter().map(|url| {
        text(url.clone())
            .font(palette.ui(type_::MONO_SMALL))
            .color(palette.foreground)
            .truncate()
    }));
    let mut facts = vec![
        term_row("Access", access, palette),
        term_row("Status", status, palette),
        term_row("Expires", small(date(link.link.expires_at_ms)), palette),
        term_row("Addresses", addresses, palette),
        term_row("Linked", small(date(link.link.linked_at_ms)), palette),
    ];
    if let Some(reached) = link.link.last_reached_at_ms {
        facts.push(term_row("Last reached", small(date(reached)), palette));
    }
    facts
}

/// One link as a row (`LinkButton`): its access, where it reaches, and how it is doing.
fn link_row(link: LinkEdge<'_>, label: &str, palette: &Palette) -> El {
    let attention = link.health.needs_attention();
    let id = link.id.to_owned();
    let row = row()
        .key(format!("settings/env/map/row/{}", link.id))
        .role("button")
        .label(format!("{label}, {}", link.health.label()))
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(12.0)
        .center_y()
        .radius(metrics::RADIUS_SM + 2.0)
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| {
            app.environments_map.selection = Some(Focus::Edge(id.clone()));
        })
        .child(access_meter(
            link.link.access,
            1.0,
            fade(palette.foreground, 0.8),
        ))
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .w(144.0),
        )
        .child(
            text(link.link.access.label().to_owned())
                .font(palette.ui(type_::SMALL))
                .color(fade(palette.foreground, 0.8))
                .truncate()
                .w(120.0),
        )
        .child(
            text(link.link.urls.first().cloned().unwrap_or_default())
                .font(palette.ui(type_::MONO_SMALL))
                .color(palette.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(health_glyph(link.health, 12.0, palette))
                .child(
                    text(if attention {
                        link.health.label()
                    } else {
                        format!("Expires {}", date(link.link.expires_at_ms))
                    })
                    .font(palette.ui(type_::SMALL))
                    .color(if attention {
                        health_tone(link.health, palette)
                    } else {
                        palette.muted
                    }),
                ),
        );
    crate::motion::hover_surface(row, palette.accent)
}

fn link_list(title: Option<String>, action: Option<El>, rows: Vec<El>, palette: &Palette) -> El {
    let mut head = row().min_h(24.0).gap(12.0).center_y();
    if let Some(title) = title {
        head = head.child(
            text(title)
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        );
    }
    col()
        .w_full()
        .gap(4.0)
        .child(head.children(action))
        .children(rows)
}

fn count_words(count: usize, none: &str, one: &str, many: &str) -> String {
    match count {
        0 => none.to_owned(),
        1 => one.to_owned(),
        n => many.replace('#', &n.to_string()),
    }
}

fn node_details(app: &App, graph: &Graph, id: &str, palette: &Palette) -> El {
    match graph.node(id) {
        None => summary(graph, palette),
        Some(node) => match &node.kind {
            NodeKind::Client => client_details(graph, node, palette),
            NodeKind::Target { address } => {
                target_details(app, graph, node, address.as_ref(), palette)
            }
            NodeKind::Environment { .. } => environment_details(app, graph, node, palette),
        },
    }
}

/// `Linked from N machines` and their links.
fn linked_from(graph: &Graph, id: &str, palette: &Palette) -> El {
    let incoming: Vec<LinkEdge<'_>> = graph.links().filter(|link| link.to == id).collect();
    link_list(
        Some(count_words(
            incoming.len(),
            "No known machine links here",
            "Linked from 1 machine",
            "Linked from # machines",
        )),
        None,
        incoming
            .iter()
            .map(|link| link_row(*link, graph.label(link.from), palette))
            .collect(),
        palette,
    )
}

fn client_details(graph: &Graph, node: &Node, palette: &Palette) -> El {
    let phases: Vec<Phase> = graph
        .nodes
        .iter()
        .filter_map(|node| match &node.kind {
            NodeKind::Environment { phase, .. } => Some(*phase),
            _ => None,
        })
        .collect();
    let connected = phases
        .iter()
        .filter(|phase| **phase == Phase::Connected)
        .count();
    details_box(
        "settings/env/map/details",
        vec![
            heading(
                &node.label,
                Some((
                    format!("{connected} of {} connected", phases.len()),
                    palette.muted,
                )),
                palette,
            ),
            quiet_line(
                "Each line from here is a saved route to an environment.",
                palette,
            ),
        ],
        palette,
    )
}

/// A machine known only through links: each link in full, and Add environment at its address.
fn target_details(
    app: &App,
    graph: &Graph,
    node: &Node,
    address: Option<&String>,
    palette: &Palette,
) -> El {
    let address = address.cloned();
    let add = action(
        "settings/env/map/details/add",
        "Add environment",
        ButtonLook::Outline,
        palette,
    )
    .on_press(move |app: &mut App| {
        if let Some(address) = &address {
            env_dispatch(app, EnvironmentAction::UseLiveServer(address.clone()));
        } else {
            env_dispatch(app, EnvironmentAction::FocusPairing);
        }
        app.open_panel(Panel::Environments);
    });
    let mut children = vec![
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                heading(
                    &node.label,
                    Some(("Known only through a link".to_owned(), palette.muted)),
                    palette,
                )
                .grow(1.0)
                .min_w(0.0),
            )
            .child(add),
    ];
    children.extend(
        graph
            .links()
            .filter(|link| link.to == node.id)
            .map(|link| link_details(app, graph, link, palette)),
    );
    children.push(quiet_line(
        "Not connected, so its links are not shown.",
        palette,
    ));
    details_box("settings/env/map/details", children, palette)
}

/// Why an environment's links are not listed (`linksNote`).
fn links_note(
    node: &Node,
    phase: Phase,
    outgoing: OutgoingState,
    error: Option<&str>,
) -> Option<String> {
    if phase != Phase::Connected {
        return Some("Not connected, so its links are not shown.".to_owned());
    }
    match outgoing {
        OutgoingState::Off => Some(format!(
            "To link from {}, turn on Linked environments in its Labs settings.",
            node.label
        )),
        OutgoingState::Unknown => Some(format!(
            "This app may not read the links {} holds.",
            node.label
        )),
        OutgoingState::Error => Some(format!(
            "Could not load the links {} holds: {}",
            node.label,
            error.unwrap_or_default()
        )),
        OutgoingState::Loading => Some("Loading linked environments…".to_owned()),
        OutgoingState::Loaded => None,
    }
}

/// An environment: the list's own row with its actions, then the links out and in.
fn environment_details(app: &App, graph: &Graph, node: &Node, palette: &Palette) -> El {
    let NodeKind::Environment {
        key,
        phase,
        outgoing,
        outgoing_error,
        ..
    } = &node.kind
    else {
        return summary(graph, palette);
    };
    let environment = app
        .environments
        .environments
        .iter()
        .find(|environment| &environment.id == key);
    let mut children: Vec<El> = Vec::new();
    children.extend(
        links_note(node, *phase, *outgoing, outgoing_error.as_deref())
            .map(|words| quiet_line(&words, palette)),
    );
    if *outgoing == OutgoingState::Loaded && *phase == Phase::Connected {
        let out: Vec<LinkEdge<'_>> = graph.links().filter(|link| link.from == node.id).collect();
        let link = el()
            .key("settings/env/map/details/link")
            .child(crate::view::settings::controls::icon_action(
                "settings/env/map/details/link/button",
                "Link",
                &icons::PLUS,
                ButtonLook::Primary,
                palette,
            ))
            .disabled(true)
            .opacity(0.64)
            .help("Linking a new machine from this app is not available yet.");
        children.push(link_list(
            Some(count_words(
                out.len(),
                "Links to no one",
                "Links to 1 machine",
                "Links to # machines",
            )),
            Some(link),
            out.iter()
                .map(|link| link_row(*link, graph.label(link.to), palette))
                .collect(),
            palette,
        ));
    }
    children.push(linked_from(graph, &node.id, palette));
    col()
        .key("settings/env/map/details")
        .w_full()
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.hairline(0.6))
        .children(
            environment
                .map(|environment| super::super::live::environment_row(environment, palette)),
        )
        .child(details_box(
            "settings/env/map/details/links",
            children,
            palette,
        ))
}

fn quiet_line(words: &str, palette: &Palette) -> El {
    text(words.to_owned())
        .font(palette.ui(type_::SMALL))
        .color(palette.muted)
        .wrap()
}

/// A link in Linked environments' list: its health, name, access, addresses and Forget.
pub fn linked_row(app: &App, link: &PeerLink, palette: &Palette) -> El {
    let health = PeerLinkHealth::of(link, app.now_ms);
    let dot = match &health {
        PeerLinkHealth::Reachable {
            expires_in_days: None,
        } => palette.success,
        PeerLinkHealth::Reachable { .. } => palette.warning,
        PeerLinkHealth::Expired | PeerLinkHealth::Failing { .. } => palette.error,
        PeerLinkHealth::Unreachable { .. } => fade(palette.muted, 0.3),
    };
    let forgetting =
        app.environments_map.forgetting.as_deref() == Some(link.environment_id.as_str());
    let environment_id = link.environment_id.clone();
    let forget = when_enabled(
        action(
            &format!("settings/env/links/{}/forget", link.environment_id),
            if forgetting {
                "Forgetting…"
            } else {
                "Forget"
            },
            ButtonLook::Destructive,
            palette,
        ),
        !forgetting,
        move |app: &mut App| super::forget(app, environment_id.clone()),
    );
    row()
        .key(format!("settings/env/links/{}", link.environment_id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                        .child(
                            text(link.label.clone())
                                .font(palette.ui(type_::BODY_MEDIUM))
                                .color(palette.foreground)
                                .truncate(),
                        ),
                )
                .child(
                    text(format!(
                        "{} · {}",
                        link.access.label(),
                        health.status_text()
                    ))
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted)
                    .truncate(),
                )
                .child(
                    text(link.urls.join(", "))
                        .font(palette.ui(type_::SMALL))
                        .color(fade(palette.muted, 0.8))
                        .truncate(),
                ),
        )
        .child(forget)
}
