//! The right split pane beside the chat (`RightPanelTabs`): a 52-point tab bar of open surfaces
//! with `+` and the layout controls at its end, then the shown surface, or with none shown the
//! centred `Open a surface` launcher (`RightPanelEmptyState`) whose single keys open each one.

use rune::tok::TextStyle;
use rune::{Edge, El, KeyEvent, ScrollSpec, col, el, row, text};
use t3_client_runtime::view_model::InspectorModel;
use t3_client_runtime::view_model::pull_requests::PullRequestLine;

use crate::app::{self, App, Overlay, Surface};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{Bind, empty_state};
use crate::view::pull_requests_panel::open_link;
use crate::view::workspace::{pointer, titlebar_toggle};
use crate::view::{ButtonLook, git_panel, glyph, inspector, kbd, mod_key, sidebar, terminal};

/// `PREVIEW_PANEL_DEFAULT_WIDTH`.
pub const PANE_WIDTH: f32 = 540.0;
/// The launcher's column (`max-w-xs`).
const LAUNCHER_WIDTH: f32 = 320.0;
/// `text-sm font-medium`: the launcher's heading.
const HEADING: TextStyle = TextStyle::new(14.0, 500.0).lh(20.0);

/// How wide the pane is in a workspace `width` points wide: nothing while it is closed or no
/// thread shows, all of it while maximized, else the default width, at most half.
#[must_use]
pub fn pane_width(app: &App, width: f32) -> f32 {
    if !app.right_panel.open || app.panel.is_some() || app.vm.conversation.is_none() {
        return 0.0;
    }
    if app.right_panel.maximized {
        width
    } else {
        PANE_WIDTH.min(width / 2.0).max(0.0)
    }
}

/// The surface's glyph (`RightPanelEmptyState`'s icons).
#[must_use]
pub fn icon(surface: Surface) -> &'static rune::Icon {
    match surface {
        Surface::Browser => &icons::GLOBE_2,
        Surface::Terminal => &icons::SQUARE_TERMINAL,
        Surface::Files => &icons::FILES,
        Surface::Diff => &icons::FILE_DIFF,
        Surface::PullRequest => &icons::GIT_PULL_REQUEST_ARROW,
        Surface::LinkedItems => &icons::LINK_2,
        Surface::Device => &icons::SMARTPHONE,
        Surface::Subagents => &icons::BOT,
        Surface::SideChat => &icons::MESSAGES_SQUARE,
    }
}

