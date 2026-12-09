//! Settings → Environments (`ConnectionsSettings view="environments"`): this app's own server,
//! the environments as a map or a list, and the folded Load balancing and Pull request sharing
//! rows. The map reads the connected environment's links (`peerLinks.list`).

pub mod fleet;
mod map;

use std::cell::{Cell, RefCell};

use rune::{Align, Cursor, El, TextEdit, col, row, text};
use serde_json::{Map, Value, json};
use t3_client_runtime::peer_links::PeerLinkList;
use t3_client_runtime::utility_rpc::{Feed, Fetched, UtilityRequest};

use super::controls::{
    action, group, icon_action, menu_aligned, menu_item, note, row_with, trigger,
};
use super::state::Scope;
use crate::app::{App, Panel, UiCommand, env_dispatch};
use crate::icons;
use crate::theme::{Palette, type_};
use crate::view::onboarding::{Connection, Environment, EnvironmentAction};
use crate::view::parts::toggle_switch;
use crate::view::pull_requests_panel::{segment, segment_track};
use crate::view::{ButtonLook, glyph};
use fleet::{EnvironmentInput, Outgoing, Phase, ViewTransform};

/// Whether the environments show as the map or the list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EnvironmentsView {
    /// The diagram (`EnvironmentsMap`), the default where there is room.
    #[default]
    Map,
    /// One row per environment.
    List,
}

/// What the map's details show (`FleetFocus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    /// A machine, by node id.
    Node(String),
    /// A link, by edge id.
    Edge(String),
}

/// The connected environment's links as last read.
#[derive(Default)]
pub struct PeerLinks {
    /// Where reads land.
    pub feed: Feed<PeerLinkList>,
    /// The environment the newest read asked (its id, or the window's key for it).
    pub asked_of: Option<String>,
    /// The newest answer.
    pub answer: Option<Fetched<PeerLinkList>>,
}

/// Settings → Environments' own state.
#[derive(Default)]
pub struct EnvironmentsUi {
    /// Map or list.
    pub view: EnvironmentsView,
    /// The map's `Find a machine`.
    pub query: TextEdit,
    /// A view set by zooming or panning; `None` fits the map.
    pub held: Option<ViewTransform>,
    /// The map's shape when the view was held; another shape fits the map again.
    pub held_key: RefCell<String>,
    /// The view last drawn, its fit's scale and the canvas's middle, for zoom and pan.
    pub drawn: Cell<Option<(ViewTransform, f32, [f32; 2])>>,
    /// The map's shape last drawn.
    pub drawn_key: RefCell<String>,
    /// The view a pan started from.
    pub pan_from: Option<ViewTransform>,
    /// What the details show.
    pub selection: Option<Focus>,
    /// Load balancing's fold.
    pub load_balancing_open: bool,
    /// Pull request sharing's fold.
    pub pull_requests_open: bool,
    /// The connected environment's links.
    pub links: PeerLinks,
    /// Where a Forget lands.
    pub unlink: Feed<()>,
    /// The link being forgotten, by linked environment id.
    pub forgetting: Option<String>,
    /// Why the last Forget failed.
    pub unlink_error: Option<String>,
}

/// The menu ids this page opens (the settings dialog keys menus by a static id).
const LOAD_MENUS: [(&str, &str); 3] = [
    ("local", "env-load-local"),
    ("remote", "env-load-remote"),
    ("saved", "env-load-saved"),
];
const SHARING_MENUS: [(&str, &str); 3] = [
    ("local", "env-pr-local"),
    ("remote", "env-pr-remote"),
    ("saved", "env-pr-saved"),
];
/// The map's `(?)` popover.
pub const HELP_MENU: &str = "env-map-help";

/// This device's switch for its own server (`LocalEnvironmentSetting`).
const LOCAL_ENVIRONMENT: &str = "localEnvironmentEnabled";
const LOAD_BALANCING: &str = "loadBalancingEnabled";
const LOAD_WEIGHTS: &str = "loadBalancingWeights";
const PULL_REQUEST_ROUTING: &str = "pullRequestRoutingPermissions";