/// The launcher's single keys (`surfaceShortcutActionForKey`): while it shows and focus is not in
/// a text field, a bare letter opens its surface.
pub fn shortcut(app: &mut App, event: &KeyEvent, text_focused: bool) -> bool {
    if text_focused
        || app.overlay != Overlay::None
        || app.right_panel.active.is_some()
        || pane_width(app, 1.0) <= 0.0
        || event.mods.cmd
        || event.mods.ctrl
        || event.mods.alt
    {
        return false;
    }
    let rune::Key::Text(typed) = &event.key else {
        return false;
    };
    let mut chars = typed.chars();
    let (Some(letter), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let Some(surface) = Surface::ALL
        .into_iter()
        .find(|surface| surface.shortcut().eq_ignore_ascii_case(&letter))
    else {
        return false;
    };
    app.open_surface(surface);
    true
}

/// One open surface's tab: its glyph, which turns into the close `×` under the pointer, and its
/// name; the shown one on the accent.
fn tab(surface: Surface, active: bool, palette: &Palette) -> El {
    let key = format!("surfaces/tab/{}", surface.id());
    let close = el()
        .key(format!("{key}/close"))
        .role("button")
        .label(format!("Close {}", surface.label()))
        .size(16.0, 16.0)
        .center()
        .radius(metrics::RADIUS_SM)
        .hover_fill(palette.muted.alpha(0.18))
        .on_press(move |app: &mut App| app.close_surface(surface))
        .child(
            glyph(icon(surface), 12.0, palette.muted)
                .group_opacity(1.0, 0.0)
                .pin(Some(2.0), Some(2.0), None, None),
        )
        .child(
            glyph(&icons::X, 12.0, palette.foreground)
                .group_opacity(0.0, 1.0)
                .pin(Some(2.0), Some(2.0), None, None),
        );
    let mut tab = pointer(
        row()
            .key(key)
            .role("tab")
            .label(surface.label())
            .checked(active)
            .h(28.0)
            .pl(6.0)
            .pr(10.0)
            .gap(6.0)
            .center_y()
            .radius(metrics::RADIUS_MD)
            .hover_group()
            .on_press(move |app: &mut App| app.activate_surface(surface))
            .child(close)
            .child(
                text(surface.label())
                    .font(type_::SMALL_MEDIUM)
                    .color(if active {
                        palette.foreground
                    } else {
                        palette.muted
                    })
                    .group_color(palette.foreground)
                    .truncate(),
            ),
    );
    tab = if active {
        tab.fill(palette.accent)
    } else {
        tab.hover_fill(palette.accent.alpha(0.6))
    };
    tab
}

/// The tab bar: the open surfaces, `+`, then maximize, the terminal drawer and the pane's own
/// toggle (`PanelLayoutControls` moves here while the pane shows).
fn tab_bar(app: &App, palette: &Palette) -> El {
    let panel = &app.right_panel;
    let add = pointer(
        el().key("surfaces/add")
            .role("button")
            .label("Add panel surface")
            .help("Add panel surface")
            .size(24.0, 24.0)
            .center()
            .radius(metrics::RADIUS_MD)
            .hover_group()
            .hover_fill(palette.accent)
            .on_press(App::show_surface_launcher)
            .child(glyph(&icons::PLUS, 14.0, palette.muted).group_color(palette.foreground)),
    );
    let maximized = panel.maximized;
    let maximize = titlebar_toggle(
        "surfaces/maximize",
        &format!(
            "{} ({})",
            if maximized {
                "Restore panel size"
            } else {
                "Maximize panel"
            },
            crate::view::shortcut_label("Ctrl Alt E", crate::view::MAC)
        ),
        if maximized {
            &icons::MINIMIZE_2
        } else {
            &icons::MAXIMIZE_2
        },
        maximized,
        palette,
    )
    .on_press(App::toggle_right_panel_maximized);
    let terminal = titlebar_toggle(
        "surfaces/terminal-drawer",
        &format!("Toggle terminal drawer ({})", mod_key("J")),
        &icons::PANEL_BOTTOM,
        app.ui.terminal_open,
        palette,
    )
    .on_press(App::toggle_terminal);
    let close = titlebar_toggle(
        "header/git",
        &format!(
            "Toggle right panel ({})",
            crate::view::shortcut_label("Ctrl Alt B", crate::view::MAC)
        ),
        &icons::PANEL_RIGHT,
        true,
        palette,
    )
    .on_press(App::toggle_right_panel);
    row()
        .key("surfaces/tabbar")
        .role("tablist")
        .label("Workspace panel")
        .w_full()
        .h(metrics::TOPBAR_HEIGHT)
        .pl(8.0)
        .pr(12.0)
        .gap(4.0)
        .center_y()
        .window_drag()
        .children(
            panel
                .tabs
                .iter()
                .map(|surface| tab(*surface, panel.active == Some(*surface), palette)),
        )
        .child(add)
        .child(el().grow(1.0).h(1.0))
        .child(
            row()
                .key("surfaces/controls")
                .gap(4.0)
                .center_y()
                .child(maximize)
                .child(terminal)
                .child(close),
        )
}

/// One launcher row (`h-8 px-2.5 gap-2.5 text-sm`): the glyph, the name and its key cap.
fn launcher_row(surface: Surface, palette: &Palette) -> El {
    pointer(
        row()
            .key(format!("surfaces/launch/{}", surface.id()))
            .role("button")
            .label(surface.label())
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(metrics::CONTROL_RADIUS)
            .hover_fill(palette.accent.alpha(0.6))
            .on_press(move |app: &mut App| app.open_surface(surface))
            .child(glyph(icon(surface), 16.0, palette.foreground))
            .child(
                text(surface.label())
                    .font(type_::BODY)
                    .color(palette.foreground)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(kbd(&surface.shortcut().to_string(), palette)),
    )
}

/// `RightPanelEmptyState`: `Open a surface` over every surface, centred a topbar's height above
/// the middle.
fn launcher(palette: &Palette) -> El {
    col()
        .key("surfaces/launcher")
        .role("menu")
        .label("Open a surface")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(24.0)
        .pb(metrics::TOPBAR_HEIGHT)
        .child(
            col()
                .w_full()
                .max_w(LAUNCHER_WIDTH)
                .py(24.0)
                .gap(2.0)
                .child(
                    text("Open a surface")
                        .key("surfaces/launcher/title")
                        .font(HEADING)
                        .color(palette.foreground)
                        .align(rune::Align::Center)
                        .w_full()
                        .mb(10.0),
                )
                .children(
                    Surface::ALL
                        .into_iter()
                        .map(|surface| launcher_row(surface, palette)),
                ),
        )
}

/// A surface this client cannot host: what it does, and why it waits.
fn unavailable(surface: Surface, detail: &str, palette: &Palette) -> El {
    empty_state(
        &format!("surfaces/{}/unavailable", surface.id()),
        icon(surface),
        surface.label(),
        detail,
        None,
        palette,
    )
}

/// A pull request line in a surface: its state glyph, `#N`, its title, a chain's tag, indented
/// by its depth; a press opens it.
fn pull_request_line(line: &PullRequestLine, palette: &Palette) -> El {
    let (state_icon, tone) = sidebar::pull_request_tone(line.state, palette);
    let url = line.url.clone();
    let depth = f32::from(u8::try_from(line.depth.min(3)).unwrap_or(3));
    let mut item = pointer(
        row()
            .key(format!("surfaces/pr/{}", line.number))
            .role("link")
            .label(format!("#{}: {}", line.number, line.title))
            .w_full()
            .h(32.0)
            .pl(10.0 + depth * 12.0)
            .pr(10.0)
            .gap(8.0)
            .center_y()
            .radius(metrics::CONTROL_RADIUS)
            .hover_fill(palette.accent.alpha(0.6))
            .on_press_tx(open_link::<App>(url))
            .child(glyph(state_icon, 14.0, tone))
            .child(
                text(format!("#{}", line.number))
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .font_features([(*b"tnum", 1)]),
            )
            .child(
                text(line.title.clone())
                    .font(type_::BODY)
                    .color(palette.foreground.alpha(0.85))
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            ),
    );
    if let Some(stack) = line.stack {
        let kind = match stack.kind {
            t3_client_runtime::view_model::pull_requests::ChainKind::Native => "stack",
            t3_client_runtime::view_model::pull_requests::ChainKind::Derived => "chain",
        };
        item = item.child(
            text(format!("{kind} · {}", stack.size))
                .font(TextStyle::new(10.0, 400.0).lh(12.0))
                .color(palette.muted),
        );
    }
    item
}

/// A list surface: a scrolling column of rows under its heading.
fn list_surface(key: &str, heading: &str, rows: Vec<El>, palette: &Palette) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .pt(4.0)
        .child(
            text(heading.to_owned())
                .font(TextStyle::new(11.0, 500.0).lh(16.0))
                .color(palette.muted)
                .px(10.0)
                .py(8.0),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pb(12.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
}

fn pull_request_surface(model: Option<&InspectorModel>, palette: &Palette) -> El {
    let Some(current) = model.and_then(|model| model.pull_requests.first()) else {
        return unavailable(
            Surface::PullRequest,
            "No pull request on this branch yet.",
            palette,
        );
    };
    let (state_icon, tone) = sidebar::pull_request_tone(current.state, palette);
    let open = crate::view::button(
        "surfaces/pull-request/open",
        "Open pull request",
        ButtonLook::Outline,
        palette,
    )
    .cursor(rune::Cursor::Pointer)
    .on_press_tx(open_link::<App>(current.url.clone()));
    col()
        .key("surfaces/pull-request")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(22.0)
        .pt(12.0)
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(glyph(state_icon, 16.0, tone))
                .child(
                    text(format!("#{}", current.number))
                        .font(type_::BODY_MEDIUM)
                        .color(palette.muted),
                ),
        )
        .child(
            text(current.title.clone())
                .key("surfaces/pull-request/title")
                .font(type_::HEADING)
                .color(palette.foreground)
                .wrap(),
        )
        .child(open.mt(8.0))
}

/// The shown surface.
fn content(app: &App, surface: Surface, palette: &Palette, width: f32) -> El {
    let model = app.vm.inspector.as_ref();
    match surface {
        Surface::Diff if app.git_cwd.is_none() => {
            unavailable(surface, "Available for Git repositories.", palette)
        }
        Surface::Diff => git_panel::render(
            &app.git,
            palette,
            width,
            Bind {
                model: |app: &mut App| &mut app.git,
                dispatch: app::git_dispatch,
            },
        ),
        Surface::Terminal => terminal::pane(app, palette),
        Surface::PullRequest => pull_request_surface(model, palette),
        Surface::LinkedItems => {
            let lines = model
                .map(|model| model.pull_requests.as_slice())
                .unwrap_or_default();
            if lines.is_empty() {
                return unavailable(surface, "No linked items available.", palette);
            }
            list_surface(
                "surfaces/linked-items",
                &format!("Pull requests · {}", lines.len()),
                lines
                    .iter()
                    .map(|line| pull_request_line(line, palette))
                    .collect(),
                palette,
            )
        }
        Surface::Subagents => {
            let agents = model
                .map(|model| model.agents.as_slice())
                .unwrap_or_default();
            if agents.is_empty() {
                return unavailable(surface, "No subagents in this thread yet.", palette);
            }
            list_surface(
                "surfaces/subagents",
                &format!("Subagents · {}", agents.len()),
                agents
                    .iter()
                    .map(|agent| inspector::agent_row(app, agent, palette))
                    .collect(),
                palette,
            )
        }
        Surface::Files => unavailable(
            surface,
            "Browse this checkout's files in your editor; Open in from the thread details opens it.",
            palette,
        ),
        Surface::Browser => unavailable(surface, "Only available in the desktop app.", palette),
        Surface::Device => unavailable(
            surface,
            "Watch an iOS Simulator or Android Emulator from the desktop app.",
            palette,
        ),
        Surface::SideChat => unavailable(
            surface,
            "Ask a side question while this thread keeps working, from the web or desktop app.",
            palette,
        ),
    }
}

/// The pane, `width` points wide, sliding in from the trailing edge.
pub fn pane(app: &App, palette: &Palette, width: f32) -> El {
    let body = match app.right_panel.active {
        Some(surface) => col()
            .key(format!("surfaces/content/{}", surface.id()))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(content(app, surface, palette, width)),
        None => launcher(palette),
    };
    crate::motion::panel_slide(
        col()
            .key("surfaces")
            .role("complementary")
            .label("Workspace panel")
            .w(width)
            .h_full()
            .min_w(0.0)
            .fill(palette.background)
            .border_sides([0.0, 0.0, 0.0, 1.0], palette.border)
            .child(tab_bar(app, palette))
            .child(body),
        Edge::Trailing,
    )
}