const LOAD_PREFERENCES: [(u64, &str); 4] = [
    (100, "Prefer"),
    (50, "Normal"),
    (25, "Less often"),
    (0, "Manual only"),
];
const SHARING: [(&str, &str); 3] = [
    ("off", "Off"),
    ("read", "Read PRs"),
    ("read-write", "Read and act"),
];

/// The id links name `environment` by, or the window's own key for it.
fn identity(environment: &Environment) -> String {
    environment
        .environment_id
        .clone()
        .unwrap_or_else(|| environment.id.clone())
}

/// The environment the window is on while it is live: the one whose links the server lists.
fn connected(app: &App) -> Option<&Environment> {
    app.environments
        .environments
        .iter()
        .find(|environment| environment.current && environment.connection == Connection::Live)
}

/// Whether the connected server offers links: it supports them and Labs → Linked environments
/// is on there (`offersLinkedEnvironments`). Otherwise it is not asked.
fn offers_links(app: &App) -> bool {
    let supported = app.store.read(|state| {
        state
            .config()
            .is_some_and(|config| config.environment.capabilities.peer_links == Some(true))
    });
    supported
        && app
            .setting("linkedEnvironmentsEnabled", Scope::Server, &json!(false))
            .as_bool()
            .unwrap_or(false)
}

/// Asks the connected environment for its links, when it offers them.
pub fn load(app: &mut App) {
    let Some(asked_of) = connected(app).map(identity) else {
        return;
    };
    if !offers_links(app) {
        return;
    }
    let wake = crate::view::workspace::utility_wake(app);
    let ui = &mut app.environments_map;
    ui.links.asked_of = Some(asked_of);
    ui.links.answer = None;
    let ticket = ui.links.feed.ask(wake);
    app.send(UiCommand::Utility(UtilityRequest::PeerLinks { ticket }));
}

/// Reads the links again once the window is live on an environment they were not read for, as
/// after a reconnect or a switch, while the page is open.
pub fn follow_connection(app: &mut App) {
    let open = app.overlay == crate::app::Overlay::Settings
        && app.settings_ui.section == super::SettingsSection::Environments;
    let wanted = connected(app).map(identity);
    if open
        && offers_links(app)
        && wanted.is_some()
        && wanted != app.environments_map.links.asked_of
        && !app.environments_map.links.feed.is_pending()
    {
        load(app);
    }
}

/// Takes answers that landed; whether any did.
pub fn take_answers(app: &mut App) -> bool {
    let ui = &mut app.environments_map;
    let listed = ui
        .links
        .feed
        .take()
        .map(|answer| ui.links.answer = Some(answer));
    let unlinked = ui.unlink.take();
    if let Some(answer) = &unlinked {
        ui.forgetting = None;
        ui.unlink_error = match answer {
            Fetched::Ready(()) => None,
            Fetched::Unsupported => Some("This environment cannot forget links.".to_owned()),
            Fetched::Failed(reason) => Some(reason.clone()),
        };
    }
    if matches!(unlinked, Some(Fetched::Ready(()))) {
        ui.selection = None;
        load(app);
    }
    listed.is_some() || unlinked.is_some()
}

/// Forgets the connected environment's link to `environment_id` (`peerLinks.unlink`).
pub fn forget(app: &mut App, environment_id: String) {
    let wake = crate::view::workspace::utility_wake(app);
    let ui = &mut app.environments_map;
    ui.forgetting = Some(environment_id.clone());
    ui.unlink_error = None;
    let ticket = ui.unlink.ask(wake);
    app.send(UiCommand::Utility(UtilityRequest::PeerUnlink {
        environment_id,
        ticket,
    }));
}

/// The connected environment's links, as the map reads them.
fn outgoing(app: &App, environment: &Environment) -> Outgoing {
    if !(environment.current && environment.connection == Connection::Live) {
        return Outgoing::Unknown;
    }
    if !offers_links(app) {
        return Outgoing::Off;
    }
    let links = &app.environments_map.links;
    if links.asked_of.as_deref() != Some(identity(environment).as_str()) {
        return Outgoing::Loading;
    }
    match &links.answer {
        None => Outgoing::Loading,
        Some(Fetched::Ready(list)) => Outgoing::Loaded(list.links.clone()),
        Some(Fetched::Unsupported) => Outgoing::Off,
        Some(Fetched::Failed(reason)) => Outgoing::Error(reason.clone()),
    }
}

fn phase(connection: Connection) -> Phase {
    match connection {
        Connection::Live => Phase::Connected,
        Connection::Reconnecting => Phase::Reconnecting,
        Connection::Offline => Phase::Offline,
        Connection::Idle => Phase::Available,
    }
}

/// The environments the window knows, as the map reads them.
#[must_use]
pub fn inputs(app: &App) -> Vec<EnvironmentInput> {
    app.environments
        .environments
        .iter()
        .map(|environment| EnvironmentInput {
            key: environment.id.clone(),
            environment_id: environment.environment_id.clone(),
            label: environment.name.clone(),
            local: environment.local,
            phase: phase(environment.connection),
            address: environment.host.clone(),
            outgoing: outgoing(app, environment),
        })
        .collect()
}

/// The page, for a window `window_width` wide.
pub fn page(app: &App, palette: &Palette, window_width: f32) -> El {
    let mut sections = vec![
        this_app(app, palette),
        environments(app, palette, window_width),
    ];
    if app.environments_map.view == EnvironmentsView::List {
        sections.push(linked_environments(app, palette));
    }
    if app.environments.environments.len() >= 2 {
        sections.push(load_balancing(app, palette));
        sections.push(pull_request_sharing(app, palette));
    }
    super::controls::page(sections)
}

fn device_flag(app: &App, key: &str, default: bool) -> bool {
    app.setting(key, Scope::Device, &json!(default))
        .as_bool()
        .unwrap_or(default)
}

/// `This app`: the switch for this computer's own server (`LocalEnvironmentSetting`).
fn this_app(app: &App, palette: &Palette) -> El {
    let enabled = device_flag(app, LOCAL_ENVIRONMENT, true);
    let switch = toggle_switch(
        "settings/env/local-environment/switch",
        "Local environment",
        enabled,
        palette,
    )
    .cursor(Cursor::Pointer)
    .on_press(move |app: &mut App| {
        app.set_setting(
            LOCAL_ENVIRONMENT,
            Scope::Device,
            json!(!enabled),
            &json!(true),
        );
    });
    super::controls::section(
        "This app",
        None,
        group(
            vec![super::controls::highlighted(
                app,
                "local-environment",
                row_with(
                    "settings/env/local-environment".to_owned(),
                    "Local environment",
                    if enabled {
                        "Run agents on this computer. Turn off to use T3 Code only with remote \
                         environments."
                    } else {
                        "Turned off. Agents only run in remote environments."
                    },
                    Some(switch),
                    palette,
                ),
                palette,
            )],
            palette,
        ),
        palette,
    )
}

/// The `Environments` title with its `Map | List` switch, and `Add environment` at the right.
fn environments(app: &App, palette: &Palette, window_width: f32) -> El {
    let view = app.environments_map.view;
    let mut switch = segment_track("settings/env/view", "Show environments as", palette);
    for (choice, label, key) in [
        (EnvironmentsView::Map, "Map", "map"),
        (EnvironmentsView::List, "List", "list"),
    ] {
        switch = switch.child(
            segment(
                format!("settings/env/view/{key}"),
                label,
                view == choice,
                palette,
            )
            .on_press(move |app: &mut App| app.environments_map.view = choice),
        );
    }
    let add = icon_action(
        "settings/pair",
        "Add environment",
        &icons::PLUS,
        ButtonLook::Ghost,
        palette,
    )
    .on_press(|app: &mut App| {
        env_dispatch(app, EnvironmentAction::FocusPairing);
        app.open_panel(Panel::Environments);
    });
    let header = row()
        .w_full()
        .min_h(28.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .child(
            text("Environments".to_owned())
                .font(palette.ui(type_::HEADING))
                .color(palette.foreground),
        )
        .child(switch)
        .child(rune::el().grow(1.0).h(1.0))
        .child(add);
    let body = match view {
        EnvironmentsView::Map => map::card(app, palette, window_width),
        EnvironmentsView::List => list(app, palette),
    };
    col()
        .key("settings/env")
        .w_full()
        .gap(10.0)
        .child(header)
        .child(body)
}

/// The list: a row per environment with its connection and actions.
fn list(app: &App, palette: &Palette) -> El {
    let mut rows: Vec<El> = app
        .environments
        .environments
        .iter()
        .map(|environment| super::live::environment_row(environment, palette))
        .collect();
    if let Some(live) = &app.environments.live {
        rows.push(super::live::live_server_row(live, palette));
    }
    group(rows, palette)
}

/// `LinkedEnvironmentsSettings`: the connected environment's links, each with Forget.
fn linked_environments(app: &App, palette: &Palette) -> El {
    let host = connected(app).map(|environment| environment.name.clone());
    let title = match &host {
        Some(host) if app.environments.environments.len() > 1 => {
            format!("Linked environments · {host}")
        }
        _ => "Linked environments".to_owned(),
    };
    let links = &app.environments_map.links;
    let rows: Vec<El> = match (&host, &links.answer) {
        (Some(_), _) if !offers_links(app) => vec![row_with(
            "settings/env/links/off".to_owned(),
            "Linked environments is off",
            "Turn on Linked environments in Labs to link this environment to your other \
             machines.",
            None,
            palette,
        )],
        (None, _) => vec![note(
            "Connect to an environment to see the environments it links to.",
            palette,
        )],
        (Some(_), None) => vec![row_with(
            "settings/env/links/loading".to_owned(),
            "Loading linked environments…",
            "",
            None,
            palette,
        )],
        (Some(_), Some(Fetched::Failed(reason))) => vec![row_with(
            "settings/env/links/error".to_owned(),
            "Could not load linked environments",
            reason,
            Some(
                action(
                    "settings/env/links/retry",
                    "Retry",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(load),
            ),
            palette,
        )],
        (Some(_), Some(Fetched::Unsupported)) => vec![row_with(
            "settings/env/links/off".to_owned(),
            "Linked environments is off",
            "Turn on Linked environments in this environment's Labs settings to link it to other \
             machines.",
            None,
            palette,
        )],
        (Some(_), Some(Fetched::Ready(list))) if list.links.is_empty() => vec![row_with(
            "settings/env/links/none".to_owned(),
            "No linked environments",
            "Link another machine running T3 Code, such as a VPS, so agents here can launch and \
             drive threads there.",
            None,
            palette,
        )],
        (Some(_), Some(Fetched::Ready(list))) => list
            .links
            .iter()
            .map(|link| map::linked_row(app, link, palette))
            .collect(),
    };
    let mut body = rows;
    if let Some(error) = &app.environments_map.unlink_error {
        body.push(note(format!("Could not forget the link: {error}"), palette));
    }
    super::controls::section(&title, None, group(body, palette), palette)
}

/// One of the folded rows under the environments.
struct Fold {
    key: &'static str,
    title: &'static str,
    open: bool,
    toggle: fn(&mut App),
}

/// A folded row (`FoldedSettingsSection`): chevron, title and summary, `control` at the right.
fn folded(fold: &Fold, summary: &str, control: Option<El>, body: Vec<El>, palette: &Palette) -> El {
    let Fold {
        key,
        title,
        open,
        toggle,
    } = *fold;
    let chevron = glyph(&icons::CHEVRON_RIGHT, 16.0, palette.muted).rotate(if open {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    });
    let trigger = row()
        .key(format!("{key}/toggle"))
        .role("button")
        .label(title.to_owned())
        .expanded(open)
        .grow(1.0)
        .min_w(0.0)
        .min_h(44.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(toggle)
        .child(chevron)
        .child(
            text(title.to_owned())
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground),
        )
        .child(
            text(summary.to_owned())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    let header = row()
        .w_full()
        .px(16.0)
        .gap(16.0)
        .center_y()
        .child(trigger)
        .children(control);
    let mut rows = vec![header];
    if open {
        rows.extend(body);
    }
    col()
        .key(key.to_owned())
        .w_full()
        .child(group(rows, palette))
}

/// An environment's row in a folded section (`EnvironmentRow`): its icon, name and address.
fn environment_line(environment: &Environment, control: El, palette: &Palette) -> El {
    row()
        .key(format!("settings/env/row/{}", environment.id))
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(glyph(
            if environment.local {
                &icons::LAPTOP
            } else {
                &icons::CLOUD
            },
            16.0,
            palette.icon_muted,
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(environment.name.clone())
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground)
                        .truncate(),
                )
                .child(
                    text(environment.host.clone())
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate(),
                ),
        )
        .child(control)
}

fn object(app: &App, key: &str) -> Map<String, Value> {
    app.setting(key, Scope::Device, &json!({}))
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn load_weight(app: &App, environment: &Environment) -> u64 {
    match object(app, LOAD_WEIGHTS)
        .get(&identity(environment))
        .and_then(Value::as_u64)
    {
        None | Some(50) => 50,
        Some(0) => 0,
        Some(weight) if weight < 50 => 25,
        Some(_) => 100,
    }
}

fn sharing(app: &App, environment: &Environment) -> &'static str {
    let saved = object(app, PULL_REQUEST_ROUTING);
    let value = saved.get(&identity(environment)).and_then(Value::as_str);
    SHARING
        .iter()
        .map(|(value, _)| *value)
        .find(|known| Some(*known) == value)
        .unwrap_or("off")
}

fn menu_id(menus: &[(&str, &'static str)], environment: &Environment) -> Option<&'static str> {
    menus
        .iter()
        .find(|(key, _)| *key == environment.id)
        .map(|(_, id)| *id)
}

/// `LoadBalancingSettings`.
fn load_balancing(app: &App, palette: &Palette) -> El {
    let enabled = device_flag(app, LOAD_BALANCING, false);
    let summary = if enabled {
        let parts: Vec<String> = app
            .environments
            .environments
            .iter()
            .filter_map(|environment| match load_weight(app, environment) {
                100 => Some(format!("{} prefer", environment.name)),
                25 => Some(format!("{} less often", environment.name)),
                0 => Some(format!("{} manual only", environment.name)),
                _ => None,
            })
            .collect();
        parts.join(" · ")
    } else {
        "Off".to_owned()
    };
    let switch = toggle_switch(
        "settings/env/load-balancing/switch",
        "Automatically balance load",
        enabled,
        palette,
    )
    .cursor(Cursor::Pointer)
    .on_press(move |app: &mut App| {
        app.set_setting(
            LOAD_BALANCING,
            Scope::Device,
            json!(!enabled),
            &json!(false),
        );
    });
    let mut body = vec![note(
        "New threads in shared projects start on the machine with the most free CPU and memory, \
         weighted by each machine's preference.",
        palette,
    )];
    for environment in &app.environments.environments {
        let Some(id) = menu_id(&LOAD_MENUS, environment) else {
            continue;
        };
        let weight = load_weight(app, environment);
        let label = LOAD_PREFERENCES
            .iter()
            .find(|(value, _)| *value == weight)
            .map_or("Normal", |(_, label)| label);
        let mut control = trigger(
            &format!("settings/{id}"),
            &format!("{} load preference", environment.name),
            label,
            128.0,
            app.settings_ui.menu == Some(id),
            palette,
        );
        control = if enabled {
            control
                .cursor(Cursor::Pointer)
                .on_press(move |app: &mut App| app.toggle_settings_menu(id))
        } else {
            control.disabled(true).opacity(0.64)
        };
        body.push(environment_line(environment, control, palette));
    }
    let fold = Fold {
        key: "settings/env/load-balancing",
        title: "Load balancing",
        open: app.environments_map.load_balancing_open,
        toggle: |app| app.environments_map.load_balancing_open ^= true,
    };
    folded(&fold, &summary, Some(switch), body, palette)
}

/// `PullRequestRoutingSettings`.
fn pull_request_sharing(app: &App, palette: &Palette) -> El {
    let mut groups: Vec<String> = Vec::new();
    for (permission, words) in [("read-write", "read and act"), ("read", "read PRs")] {
        let names: Vec<&str> = app
            .environments
            .environments
            .iter()
            .filter(|environment| sharing(app, environment) == permission)
            .map(|environment| environment.name.as_str())
            .collect();
        if !names.is_empty() {
            groups.push(format!("{} {words}", names.join(", ")));
        }
    }
    let summary = if groups.is_empty() {
        "Off".to_owned()
    } else {
        groups.join(" · ")
    };
    let mut body = vec![note(
        "Machines you trust here can read PR data through each other's source control access. \
         Enable both machines. Read and act may use broader permissions than the machine that \
         owns them. This applies only to this device.",
        palette,
    )];
    for environment in &app.environments.environments {
        let Some(id) = menu_id(&SHARING_MENUS, environment) else {
            continue;
        };
        let current = sharing(app, environment);
        let label = SHARING
            .iter()
            .find(|(value, _)| *value == current)
            .map_or("Off", |(_, label)| label);
        let control = trigger(
            &format!("settings/{id}"),
            &format!("{} pull request routing", environment.name),
            label,
            128.0,
            app.settings_ui.menu == Some(id),
            palette,
        )
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App| app.toggle_settings_menu(id));
        body.push(environment_line(environment, control, palette));
    }
    let fold = Fold {
        key: "settings/env/pull-request-sharing",
        title: "Pull request sharing",
        open: app.environments_map.pull_requests_open,
        toggle: |app| app.environments_map.pull_requests_open ^= true,
    };
    folded(&fold, &summary, None, body, palette)
}

fn set_entry(app: &mut App, key: &str, environment_key: &str, value: Value) {
    let Some(environment) = app
        .environments
        .environments
        .iter()
        .find(|environment| environment.id == environment_key)
    else {
        return;
    };
    let mut saved = object(app, key);
    saved.insert(identity(environment), value);
    app.set_setting(key, Scope::Device, Value::Object(saved), &json!({}));
}

/// The open menu of this page, when `id` is one of its own.
pub fn menu(app: &App, id: &'static str, palette: &Palette) -> Option<El> {
    if id == HELP_MENU {
        return Some(map::help_menu(app, palette));
    }
    if let Some((environment, _)) = LOAD_MENUS.iter().find(|(_, menu)| *menu == id) {
        let current = app
            .environments
            .environments
            .iter()
            .find(|entry| entry.id == *environment)
            .map_or(50, |entry| load_weight(app, entry));
        let items = LOAD_PREFERENCES
            .iter()
            .map(|(value, label)| {
                let (value, environment) = (*value, *environment);
                menu_item(
                    format!("settings/{id}/{value}"),
                    label,
                    value == current,
                    palette,
                )
                .on_press(move |app: &mut App| {
                    app.close_settings_menu();
                    set_entry(app, LOAD_WEIGHTS, environment, json!(value));
                })
            })
            .collect();
        return Some(menu_aligned(id, 128.0, items, Align::End, palette));
    }
    let (environment, _) = SHARING_MENUS.iter().find(|(_, menu)| *menu == id)?;
    let current = app
        .environments
        .environments
        .iter()
        .find(|entry| entry.id == *environment)
        .map_or("off", |entry| sharing(app, entry));
    let items = SHARING
        .iter()
        .map(|(value, label)| {
            let (value, environment) = (*value, *environment);
            menu_item(
                format!("settings/{id}/{value}"),
                label,
                value == current,
                palette,
            )
            .on_press(move |app: &mut App| {
                app.close_settings_menu();
                set_entry(app, PULL_REQUEST_ROUTING, environment, json!(value));
            })
        })
        .collect();
    Some(menu_aligned(id, 128.0, items, Align::End, palette))
}

/// A quiet word, as the map's toolbar and strips set them (`text-2xs text-muted-foreground`).
fn quiet(words: impl Into<String>, palette: &Palette) -> El {
    text(words.into())
        .font(palette.ui(type_::MICRO))
        .color(palette.muted)
}
