//! The workspace column: header breadcrumb, connection banner, conversation timeline, composer
//! dock and the collapsible terminal drawer.

use std::sync::{Arc, PoisonError};

use rune::tok::{TextStyle, motion};
use rune::{
    Anim, Color, Cursor, Curve, Easing, Edge, El, ScrollFade, ScrollSpec, Transition, Tx, col, el,
    row, text,
};
use rune_kit::Kit;
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::utility_rpc::{self, Wake};
use t3_client_runtime::view_model::ConversationModel;

use crate::app::{self, App, Panel, UiCommand};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{Bind, action_button, empty_state};
use crate::view::{
    ButtonLook, MAC, composer, git_panel, glyph, inspector, issues_panel, keybindings_panel,
    mcp_panel, minimap, mod_key, monogram, onboarding, pull_requests_panel, shortcut_label,
    surfaces, terminal, timeline,
};

/// What wakes the window once a utility view's read lands.
pub fn utility_wake(app: &App) -> Option<Wake> {
    let slot = Arc::clone(&app.link.as_ref()?.waker);
    Some(Arc::new(move || {
        let waker = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(waker) = waker {
            waker();
        }
    }))
}

/// Takes the utility views' answers that landed; whether any did.
pub fn take_utility_answers(app: &mut App) -> bool {
    let pull_requests = pull_requests_panel::take_answers(app);
    let issues = issues_panel::take_answers(app);
    let usage = app.usage.take_answer();
    let environments = crate::view::settings::environments::take_answers(app);
    let files = app.right_panel.files.take_answers();
    pull_requests || issues || usage || environments || files
}

/// Reads what a utility view shows as it opens.
pub fn load_utility(app: &mut App, panel: Panel) {
    match panel {
        Panel::PullRequests => pull_requests_panel::load(app),
        Panel::Issues => issues_panel::load(app),
        Panel::Git | Panel::Mcp | Panel::Keybindings | Panel::Environments => {}
    }
}

/// `--workspace-controls-left`: where the topbar's content starts when the sidebar is folded
/// away and no traffic lights are drawn; [`super::titlebar_lead`] clears them when they are.
const CONTROLS_LEFT: f32 = 12.0;

/// The `sm` workspace gutter (1.25rem).
const GUTTER: f32 = 20.0;

/// The chat canvas's key (`ChatCanvas`): the timeline and the composer under the topbar, which
/// the details card floats over.
pub const CANVAS: &str = "canvas";

/// The chat column's gutter on each side.
const LANE_GUTTER: f32 = 24.0;

/// How far above its end the timeline sits before "Scroll to end" shows.
const SCROLL_TO_END_GAP: f32 = 48.0;

/// What every control in the workspace does under the pointer: the pointing hand, and a hover
/// that lands at once and lets go over the web's `transition-colors` exit.
pub fn pointer(control: El) -> El {
    control
        .cursor(Cursor::Pointer)
        .hover_motion(Anim::INSTANT, motion::CSS_EXIT)
}

/// A titlebar control: the web's ghost `Toggle size="sm"`, 28 points, an 80% foreground glyph
/// that turns solid on the accent under the pointer and stays there while `on`, with `tip` as
/// its tooltip.
fn titlebar_control(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    palette: &Palette,
) -> El {
    let control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(tip.to_owned())
        .size(28.0, 28.0)
        .radius(metrics::RADIUS_MD)
        .center()
        .hover_group()
        .hover_fill(palette.accent)
        .press_fill(palette.accent)
        .press_scale(0.97);
    let ink = if on {
        palette.foreground
    } else {
        palette.foreground.alpha(0.8)
    };
    let control = if on {
        control.fill(palette.accent)
    } else {
        control
    };
    pointer(control.child(glyph(glyph_icon, 16.0, ink).group_color(palette.foreground)))
}

/// A titlebar toggle whose tooltip names it (the right split pane's layout controls).
pub(crate) fn titlebar_toggle(
    key: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    palette: &Palette,
) -> El {
    titlebar_control(key, tip, tip, glyph_icon, on, palette).checked(on)
}

fn titlebar_button(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    palette: &Palette,
) -> El {
    titlebar_control(key, label, tip, glyph_icon, false, palette)
}

/// A panel toggle (`PanelLayoutControls`), on the accent while its panel is open. Without a
/// thread there is nothing to open, so it rests disabled and its tooltip says why.
fn toggle(
    key: &str,
    label: &str,
    tip: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    enabled: bool,
    palette: &Palette,
) -> El {
    if !enabled && !on {
        return el()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .help(tip.to_owned())
            .size(28.0, 28.0)
            .center()
            .checked(false)
            .disabled(true)
            .child(glyph(glyph_icon, 16.0, palette.muted.alpha(0.6)));
    }
    titlebar_control(key, label, tip, glyph_icon, on, palette).checked(on)
}

/// A breadcrumb's `/` (`WorkspaceBreadcrumbSeparator`, in `--icon-muted`).
fn separator(palette: &Palette) -> El {
    text("/")
        .font(palette.ui(type_::BODY_MEDIUM))
        .color(palette.muted.alpha(0.55))
}

/// The bare topbar (`ChatView`'s `header`): 52 points, the `sm` gutter, a window drag region,
/// and the Show sidebar control parked clear of the window controls when the sidebar is away.
/// `hairline` draws `WorkspacePageHeader`'s `border-b` for pages without a scrolling timeline.
fn topbar(sidebar_visible: bool, titlebar_inset: f32, hairline: bool, palette: &Palette) -> El {
    let mut bar = row()
        .key("header")
        .h(metrics::TOPBAR_HEIGHT)
        .w_full()
        .pr(GUTTER)
        .gap(12.0)
        .center_y()
        .window_drag();
    if hairline {
        bar = bar.border_sides([0.0, 0.0, 1.0, 0.0], palette.border);
    }
    if sidebar_visible {
        bar.pl(GUTTER)
    } else {
        bar.pl(super::titlebar_lead(titlebar_inset, CONTROLS_LEFT))
            .child(crate::motion::cut(
                titlebar_button(
                    "header/sidebar",
                    "Show sidebar",
                    "Show sidebar",
                    &icons::PANEL_LEFT,
                    palette,
                )
                .on_press(App::show_sidebar),
            ))
    }
}

fn palette_button(palette: &Palette) -> El {
    titlebar_button(
        "header/palette",
        "Command palette",
        &format!("Command palette ({})", mod_key("K")),
        &icons::COMMAND,
        palette,
    )
    .on_press(|app: &mut App| app.toggle_overlay(crate::app::Overlay::Palette))
}

/// The topbar over a panel: its name, the palette and a way back to the thread.
fn panel_header(
    app: &App,
    panel: Panel,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
) -> El {
    let mut crumbs = row().gap(12.0).center_y().grow(1.0).min_w(0.0);
    if let Some(conversation) = app.vm.conversation.as_ref().filter(|_| panel == Panel::Git) {
        crumbs = crumbs
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .shrink()
                    .min_w(0.0)
                    .child(monogram(&conversation.badge, palette))
                    .child(
                        text(conversation.project_title.clone())
                            .font(palette.ui(type_::BODY_MEDIUM))
                            .color(palette.muted)
                            .truncate()
                            .shrink(),
                    ),
            )
            .child(separator(palette));
    }
    crumbs = crumbs.child(
        text(panel.title())
            .font(palette.ui(type_::BODY_MEDIUM))
            .color(palette.foreground)
            .truncate()
            .shrink(),
    );
    topbar(sidebar_visible, titlebar_inset, true, palette)
        .child(crumbs)
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(palette_button(palette))
                .child(
                    titlebar_button(
                        "header/close-panel",
                        "Back to the thread",
                        "Back to the thread (Esc)",
                        &icons::X,
                        palette,
                    )
                    .on_press(App::close_panel),
                ),
        )
}

/// The project crumb: its monogram and name, muted until the pointer brightens it; a press
/// starts a new thread in the project (`ChatHeader`'s project button).
fn project_crumb(conversation: &ConversationModel, palette: &Palette) -> El {
    let tip = format!("New thread in {}", conversation.project_title);
    pointer(
        row()
            .key("header/project")
            .role("button")
            .label(tip.clone())
            .help(tip)
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .max_w(240.0)
            .radius(metrics::RADIUS_SM)
            .hover_group()
            .on_press(App::new_thread)
            .child(monogram(&conversation.badge, palette))
            .child(
                text(conversation.project_title.clone())
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.muted)
                    .group_color(palette.foreground)
                    .truncate()
                    .shrink(),
            ),
    )
}

/// The thread's topbar: `project / title` (the branch lives in the details panel), then the
/// details, terminal and source-control toggles (`PanelLayoutControls`).
fn header(app: &App, palette: &Palette, sidebar_visible: bool, titlebar_inset: f32) -> El {
    let mut crumbs = row().gap(12.0).center_y().grow(1.0).min_w(0.0);
    if let Some(conversation) = &app.vm.conversation {
        crumbs = crumbs
            .child(project_crumb(conversation, palette))
            .child(separator(palette))
            .child(
                text(conversation.title.clone())
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.foreground)
                    .truncate()
                    .shrink(),
            );
    } else {
        // `NoActiveThreadState`'s Electron titlebar label.
        crumbs = crumbs.child(
            text("No active thread")
                .font(palette.ui(type_::SMALL))
                .color(palette.muted.alpha(0.5)),
        );
    }
    let has_thread = app.vm.conversation.is_some();
    let unavailable = |what: &str| format!("{what} is unavailable without a thread");
    let mut terminal_toggle = toggle(
        "header/terminal",
        "Toggle terminal",
        &if has_thread {
            format!("Toggle terminal drawer ({})", mod_key("J"))
        } else {
            unavailable("Terminal drawer")
        },
        &icons::PANEL_BOTTOM,
        app.ui.terminal_open,
        has_thread,
        palette,
    );
    if has_thread || app.ui.terminal_open {
        terminal_toggle = terminal_toggle.on_press(App::toggle_terminal);
    }
    let mut details_toggle = toggle(
        "header/details",
        "Thread details",
        &if has_thread {
            format!("Toggle thread details ({})", mod_key("I"))
        } else {
            unavailable("Thread details")
        },
        &icons::SQUARE_MENU,
        app.details_open(),
        has_thread,
        palette,
    );
    if has_thread || app.details_open() {
        details_toggle = details_toggle.on_press(App::toggle_inspector);
    }
    let controls = row()
        .key("header/controls")
        .gap(4.0)
        .center_y()
        .child(details_toggle);
    // With the right split pane open its tab bar carries the other controls
    // (`ThreadPanelHeaderControl`): only the details toggle stays on the chat's topbar.
    let controls = if surfaces::pane_width(app, 1.0) > 0.0 {
        controls
    } else {
        let mut panel_toggle = toggle(
            "header/git",
            "Toggle right panel",
            &if has_thread {
                format!("Toggle right panel ({})", shortcut_label("Ctrl Alt B", MAC))
            } else {
                "Right panel is unavailable without a thread".to_owned()
            },
            &icons::PANEL_RIGHT,
            false,
            has_thread,
            palette,
        );
        if has_thread {
            panel_toggle = panel_toggle.on_press(App::toggle_right_panel);
        }
        controls.child(terminal_toggle).child(panel_toggle)
    };
    topbar(sidebar_visible, titlebar_inset, !has_thread, palette)
        .child(crumbs)
        .child(controls)
}

/// The open panel, filling the workspace below the topbar.
fn panel_view(app: &App, panel: Panel, palette: &Palette, width: f32) -> El {
    let body = match panel {
        Panel::Git if app.git_cwd.is_none() => empty_state(
            "git/no-checkout",
            &icons::GIT_BRANCH,
            "No checkout yet",
            "Add a project or open a thread to see its branch and changes here.",
            None,
            palette,
        ),
        Panel::Git => git_panel::render(
            &app.git,
            palette,
            width,
            Bind {
                model: |app: &mut App| &mut app.git,
                dispatch: app::git_dispatch,
            },
        ),
        Panel::Mcp => mcp_panel::render(
            &app.mcp,
            palette,
            Bind {
                model: |app: &mut App| &mut app.mcp,
                dispatch: app::mcp_dispatch,
            },
        ),
        Panel::Keybindings => keybindings_panel::render(
            &app.keys,
            palette,
            Bind {
                model: |app: &mut App| &mut app.keys,
                dispatch: app::keys_dispatch,
            },
        ),
        Panel::Environments => onboarding::render(
            &app.environments,
            palette,
            Bind {
                model: |app: &mut App| &mut app.environments,
                dispatch: app::env_dispatch,
            },
        ),
        Panel::PullRequests | Panel::Issues => {
            let (links, projects) = app.store.read(|state| {
                let projects: Vec<(String, String)> = state
                    .projects()
                    .iter()
                    .map(|project| (project.id.to_string(), project.title.to_string()))
                    .collect();
                (utility_rpc::thread_links(state), projects)
            });
            let cx = pull_requests_panel::Context {
                now_ms: app.now_ms,
                links: &links,
                projects: &projects,
            };
            if panel == Panel::Issues {
                issues_panel::render(
                    &app.issues,
                    cx,
                    Bind {
                        model: |app: &mut App| &mut app.issues,
                        dispatch: issues_panel::dispatch,
                    },
                    palette,
                )
            } else {
                pull_requests_panel::render(
                    &app.pull_requests,
                    cx,
                    Bind {
                        model: |app: &mut App| &mut app.pull_requests,
                        dispatch: pull_requests_panel::dispatch,
                    },
                    palette,
                )
            }
        }
    };
    col().key("panel").w_full().grow(1.0).min_h(0.0).child(body)
}

/// Centres `child` in a column no wider than the device's chat width (Appearance → Chat width).
/// With `end_inset` the column ends that far from the right instead, clear of the details card
/// (`resolveChatCanvasLayout`).
pub fn chat_column(child: El, palette: &Palette, end_inset: f32) -> El {
    let lane = row().w_full().pl(LANE_GUTTER);
    let lane = if end_inset > 0.0 {
        lane.pr(end_inset).justify_end()
    } else {
        lane.pr(LANE_GUTTER).justify_center()
    };
    lane.child(
        col()
            .w_full()
            .max_w(palette.tuning.chat_max_width_pt)
            .child(child),
    )
}

/// How wide [`chat_column`]'s column is in a canvas `width` points wide.
fn lane_width(width: f32, max_chat: f32, end_inset: f32) -> f32 {
    let right = if end_inset > 0.0 {
        end_inset
    } else {
        LANE_GUTTER
    };
    max_chat.min((width - LANE_GUTTER - right).max(0.0))
}

/// How far [`chat_column`]'s column sits from the left of a canvas `width` points wide: the
/// gutter the turn minimap draws in (`measureTimelineGutter`).
fn lane_gutter(width: f32, max_chat: f32, end_inset: f32) -> f32 {
    let column = lane_width(width, max_chat, end_inset);
    if end_inset > 0.0 {
        width - end_inset - column
    } else {
        let room = (width - 2.0 * LANE_GUTTER).max(0.0);
        LANE_GUTTER + (room - column) / 2.0
    }
}

fn timeline_view(
    app: &App,
    conversation: &ConversationModel,
    kit: &Kit,
    palette: &Palette,
    lane: f32,
) -> El {
    if !conversation.loaded {
        return match &conversation.load_error {
            Some(error) => load_failed(&conversation.thread_id, error, palette),
            None => placeholder("Loading conversation…", palette),
        };
    }
    let entries = col()
        .key(minimap::CONTENT)
        .w_full()
        .gap(18.0)
        .pt(28.0)
        .pb(24.0)
        .children(timeline::rows(app, &conversation.entries, kit, palette));
    // The viewport's own child is the full-height content, so it overflows and can scroll.
    let viewport = col()
        .key("timeline")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        // The web's `--workspace-titlebar-scroll-fade-height` under the header, and a deeper fade
        // above the composer, each only while turns hide past that edge.
        .scroll_fade(ScrollFade::strength(24.0).with_end(ScrollFade::strength(36.0)))
        .on_scroll_tail_gap_if(SCROLL_TO_END_GAP, |app: &mut App, far| {
            app.timeline_ui.set_scrolled_up(far)
        })
        .child(chat_column(entries, palette, lane));
    let mut frame = col()
        .key("timeline/frame")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(viewport);
    let gutter = lane_gutter(app.canvas.get().0, palette.tuning.chat_max_width_pt, lane);
    if let Some(rail) = minimap::minimap(app, &conversation.entries, gutter, palette) {
        frame = frame.child(rail);
    }
    if app.timeline_ui.shows_scroll_to_end() {
        frame = frame.child(scroll_to_end(app, palette, lane));
    }
    frame
}

/// `ScrollToEndButton`: the glass `xs` pill floating over the timeline's foot while it sits
/// above its end, rising into place as it fades in; a press glides back to the end. It centres
/// over the chat column ([`chat_column`] with end inset `lane`), not the canvas, so it stays
/// over the composer while the details card pushes the column left.
fn scroll_to_end(app: &App, palette: &Palette, lane: f32) -> El {
    const ENTER: Curve = Curve::tween(0.18, Easing::EASE_OUT);
    const EXIT: Curve = Curve::tween(0.12, Easing::EASE_IN);
    let pill = pointer(
        row()
            .key("timeline/scroll-to-end")
            .role("button")
            .label("Scroll to end")
            .h(24.0)
            .pl(7.0)
            .pr(9.0)
            .gap(6.0)
            .center_y()
            .radius(12.0)
            .fill(palette.background.alpha(0.8))
            .backdrop_blur(12.0)
            .border(1.0, palette.border.alpha(palette.border.a * 0.6))
            .hover_border(palette.border)
            .shadow(1.0, 3.0, Color::BLACK.alpha(0.1))
            .hover_group()
            .press_scale(0.97)
            .on_press_tx(|app: &mut App, tx: &mut Tx| {
                tx.scroll_to_bottom("timeline");
                app.timeline_ui.set_scrolled_up(false);
            })
            .child(glyph(&icons::CHEVRON_DOWN, 14.0, palette.muted).group_color(palette.foreground))
            .child(
                text("Scroll to end")
                    .font(palette.ui(type_::SMALL_MEDIUM))
                    .color(palette.foreground),
            ),
    );
    let (canvas, max_chat) = (app.canvas.get().0, palette.tuning.chat_max_width_pt);
    row()
        .key("timeline/scroll-to-end/lane")
        .pin(
            Some(lane_gutter(canvas, max_chat, lane)),
            None,
            None,
            Some(10.0),
        )
        .w(lane_width(canvas, max_chat, lane))
        .justify_center()
        .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
        .transition_motion(ENTER, EXIT)
        .child(pill)
}

fn placeholder(message: &str, palette: &Palette) -> El {
    col()
        .key("timeline/empty")
        .w_full()
        .grow(1.0)
        .center()
        .child(
            text(message.to_owned())
                .font(palette.ui(type_::BODY))
                .color(palette.muted),
        )
}

/// The thread's snapshot failed to load: why, and a Retry that loads it again.
fn load_failed(thread_id: &str, error: &str, palette: &Palette) -> El {
    let thread_id = thread_id.to_owned();
    let retry = action_button(
        "timeline/retry",
        "Retry",
        ButtonLook::Outline,
        true,
        move |app: &mut App| {
            app.send(UiCommand::RetryThread {
                thread_id: thread_id.clone(),
            });
        },
        palette,
    );
    empty_state(
        "timeline/failed",
        &icons::TRIANGLE_ALERT,
        "Could not load conversation",
        error,
        Some(retry),
        palette,
    )
}

/// `EmptyTitle`: `text-xl font-semibold`.
const EMPTY_TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(28.0);

/// The draft hero's heading: `text-3xl font-normal tracking-tight`.
const HERO: TextStyle = TextStyle::new(30.0, 400.0).lh(36.0).tracking(-0.75);

/// The least room above the composer the hero keeps: two heading lines and their gap, over the
/// `pb-4` that parts it from the composer.
const HERO_ROOM: f32 = 2.0 * 36.0 + 8.0 + 16.0;

/// How far the composer's top sits from a draft canvas's top, `height` points tall: 5rem above
/// the middle (`before:basis-[max(0px,calc(50%-5rem))]`), or 12rem above the foot on a short
/// canvas (`max-height: 34rem`), always leaving the hero its room.
fn draft_composer_top(height: f32) -> f32 {
    let top = if height <= 544.0 {
        height - 192.0
    } else {
        height / 2.0 - 80.0
    };
    top.max(HERO_ROOM)
}

/// `DraftHeroProjectHeading`: a thread with nothing in it yet asks "What should we build in
/// <project>?" just above its composer, the project's name in medium weight; the name moves to
/// its own line when the column is too narrow for one. Without a project it asks what to work on.
fn draft_hero(conversation: &ConversationModel, palette: &Palette, lane: f32, top: f32) -> El {
    let style = palette.ui(HERO);
    let project = conversation.project_title.trim();
    let heading = if project.is_empty() {
        row().child(
            text("What should we work on?")
                .font(style)
                .color(palette.foreground),
        )
    } else {
        row()
            .gap(8.0)
            .flex_wrap()
            .child(
                text("What should we build in")
                    .font(style)
                    .color(palette.foreground),
            )
            .child(
                row()
                    .min_w(0.0)
                    .child(
                        text(project.to_owned())
                            .key("timeline/draft/project")
                            .font(TextStyle {
                                weight: 500.0,
                                ..style
                            })
                            .color(palette.foreground)
                            .truncate()
                            .shrink(),
                    )
                    .child(text("?").font(style).color(palette.foreground)),
            )
    };
    let label = if project.is_empty() {
        "What should we work on?".to_owned()
    } else {
        format!("What should we build in {project}?")
    };
    col()
        .key("timeline/draft")
        .w_full()
        .h(top)
        .justify_end()
        .pb(16.0)
        .child(chat_column(
            heading
                .key("timeline/draft/heading")
                .role("heading")
                .label(label)
                .w_full()
                .justify_center()
                .center_y(),
            palette,
            lane,
        ))
}

/// `NoActiveThreadState`: a centred title and one line of guidance.
fn no_thread(app: &App, palette: &Palette) -> El {
    if app.ui.selected_thread.is_some() {
        return placeholder("Creating thread…", palette).key("timeline/none");
    }
    let prompt = col()
        .w_full()
        .max_w(512.0)
        .px(32.0)
        .py(48.0)
        .gap(8.0)
        .items_center()
        .child(
            text("Pick a thread to continue")
                .font(palette.ui(EMPTY_TITLE))
                .color(palette.foreground),
        )
        .child(
            text("Select an existing thread or create a new one to get started.")
                .font(palette.ui(type_::BODY))
                .color(palette.muted)
                .wrap(),
        );
    col()
        .key("timeline/none")
        .w_full()
        .grow(1.0)
        .center()
        .child(prompt)
}

/// A compact action inside the connection strip.
fn strip_action(key: &str, label: &str, primary: bool, palette: &Palette) -> El {
    let action = pointer(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(24.0)
            .px(9.0)
            .center()
            .radius(6.0)
            .hover_group()
            .press_scale(0.97),
    );
    if primary {
        action
            .fill(palette.foreground.alpha(0.08))
            .hover_fill(palette.foreground.alpha(0.14))
            .child(
                text(label.to_owned())
                    .font(palette.ui(type_::SMALL_MEDIUM))
                    .color(palette.foreground),
            )
    } else {
        action.hover_fill(palette.accent).child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.muted)
                .group_color(palette.foreground),
        )
    }
}

/// A quiet strip under the header while the server is not live: a status glyph, what is
/// happening and why, then Reconnect and the way to another server (or back to the local one).
fn connection_banner(
    connection: &ConnectionStatus,
    environments: bool,
    palette: &Palette,
) -> Option<El> {
    let (glyph_icon, ink, title, detail) = match connection {
        ConnectionStatus::Live => return None,
        ConnectionStatus::Connecting => (
            &icons::LOADER,
            palette.muted,
            "Connecting to the server…".to_owned(),
            None,
        ),
        ConnectionStatus::Reconnecting { attempt, reason } => (
            &icons::LOADER,
            palette.warning,
            format!("Reconnecting (attempt {attempt})"),
            Some(reason.clone()),
        ),
        ConnectionStatus::Offline(reason) => (
            &icons::WIFI_OFF,
            palette.error,
            "Offline".to_owned(),
            Some(reason.clone()),
        ),
    };
    let mut strip = row()
        .key("connection")
        .role("status")
        .label(match &detail {
            Some(reason) => format!("{title}: {reason}"),
            None => title.clone(),
        })
        .w_full()
        .min_h(36.0)
        .pl(12.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_LG)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(glyph(glyph_icon, 14.0, ink))
        .child(
            text(title)
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        );
    strip = strip.child(match detail {
        Some(reason) => text(reason)
            .font(palette.ui(type_::SMALL))
            .color(palette.muted)
            .truncate()
            .shrink()
            .grow(1.0),
        None => el().grow(1.0),
    });
    if connection.can_reconnect() {
        strip = strip.child(
            strip_action("connection/reconnect", "Reconnect", true, palette)
                .on_press(App::reconnect),
        );
        if environments {
            strip = strip.child(
                strip_action("connection/environments", "Environments", false, palette)
                    .on_press(|app: &mut App| app.open_panel(Panel::Environments)),
            );
        }
    } else {
        strip = strip.pr(12.0);
    }
    Some(chat_column(strip, palette, 0.0).pt(8.0).pb(4.0))
}

/// The workspace column, `width` points wide: what the sidebar and details panel leave.
pub fn workspace(
    app: &App,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
    width: f32,
) -> El {
    if let Some(panel) = app.panel {
        let mut column = col()
            .key("workspace")
            .role("main")
            .w(width.max(0.0))
            .h_full()
            .min_w(0.0)
            .child(panel_header(
                app,
                panel,
                palette,
                sidebar_visible,
                titlebar_inset,
            ));
        let environments = panel != Panel::Environments;
        if let Some(banner) = connection_banner(&app.vm.connection, environments, palette) {
            column = column.child(banner);
        }
        return column.child(panel_view(app, panel, palette, width));
    }
    let pane = surfaces::pane_width(app, width);
    if pane > 0.0 && app.right_panel.maximized {
        return surfaces::pane(app, palette, width);
    }
    let chat = chat_workspace(app, palette, sidebar_visible, titlebar_inset, width - pane);
    if pane <= 0.0 {
        return chat;
    }
    row()
        .key("workspace/split")
        .w(width.max(0.0))
        .h_full()
        .min_w(0.0)
        .child(chat)
        .child(surfaces::pane(app, palette, pane))
}

/// The chat column `width` points wide: its topbar, the timeline under the composer with the
/// details card on its canvas, and the terminal drawer.
fn chat_workspace(
    app: &App,
    palette: &Palette,
    sidebar_visible: bool,
    titlebar_inset: f32,
    width: f32,
) -> El {
    let kit = palette.kit();
    let card = app
        .vm
        .inspector
        .as_ref()
        .filter(|_| app.ui.inspector_open)
        .zip(inspector::card_placement(app.canvas.get()));
    let lane = card.map_or(0.0, |_| {
        inspector::lane_end_inset(width, palette.tuning.chat_max_width_pt, LANE_GUTTER)
    });
    app.lane_width
        .set(lane_width(width, palette.tuning.chat_max_width_pt, lane));
    let draft = app
        .vm
        .conversation
        .as_ref()
        .filter(|conversation| conversation.loaded && conversation.entries.is_empty());
    let body = match (draft, app.vm.conversation.as_ref()) {
        (Some(conversation), _) => draft_hero(
            conversation,
            palette,
            lane,
            draft_composer_top(app.canvas.get().1),
        ),
        (None, Some(conversation)) => timeline_view(app, conversation, &kit, palette, lane),
        (None, None) => no_thread(app, palette),
    };
    let mut column = col()
        .key("workspace")
        .role("main")
        .w(width.max(0.0))
        .h_full()
        .min_w(0.0)
        .child(header(app, palette, sidebar_visible, titlebar_inset));
    if let Some(banner) = connection_banner(&app.vm.connection, true, palette) {
        column = column.child(banner);
    }
    let mut canvas = col()
        .key(CANVAS)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(body)
        .child(composer::composer(app, &kit, palette, lane));
    if draft.is_some() {
        canvas = canvas.child(el().grow(1.0));
    }
    if let Some((model, placement)) = card {
        canvas = canvas.child(inspector::inline(app, model, palette, placement));
    }
    column = column.child(canvas);
    let terminal_in_pane = surfaces::pane_width(app, width) > 0.0
        && app.right_panel.active == Some(app::Surface::Terminal);
    if app.ui.terminal_open && !terminal_in_pane {
        column = column.child(crate::motion::panel_slide(
            terminal::drawer(app, palette),
            Edge::Bottom,
        ));
    }
    column
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rune::{Env, Runtime};
    use t3_client_runtime::editors::EditorId;
    use t3_client_runtime::view_model::{
        ConversationModel, InspectorAgent, InspectorModel, ProjectBadge, ProjectColor, RowStatus,
        TimelineEntry, details,
    };

    use crate::app::{App, Link, UiCommand};

    fn conversation(turns: usize) -> ConversationModel {
        let entries = (0..turns)
            .flat_map(|turn| {
                [
                    TimelineEntry::User {
                        id: format!("ask{turn}"),
                        text: format!("Question number {turn}"),
                        images: Vec::new(),
                        at: None,
                    },
                    TimelineEntry::Assistant {
                        id: format!("reply{turn}"),
                        text: "A reply long enough to take a few lines of the timeline, \
                            so that forty of them overflow any window."
                            .into(),
                        streaming: false,
                        at: None,
                        source: None,
                    },
                ]
            })
            .collect();
        ConversationModel {
            thread_id: "t1".into(),
            title: "Share links".into(),
            project_title: "postplan".into(),
            badge: ProjectBadge {
                monogram: "PP".into(),
                color: ProjectColor::Orange,
            },
            cwd: Some("/w/postplan".into()),
            status: RowStatus::Idle,
            entries: Arc::new(entries),
            loaded: true,
            load_error: None,
            worktree: false,
            working_since: None,
            working: false,
            run_live: false,
            background_work: None,
        }
    }

    fn inspector_model() -> InspectorModel {
        let status: t3_client_runtime::wire::VcsStatusSummary =
            serde_json::from_value(serde_json::json!({
                "isRepo": true, "refName": "t3/share-links", "hasWorkingTreeChanges": true,
                "hasPrimaryRemote": true, "hasUpstream": true, "aheadCount": 0,
                "behindCount": 0, "pr": null,
                "workingTree": { "files": [], "insertions": 1, "deletions": 0 },
                "branchChanges": { "baseRef": "origin/main", "insertions": 4, "deletions": 0 },
                "sourceControlProvider": { "kind": "github", "name": "GitHub" }
            }))
            .expect("a status");
        let agent = |id: &str, status: RowStatus| InspectorAgent {
            thread_id: id.into(),
            title: format!("Agent {id}"),
            status,
            ..InspectorAgent::default()
        };
        InspectorModel {
            cwd: Some("/w/postplan".into()),
            worktree: false,
            loaded: true,
            is_repo: true,
            branch: Some("t3/share-links".into()),
            changes: details::changes_totals(&status),
            quick_action: details::quick_action(Some(&status), false),
            git_menu: details::menu_items(Some(&status), false),
            source_control: Some("github".into()),
            branches: Vec::new(),
            scripts: Vec::new(),
            editors: vec![EditorId::Zed, EditorId::FileManager],
            agents: vec![agent("a1", RowStatus::Done), agent("a2", RowStatus::Failed)],
            pull_requests: Vec::new(),
        }
    }

    fn shell(app: App, size: (f32, f32)) -> Runtime<App> {
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime(size, Env::new(true, 1.0));
        settle(&mut runtime);
        runtime
    }

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
        runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    fn drag(runtime: &mut Runtime<App>, from: (f32, f32), by: (f32, f32)) {
        runtime.pointer_move(from.0, from.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_down(from.0, from.1);
        runtime.frame(1.0 / 60.0);
        for step in 1..=4_u8 {
            let t = f32::from(step) / 4.0;
            runtime.pointer_move(from.0 + by.0 * t, from.1 + by.1 * t);
            runtime.frame(1.0 / 60.0);
        }
        runtime.pointer_up(from.0 + by.0, from.1 + by.1);
        settle(runtime);
    }

    fn shows(runtime: &Runtime<App>, wanted: &str) -> bool {
        runtime
            .elements()
            .into_iter()
            .any(|element| element.opacity > 0.01 && element.text.as_deref() == Some(wanted))
    }

    /// A reply's table whose first column holds long code spans, as the agent wrote it.
    const FERRUM_TABLE: &str = "Estado actual:\n\n\
        | Superficie / RPC que usa t3-ui-rune | Estado en Ferrum | Evidencia |\n\
        |---|---|---|\n\
        | `orchestration.subscribeShell` (`omitIdleSubagents`, `requestCompletionMarker`) \
        | Implementado | `crates/t3-server/src/ws/shell.rs` replica deltas y `snapshot-required` |\n\
        | `attachments.createUploadUrl`, `assets.createUrl`, `message.dispatch` \
        (`attachments` + `context` + steer/queue) | Parcial: falta `context.records` de tipo \
        `response` | `crates/t3-rpc/src/attachments.rs:88`, prueba `upload_then_dispatch` |\n\
        | `shell.openInEditor` | Implementado | `crates/t3-server/src/shell.rs` |\n";

    #[test]
    fn a_reply_table_fits_the_lane_wrapping_its_cells_instead_of_clipping_columns() {
        let mut conversation = conversation(1);
        Arc::make_mut(&mut conversation.entries).push(TimelineEntry::Assistant {
            id: "table".into(),
            text: FERRUM_TABLE.into(),
            streaming: false,
            at: None,
            source: None,
        });
        let mut app = App::default();
        app.vm.conversation = Some(conversation);
        let mut runtime = shell(app, (1300.0, 900.0));
        let check = |runtime: &Runtime<App>| {
            let lane = rect(runtime, "composer");
            let elements = runtime.elements();
            let table = elements
                .iter()
                .find(|element| element.role == "table")
                .expect("the table")
                .rect;
            assert!(
                close(table[0], lane[0]) && close(table[2], lane[2]),
                "the table spans the lane: {table:?} {lane:?}"
            );
            let headers: Vec<[f32; 4]> = elements
                .iter()
                .filter(|element| element.role == "columnheader")
                .map(|element| element.rect)
                .collect();
            assert_eq!(headers.len(), 3);
            for header in &headers {
                assert!(
                    header[2] > 100.0 && header[0] + header[2] <= lane[0] + lane[2] + 0.5,
                    "every column is readable inside the lane: {header:?} {lane:?}"
                );
            }
            let wrapped = elements
                .iter()
                .filter(|element| element.role == "cell")
                .map(|element| element.rect[3])
                .fold(0.0, f32::max);
            assert!(
                wrapped > 60.0,
                "the code-span cell wraps onto more lines: {wrapped}"
            );
        };
        check(&runtime);
        // The details card narrows the lane, and the table follows it.
        runtime.update(|app, _| {
            app.vm.inspector = Some(inspector_model());
            app.ui.inspector_open = true;
        });
        settle(&mut runtime);
        assert!(rect(&runtime, "composer")[2] < 736.0, "a narrower lane");
        check(&runtime);
    }

    #[test]
    fn a_failed_load_says_why_and_retries_until_it_loads() {
        let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App {
            link: Some(Link {
                commands,
                waker: Arc::default(),
                favicons: None,
                attachment_images: None,
            }),
            ..App::default()
        };
        let mut failed = conversation(0);
        failed.loaded = false;
        failed.load_error = Some("HTTP 500: thread snapshot unavailable".into());
        app.vm.conversation = Some(failed);
        let mut runtime = shell(app, (1100.0, 700.0));
        assert!(shows(&runtime, "Could not load conversation"));
        assert!(shows(&runtime, "HTTP 500: thread snapshot unavailable"));
        assert!(!shows(&runtime, "Loading conversation…"));

        let [x, y, w, h] = rect(&runtime, "timeline/retry");
        runtime.pointer_move(x + w / 2.0, y + h / 2.0);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::Pointer);
        runtime.click("timeline/retry");
        assert_eq!(
            sent.try_recv().expect("a command"),
            UiCommand::RetryThread {
                thread_id: "t1".into()
            }
        );

        // The retry clears the failure, and the timeline waits on the load again.
        runtime.update(|app, _| {
            if let Some(conversation) = app.vm.conversation.as_mut() {
                conversation.load_error = None;
            }
        });
        settle(&mut runtime);
        assert!(shows(&runtime, "Loading conversation…"));
        assert!(runtime.presented("timeline/retry").is_none());
    }

    #[test]
    fn scroll_to_end_floats_in_while_scrolled_up_and_glides_back() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(40));
        let mut runtime = shell(app, (1100.0, 700.0));
        assert!(
            runtime.presented("timeline/scroll-to-end").is_none(),
            "a timeline at its end offers nothing"
        );
        let [x, y, w, h] = rect(&runtime, "timeline");
        runtime.wheel(x + w / 2.0, y + h / 2.0, 600.0);
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.timeline_ui.scrolled_up());
        let lane = |runtime: &Runtime<App>| {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("timeline/scroll-to-end/lane"))
                .map(|element| (element.opacity, element.rect[1]))
        };
        let mut entering = lane(&runtime);
        for _ in 0..4 {
            if entering.is_some() {
                break;
            }
            runtime.frame(1.0 / 60.0);
            entering = lane(&runtime);
        }
        let (shown, top) = entering.expect("the pill mounts on the next poll");
        settle(&mut runtime);
        let (_, rest) = lane(&runtime).expect("the pill rests");
        assert!(
            shown < 1.0 && top > rest,
            "it fades and rises in: {shown}, {top} → {rest}"
        );
        let pill = rect(&runtime, "timeline/scroll-to-end");
        assert!(
            close(pill[0] + pill[2] / 2.0, x + w / 2.0),
            "centred over the timeline"
        );
        assert!(
            pill[1] + pill[3] < y + h && pill[1] + pill[3] > y + h - 40.0,
            "floating at its foot: {pill:?} in {:?}",
            [x, y, w, h]
        );
        runtime.pointer_move(pill[0] + pill[2] / 2.0, pill[1] + pill[3] / 2.0);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::Pointer);

        // The lane around the pill lets the wheel through to the timeline.
        runtime.wheel(x + 40.0, pill[1] + pill[3] / 2.0, -30.0);
        settle(&mut runtime);
        assert!(
            runtime.state.timeline_ui.scrolled_up(),
            "still above the end"
        );

        runtime.click("timeline/scroll-to-end");
        settle(&mut runtime);
        settle(&mut runtime);
        assert!(!runtime.state.timeline_ui.scrolled_up(), "back at the end");
        assert!(runtime.presented("timeline/scroll-to-end").is_none());
    }

    #[test]
    fn an_empty_thread_asks_what_to_build_in_its_project_just_above_the_composer() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(0));
        let runtime = shell(app, (1440.0, 900.0));
        assert!(!shows(&runtime, "Send a message to start this thread."));
        let text_rect = |wanted: &str, below: f32| {
            runtime
                .elements()
                .into_iter()
                .find(|element| {
                    element.opacity > 0.01
                        && element.text.as_deref() == Some(wanted)
                        && element.rect[1] >= below
                })
                .unwrap_or_else(|| panic!("{wanted} is drawn"))
                .rect
        };
        let lead = text_rect("What should we build in", 0.0);
        let (project, mark) = (
            rect(&runtime, "timeline/draft/project"),
            text_rect("?", lead[1]),
        );
        assert!(
            close(lead[1], project[1]) && project[0] > lead[0] + lead[2],
            "one line on a wide column: {lead:?} {project:?}"
        );
        let (composer, canvas) = (rect(&runtime, "composer"), rect(&runtime, super::CANVAS));
        assert!(
            close(composer[1], canvas[1] + canvas[3] / 2.0 - 80.0),
            "the composer's top sits 5rem above the canvas's middle: {composer:?} {canvas:?}"
        );
        assert!(
            close(composer[1] - (lead[1] + lead[3]), 16.0),
            "the heading sits just over it: {lead:?} {composer:?}"
        );
        assert!(
            ((lead[0] + mark[0] + mark[2]) / 2.0 - (composer[0] + composer[2] / 2.0)).abs() <= 1.0,
            "centred over the composer: {lead:?} {mark:?} {composer:?}"
        );
        assert_eq!(
            super::draft_composer_top(500.0),
            308.0,
            "a short canvas keeps it low"
        );
        assert_eq!(super::draft_composer_top(150.0), super::HERO_ROOM);
    }

    #[test]
    fn scroll_to_end_centres_over_the_chat_column_wherever_the_column_sits() {
        let centre = |rect: [f32; 4]| rect[0] + rect[2] / 2.0;
        let pill_over_column = |runtime: &mut Runtime<App>, case: &str| {
            let [x, y, w, h] = rect(runtime, "timeline");
            runtime.wheel(x + w / 4.0, y + h / 2.0, 600.0);
            settle(runtime);
            assert!(
                runtime.state.timeline_ui.scrolled_up(),
                "{case}: scrolled up"
            );
            let (pill, composer) = (
                rect(runtime, "timeline/scroll-to-end"),
                rect(runtime, "composer"),
            );
            assert!(
                (centre(pill) - centre(composer)).abs() <= 1.0,
                "{case}: the pill centres over the composer's column: {pill:?} {composer:?}"
            );
            (centre(pill), centre([x, y, w, h]))
        };

        let mut runtime = shell(with_card(false), (1440.0, 900.0));
        let (pill, timeline) = pill_over_column(&mut runtime, "details open");
        assert!(
            timeline - pill > 50.0,
            "the details card shifts the column, and the pill with it: {pill} vs {timeline}"
        );

        runtime.update(|app, _| app.ui.inspector_open = false);
        settle(&mut runtime);
        let (pill, timeline) = pill_over_column(&mut runtime, "details closed");
        assert!(
            (pill - timeline).abs() <= 1.0,
            "a centred column: {pill} vs {timeline}"
        );

        runtime.update(|app, _| app.right_panel.open = true);
        settle(&mut runtime);
        assert!(
            runtime.presented("workspace/split").is_some(),
            "the split pane"
        );
        pill_over_column(&mut runtime, "split pane");
    }

    /// A window over `app` whose commands land in the returned receiver.
    fn linked(
        mut app: App,
        size: (f32, f32),
    ) -> (
        Runtime<App>,
        tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    ) {
        let (commands, sent) = tokio::sync::mpsc::unbounded_channel();
        app.link = Some(Link {
            commands,
            waker: Arc::default(),
            favicons: None,
            attachment_images: None,
        });
        (shell(app, size), sent)
    }

    /// `App::toggle_inspector` derives the card from the store; these windows have no thread
    /// there, so the model arrives the way the toggle's refresh brings it.
    fn with_card(popover: bool) -> App {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(40));
        app.vm.inspector = Some(inspector_model());
        app.ui.inspector_open = !popover;
        app.ui.inspector_popover = popover;
        app
    }

    #[test]
    fn the_details_card_floats_in_the_canvas_corner_and_the_chat_lane_clears_it() {
        let (mut runtime, mut sent) = linked(with_card(false), (1440.0, 900.0));
        settle(&mut runtime);
        let card = rect(&runtime, "thread-details");
        let canvas = rect(&runtime, super::CANVAS);
        assert!(
            close(card[0] + card[2], canvas[0] + canvas[2] - 12.0) && close(card[2], 280.0),
            "280 points wide, 12 from the canvas's right edge: {card:?}"
        );
        assert!(
            close(card[1], canvas[1] + 12.0),
            "12 points into the canvas under the topbar: {card:?} {canvas:?}"
        );
        assert!(
            card[3] < canvas[3] - 24.0,
            "as tall as its rows, not the canvas: {card:?}"
        );
        assert!(
            runtime.presented("inspector/close").is_none() && !shows(&runtime, "Thread details"),
            "no titlebar and no close control"
        );
        let toggle = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("header/details"))
            .expect("the topbar toggle");
        assert!(
            toggle.fill.a > 0.0,
            "the toggle sits on its pill while open"
        );
        let composer = rect(&runtime, "composer");
        assert!(
            composer[0] + composer[2] <= card[0] - 32.0 + 0.5,
            "the chat lane ends 32 points left of the card: {composer:?} {card:?}"
        );
        for row in [
            "thread-details/environment",
            "thread-details/open-in",
            "thread-details/scripts/add",
            "thread-details/branch",
            "thread-details/git",
            "thread-details/changes",
            "thread-details/lineage",
        ] {
            let at = rect(&runtime, row);
            assert!(close(at[3], 32.0), "{row} is a 32-point row: {at:?}");
            assert!(
                close(at[0], card[0] + 1.0 + 8.0) && close(at[2], 280.0 - 2.0 - 16.0),
                "{row} sits inside the section's 8-point padding: {at:?}"
            );
        }
        assert!(shows(&runtime, "Open in Zed"));
        assert!(shows(&runtime, "Commit, push & PR"));
        assert!(shows(&runtime, "vs origin/main") && shows(&runtime, "+4"));

        assert!(runtime.presented("thread-details/lineage-list").is_none());
        let lineage = rect(&runtime, "thread-details/lineage");
        let failed = rect(&runtime, "thread-details/lineage-failed");
        assert!(
            shows(&runtime, "1 failed"),
            "the failed count beside the label"
        );
        assert!(
            failed[0] > lineage[0] + 100.0
                && failed[0] + failed[2] < lineage[0] + lineage[2] - 16.0
                && failed[1] >= lineage[1]
                && failed[1] + failed[3] <= lineage[1] + lineage[3],
            "`1 failed` sits inside the row, before its count and chevron: {failed:?} {lineage:?}"
        );
        runtime.click("thread-details/lineage");
        settle(&mut runtime);
        assert!(runtime.presented("thread-details/agent/a1").is_some());
        runtime.click("thread-details/lineage");
        settle(&mut runtime);
        assert!(runtime.presented("thread-details/lineage-list").is_none());

        runtime.click("thread-details/open-in/menu");
        settle(&mut runtime);
        let menu = rect(&runtime, "thread-details/menu");
        let open_in = rect(&runtime, "thread-details/open-in");
        assert!(
            close(menu[2], open_in[2]) && menu[1] >= open_in[1] + open_in[3],
            "the menu hangs under the row, as wide as it: {menu:?} {open_in:?}"
        );
        assert!(
            runtime
                .presented("thread-details/menu/editor/zed")
                .is_some()
        );
        runtime.click("thread-details/open-in/menu");
        settle(&mut runtime);

        while sent.try_recv().is_ok() {}
        runtime.click("thread-details/open-in/open");
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            sent.try_recv().ok(),
            Some(UiCommand::OpenInEditor {
                cwd: "/w/postplan".into(),
                editor: "zed".into(),
                position: None,
            })
        );
    }

    #[test]
    fn a_narrow_canvas_opens_the_card_as_a_popover_under_the_topbar() {
        let mut runtime = shell(with_card(true), (1000.0, 800.0));
        settle(&mut runtime);
        assert!(runtime.presented("thread-details/inline").is_none());
        let card = rect(&runtime, "thread-details");
        let header = rect(&runtime, "header");
        assert!(
            close(card[1], header[1] + header[3]) && close(card[0] + card[2], 1000.0 - 12.0),
            "under the topbar's end: {card:?} {header:?}"
        );
        assert!(close(card[2], 296.0), "the popover's width: {card:?}");
        runtime.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        settle(&mut runtime);
        assert!(!runtime.state.ui.inspector_popover, "Escape closes it");
        assert!(runtime.presented("thread-details").is_none());

        let mut inline_only = with_card(false);
        inline_only.ui.inspector_popover = false;
        let runtime = shell(inline_only, (1000.0, 800.0));
        assert!(
            runtime.presented("thread-details").is_none(),
            "an inline card left open does not pop over a narrow window unasked"
        );
    }

    #[test]
    fn the_terminal_slides_up_and_its_top_edge_drags_between_bounds() {
        let mut app = App::default();
        app.vm.conversation = Some(conversation(2));
        let mut runtime = shell(app, (1280.0, 900.0));
        runtime.click("header/terminal");
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        let entering = rect(&runtime, "terminal");
        settle(&mut runtime);
        let drawer = rect(&runtime, "terminal");
        assert!(
            close(drawer[3], 280.0) && close(drawer[1] + drawer[3], 900.0),
            "a 280pt drawer at the foot: {drawer:?}"
        );
        assert!(entering[1] > drawer[1] + 1.0, "it slid up: {entering:?}");

        let handle = rect(&runtime, "terminal/resize");
        let grip = (handle[0] + handle[2] / 2.0, handle[1] + handle[3] / 2.0);
        runtime.pointer_move(grip.0, grip.1);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.cursor(), rune::Cursor::ResizeRow);
        drag(&mut runtime, grip, (0.0, -100.0));
        let drawer = rect(&runtime, "terminal");
        assert!(
            close(drawer[3], 380.0) && close(drawer[1] + drawer[3], 900.0),
            "{drawer:?}"
        );
        let composer = rect(&runtime, "composer");
        assert!(
            composer[1] + composer[3] <= drawer[1] + 0.5,
            "the composer rides above it"
        );

        drag(&mut runtime, (grip.0, drawer[1] + 3.0), (0.0, -600.0));
        assert!(
            close(rect(&runtime, "terminal")[3], 520.0),
            "no taller than 520pt"
        );
        let top = rect(&runtime, "terminal")[1];
        drag(&mut runtime, (grip.0, top + 3.0), (0.0, 600.0));
        assert!(
            close(rect(&runtime, "terminal")[3], 140.0),
            "no shorter than 140pt"
        );
    }

    /// Wave 8B's chat surfaces at 1440×900: a prompt's media above its bubble, a task delegated
    /// to a linked environment in the timeline and the details card, and its failure notice.
    pub(super) mod chat_polish {
        use std::sync::Arc;

        use rune::Runtime;
        use t3_client_runtime::view_model::work_log::WorkIcon;
        use t3_client_runtime::view_model::{
            InspectorAgent, MessageImage, RemoteTask, RowStatus, SubagentCard, SubagentState,
            TimelineEntry, ToolCard, ToolKind, ToolState,
        };

        use super::{close, conversation, inspector_model, rect, settle, shell, shows};
        use crate::app::App;

        pub const TITLE: &str = "Wave 8A — Automated Ferrum-Style UI Parity";

        fn image(index: usize) -> MessageImage {
            MessageImage {
                id: format!("att_{index}"),
                name: format!("screen-{index}.png"),
                mime_type: "image/png".into(),
                size_bytes: Some(33_000),
                context_id: None,
            }
        }

        pub fn ask(id: &str, images: usize, now: i64) -> TimelineEntry {
            TimelineEntry::User {
                id: id.into(),
                text: "Match these screens 1:1 with Nightly".into(),
                images: (1..=images).map(image).collect(),
                at: Some(now - 3 * 60_000),
            }
        }

        /// The task delegated to Boat, running on Pi there for `elapsed` milliseconds.
        pub fn delegated(now: i64, elapsed: i64) -> SubagentCard {
            SubagentCard {
                id: "sub-8a".into(),
                title: TITLE.into(),
                driver: "remote".into(),
                state: SubagentState::Running,
                detail: None,
                started_at: Some(now - elapsed),
                completed_at: None,
                child_thread_id: None,
                provider_instance_id: "pi".into(),
                remote: Some(RemoteTask {
                    environment_id: "env-boat".into(),
                    thread_id: "t-8a".into(),
                    label: "Boat".into(),
                }),
            }
        }

        pub fn failed_notice() -> ToolCard {
            ToolCard {
                id: "notice-8a".into(),
                kind: ToolKind::Notification,
                label: format!("Delegated task \"{TITLE}\" failed"),
                icon: WorkIcon::CircleAlert,
                command: None,
                path: None,
                child_thread_id: None,
                output: Vec::new(),
                state: ToolState::Failed,
                additions: None,
                deletions: None,
                exit_code: None,
                diff: None,
            }
        }

        /// The lineage: the task running on Boat, then fourteen previous agents, three failed.
        pub fn agents(now: i64) -> Vec<InspectorAgent> {
            let running = InspectorAgent {
                thread_id: "t-8a".into(),
                environment_id: Some("env-boat".into()),
                title: TITLE.into(),
                status: RowStatus::Working,
                state: Some(SubagentState::Running),
                driver: Some("remote".into()),
                provider_instance_id: Some("pi".into()),
                environment_label: Some("Boat".into()),
                started_at: Some(now - 2 * 60_000 - 5_000),
                completed_at: None,
            };
            let previous = (0..14).map(|index| InspectorAgent {
                thread_id: format!("prev-{index}"),
                title: format!("Wave {index}"),
                status: if index < 3 {
                    RowStatus::Failed
                } else {
                    RowStatus::Idle
                },
                state: Some(if index < 3 {
                    SubagentState::Failed
                } else {
                    SubagentState::Completed
                }),
                driver: Some("codex".into()),
                provider_instance_id: Some("codex".into()),
                started_at: Some(now - 3_600_000),
                completed_at: Some(now - 3_000_000),
                ..InspectorAgent::default()
            });
            std::iter::once(running).chain(previous).collect()
        }

        /// The scene's conversation: the prompt with `images` images and a reply, the task, its
        /// failure notice, and the folded run that answered it.
        pub fn entries(images: usize, now: i64) -> Vec<TimelineEntry> {
            vec![
                ask("ask", images, now),
                TimelineEntry::Assistant {
                    id: "reply".into(),
                    text: "Delegating the parity harness to Boat.".into(),
                    streaming: false,
                    at: Some(now - 170_000),
                    source: None,
                },
                TimelineEntry::Subagent(delegated(now, 169_000)),
                TimelineEntry::Tool(failed_notice()),
                TimelineEntry::WorkedFor {
                    id: "r2".into(),
                    label: "Worked for 1m 58s".into(),
                },
                TimelineEntry::Tool(ToolCard {
                    id: "read-log".into(),
                    kind: ToolKind::Command,
                    label: "Ran cat".into(),
                    icon: WorkIcon::Terminal,
                    state: ToolState::Done,
                    ..failed_notice()
                }),
                TimelineEntry::Assistant {
                    id: "answer".into(),
                    text: "The delegated task failed; its log says the harness timed out.".into(),
                    streaming: false,
                    at: Some(now - 10_000),
                    source: None,
                },
            ]
        }

        pub fn app(images: usize, now: i64) -> App {
            let mut app = App::default();
            let mut model = conversation(0);
            model.entries = Arc::new(entries(images, now));
            app.vm.conversation = Some(model);
            let mut details = inspector_model();
            details.agents = agents(now);
            app.vm.inspector = Some(details);
            app.ui.inspector_open = true;
            app.now_ms = now;
            app
        }

        fn scene(images: usize) -> Runtime<App> {
            let mut runtime = shell(app(images, crate::app::now_ms()), (1440.0, 900.0));
            settle(&mut runtime);
            runtime
        }

        fn text_of(runtime: &Runtime<App>, key: &str) -> String {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key))
                .and_then(|element| element.text)
                .unwrap_or_else(|| panic!("{key} is drawn"))
        }

        fn label_of(runtime: &Runtime<App>, key: &str) -> String {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key))
                .and_then(|element| element.label)
                .unwrap_or_else(|| panic!("{key} is drawn"))
        }

        #[test]
        fn prompt_media_sits_above_and_outside_its_bubble_in_nightlys_collage() {
            for images in 1..=4 {
                let runtime = scene(images);
                let bubble = rect(&runtime, "turn/ask/bubble");
                let media = if images == 1 {
                    rect(&runtime, "turn/ask/image/att_1")
                } else {
                    rect(&runtime, "turn/ask/images")
                };
                assert!(
                    media[1] + media[3] <= bubble[1] - 3.5,
                    "{images}: the media sits above the bubble, 4pt clear: {media:?} {bubble:?}"
                );
                assert!(
                    close(media[0] + media[2], bubble[0] + bubble[2]),
                    "{images}: right-aligned with the bubble: {media:?} {bubble:?}"
                );
                let tiles: Vec<[f32; 4]> = (1..=images)
                    .map(|index| rect(&runtime, &format!("turn/ask/image/att_{index}")))
                    .collect();
                for tile in &tiles {
                    assert!(
                        tile[1] + tile[3] <= bubble[1],
                        "{images}: no image inside the bubble: {tile:?} {bubble:?}"
                    );
                }
                let left = tiles.iter().map(|tile| tile[0]).fold(f32::MAX, f32::min);
                assert!(
                    close(left, media[0]),
                    "{images}: no blank room left of the media: {left} {media:?}"
                );
                if images == 1 {
                    assert!(
                        close(media[3], 192.0),
                        "a lone image is 12rem tall: {media:?}"
                    );
                } else {
                    assert!(close(media[2], 320.0), "the collage is w-80: {media:?}");
                }
                if images == 4 {
                    assert!(
                        close(media[3], 193.0),
                        "two 6rem rows and a hairline: {media:?}"
                    );
                    for (index, tile) in tiles.iter().enumerate() {
                        let cell = |n: usize| f32::from(u8::try_from(n).expect("a few tiles"));
                        let (column, row) = (cell(index % 2), cell(index / 2));
                        assert!(
                            close(tile[2], 159.5) && close(tile[3], 96.0),
                            "2×2 equal tiles: {tile:?}"
                        );
                        assert!(
                            close(tile[0], media[0] + column * 160.5)
                                && close(tile[1], media[1] + row * 97.0),
                            "tile {index} in its cell, a 1pt hairline apart: {tile:?} {media:?}"
                        );
                    }
                }
                let footer = rect(&runtime, "turn/ask/meta");
                assert!(
                    footer[1] >= bubble[1] + bubble[3] && footer[1] - (bubble[1] + bubble[3]) < 6.0,
                    "{images}: the footer sits right under the bubble: {footer:?} {bubble:?}"
                );
                assert!(
                    close(footer[0] + footer[2], bubble[0] + bubble[2] + 4.0)
                        || footer[0] + footer[2] <= bubble[0] + bubble[2] + 0.5,
                    "{images}: the footer ends at the bubble's edge: {footer:?} {bubble:?}"
                );
                let time = text_of(&runtime, "turn/ask/time");
                assert!(
                    time.ends_with(" AM") || time.ends_with(" PM"),
                    "a clock time: {time}"
                );
                for action in ["turn/ask/copy", "turn/ask/link"] {
                    assert!(
                        runtime.presented(action).is_some(),
                        "{action} is in the footer"
                    );
                }
            }
        }

        #[test]
        fn the_lineage_names_the_running_task_s_provider_environment_and_age() {
            let runtime = scene(4);
            assert!(shows(&runtime, "Lineage · 1 running"));
            assert_eq!(label_of(&runtime, "thread-details/agent/t-8a/mark"), "pi");
            assert!(runtime.presented("thread-details/agent/t-8a/dot").is_some());
            assert_eq!(
                text_of(&runtime, "thread-details/agent/t-8a/meta"),
                "on Boat · 2m"
            );
            let row = rect(&runtime, "thread-details/agent/t-8a");
            let meta = rect(&runtime, "thread-details/agent/t-8a/meta");
            assert!(
                meta[0] + meta[2] <= row[0] + row[2] - 9.5,
                "the age ends inside the row's padding: {meta:?} {row:?}"
            );
            assert!(shows(&runtime, "Previous agents"));
            assert!(shows(&runtime, "3 failed"));
            assert!(shows(&runtime, "14"));
        }

        #[test]
        fn the_delegated_task_card_wears_pi_says_where_it_runs_and_opens() {
            let runtime = scene(4);
            assert_eq!(label_of(&runtime, "turn/sub-8a/mark"), "pi");
            assert!(runtime.presented("turn/sub-8a/dot").is_some());
            assert_eq!(text_of(&runtime, "turn/sub-8a/environment"), "on Boat");
            let elapsed = text_of(&runtime, "turn/sub-8a/elapsed");
            assert!(
                elapsed.starts_with("2m ") && elapsed.ends_with('s'),
                "a live `2m 49s`: {elapsed}"
            );
            let chevron = rect(&runtime, "turn/sub-8a/chevron");
            let card = rect(&runtime, "turn/sub-8a");
            assert!(
                close(chevron[0] + chevron[2], card[0] + card[2] - 8.0),
                "the chevron trails the card: {chevron:?} {card:?}"
            );
        }

        /// The scene at 1440×900 in both appearances, the pointer over the prompt so its footer
        /// shows, with real screenshots decoded into the collage: `T3_CHAT_PNG_DIR=... cargo
        /// test -p t3-ui-rune --lib chat_polish_pngs -- --ignored`.
        #[test]
        #[ignore = "renders PNGs for review"]
        fn chat_polish_pngs() {
            let dir = std::path::PathBuf::from(
                std::env::var("T3_CHAT_PNG_DIR").expect("T3_CHAT_PNG_DIR"),
            );
            std::fs::create_dir_all(&dir).expect("the output directory");
            let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
            let shots: Vec<Vec<u8>> = [
                "docs/internals/images/mobile-layers.png",
                "docs/internals/images/mobile-workspace-split.png",
                "assets/nightly/nightly-universal-1024.png",
                "assets/dev/blueprint-universal-1024.png",
            ]
            .iter()
            .map(|path| std::fs::read(repo.join(path)).expect("a screenshot"))
            .collect();
            let source: Arc<crate::favicons::Source> = Arc::new(move |key: &str| {
                let index: usize = key.strip_prefix("att_")?.parse().ok()?;
                shots.get(index.checked_sub(1)?).cloned()
            });
            let cache = Arc::new(crate::favicons::FaviconCache::sized(
                source,
                Arc::new(|| {}),
                crate::favicons::ATTACHMENT_SIDE,
                t3_client_runtime::commands::MAX_IMAGE_BYTES,
            ));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while (1..=4).any(|index| cache.image(&format!("att_{index}")).is_none()) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the screenshots decode"
                );
                std::thread::yield_now();
            }
            let script = dir.join("hover-prompt.json");
            std::fs::write(
                &script,
                r#"[{"t": 0.1, "type": "move", "key": "turn/ask/bubble"}]"#,
            )
            .expect("the script");
            for theme in ["light", "dark"] {
                let png = dir.join(format!("chat-polish-1440x900-{theme}.png"));
                let argv = vec![
                    "--script".to_owned(),
                    script.display().to_string(),
                    "--at".to_owned(),
                    "1.0".to_owned(),
                    "--snap".to_owned(),
                    png.display().to_string(),
                    "--size".to_owned(),
                    "1440x900".to_owned(),
                    "--scale".to_owned(),
                    "1".to_owned(),
                    "--theme".to_owned(),
                    theme.to_owned(),
                ];
                let cache = Arc::clone(&cache);
                crate::app()
                    .init(move || {
                        let mut app = app(4, crate::app::now_ms());
                        app.attachment_images = Some(cache);
                        app
                    })
                    .args(argv)
                    .try_run()
                    .expect("a render");
            }
        }

        #[test]
        fn a_failed_delegated_task_shows_its_notice_above_the_run_it_woke() {
            let runtime = scene(4);
            let words = format!("Delegated task \"{TITLE}\" failed");
            assert!(shows(&runtime, &words), "the notice is in sight");
            let notice = rect(&runtime, "tool/notice-8a");
            let worked = rect(&runtime, "worked/r2/toggle");
            assert!(
                notice[1] + notice[3] <= worked[1],
                "the notice sits above `Worked for 1m 58s`: {notice:?} {worked:?}"
            );
            assert!(
                runtime.presented("tool/read-log").is_none(),
                "the run's own work stays folded"
            );
        }
    }
}

#[cfg(test)]
mod utility_view_tests {
    use std::sync::Arc;

    use rune::{Cursor, Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::{Value, json};
    use t3_client_runtime::StoreHandle;
    use t3_client_runtime::store::ConnectionStatus;
    use t3_client_runtime::utility_rpc::{
        Fetched, IssueDetail, IssueList, IssueSort, IssueStateFilter, PullRequestDetail,
        PullRequestList, PullRequestStateFilter, UsageReport, UtilityRequest, decode_issue_detail,
        decode_issues, decode_pull_request_detail, decode_pull_requests, decode_usage_summary,
        provider_limits,
    };
    use t3_client_runtime::wire::ShellStreamItem;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::issues_panel::{FilterSection, IssueMenu};
    use crate::app::{App, Link, Overlay, Panel, UiCommand};

    /// A utility view as the sidebar opens it: Pull requests and Issues in the workspace's
    /// place, Usage in the route modal Settings opens in.
    #[derive(Debug, Clone, Copy)]
    enum View {
        PullRequests,
        Issues,
        Usage,
    }

    impl View {
        fn open(self, app: &mut App) {
            match self {
                Self::PullRequests => app.open_panel(Panel::PullRequests),
                Self::Issues => app.open_panel(Panel::Issues),
                Self::Usage => app.open_overlay(Overlay::Usage),
            }
        }
    }

    fn now() -> i64 {
        t3_contracts::DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
            .expect("an instant")
            .epoch_millis()
    }

    fn golden(schema: &str, name: &str) -> Value {
        let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
        golden["schemas"][schema]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
            .map(|sample| sample["output"].clone())
            .expect("a golden sample")
    }

    fn thread(id: &str, title: &str, extra: &Value) -> Value {
        let mut thread = golden("OrchestrationV2ThreadShell", "composedA");
        for (key, value) in [
            ("id", json!(id)),
            ("projectId", json!("p1")),
            ("title", json!(title)),
            ("status", json!("idle")),
            (
                "lineage",
                json!({ "parentThreadId": null, "rootThreadId": id }),
            ),
            (
                "modelSelection",
                json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" }),
            ),
            ("worktreePath", Value::Null),
            ("settledOverride", Value::Null),
            ("settledAt", Value::Null),
            ("archivedAt", Value::Null),
            ("deletedAt", Value::Null),
            ("updatedAt", json!("2026-12-08T09:00:00.000Z")),
        ] {
            thread[key] = value;
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            thread[key] = value.clone();
        }
        thread
    }

    fn store() -> StoreHandle {
        let project = |id: &str, title: &str| {
            let mut project = golden("OrchestrationProjectShell", "sample0");
            project["id"] = json!(id);
            project["title"] = json!(title);
            project["workspaceRoot"] = json!(format!("/w/{title}"));
            project
        };
        let linked = thread(
            "t1",
            "Show the subagents badge while Working",
            &json!({
                "status": "running",
                "pullRequests": [{ "host": "github.com", "repository": "pingdotgg/t3code",
                                   "number": 48852, "url": "https://github.com/pingdotgg/t3code/pull/48852",
                                   "source": "created", "linkedAt": "2026-12-07T10:00:00.000Z",
                                   "snapshot": null, "stack": null }],
                "issues": [{ "tracker": "github", "host": "github.com",
                             "scope": "pingdotgg/t3code", "key": "4120", "projectId": "p1",
                             "url": "https://github.com/pingdotgg/t3code/issues/4120",
                             "source": "manual", "linkedAt": "2026-12-07T10:00:00.000Z",
                             "displayKey": "#4120", "title": "Usage view shows stale limits" }]
            }),
        );
        let snapshot = ShellStreamItem::decode(&json!({
            "kind": "snapshot",
            "snapshot": {
                "schemaVersion": 1, "snapshotSequence": 3,
                "threads": [linked, thread("t2", "Native issues list", &json!({}))],
                "archivedThreads": [],
                "projects": [project("p1", "t3code"), project("p2", "docs")],
            }
        }))
        .expect("a snapshot");
        let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
        let mut config = golden["schemas"]["ServerConfig"]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
            .map(|sample| sample["output"].clone())
            .expect("a server config");
        config["providers"] = json!([{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [{ "slug": "claude-opus-5-5", "name": "Claude Opus 5.5" }]
        }]);
        let config = serde_json::from_value(config).expect("a server config");
        let store = StoreHandle::new();
        store.update(|state| {
            state.apply_shell_item(snapshot);
            state.set_config(config);
            state.set_connection(ConnectionStatus::Live);
        });
        store
    }

    fn pull_request(number: u64, title: &str, extra: &Value) -> Value {
        let mut entry = json!({
            "provider": "github", "host": "github.com", "projectId": "p1",
            "projectTitle": "t3code", "repository": "pingdotgg/t3code", "number": number,
            "title": title, "url": format!("https://github.com/pingdotgg/t3code/pull/{number}"),
            "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
            "headBranch": format!("feat/{number}"), "baseBranch": "main", "state": "open",
            "isDraft": false, "mergeability": "mergeable", "additions": 0, "deletions": 0,
            "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": "2026-12-08T08:00:00.000Z",
            "viewerReviewRequested": false, "labels": []
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            entry[key] = value.clone();
        }
        entry
    }

    fn pull_requests() -> PullRequestList {
        decode_pull_requests(&json!({
            "viewers": { "github.com": "t3dotgg" },
            "providers": [{ "host": "github.com", "kind": "github", "searchesOnHost": true,
                            "projectCount": 2, "configured": true, "detail": null }],
            "entries": [
                pull_request(48852, "fix(web,mobile): show running subagents badge while thread is Working", &json!({
                    "state": "merged", "additions": 120, "deletions": 14,
                    "reviewDecision": "approved", "checksState": "passing",
                    "labels": [{ "name": "web", "color": "1d76db" }, { "name": "mobile", "color": "0e8a16" }]
                })),
                pull_request(49701, "feat(rust): a native pull requests view that matches the web list one to one, row for row", &json!({
                    "isDraft": true, "viewerReviewRequested": true, "checksState": "pending",
                    "reviewDecision": "review-required", "updatedAt": "2026-12-08T09:45:00.000Z",
                    "labels": [{ "name": "rust", "color": "dea584" }, { "name": "ui", "color": null },
                               { "name": "parity", "color": "5319e7" }, { "name": "wave-3", "color": "fbca04" }]
                })),
                pull_request(49644, "fix(server): a scheduled task whose project is gone says so", &json!({
                    "author": { "login": "t3dotgg", "name": "Theo", "avatarUrl": null },
                    "checksState": "failing", "reviewDecision": "changes-requested",
                    "mergeability": "conflicting", "additions": 42, "deletions": 9,
                    "labels": [{ "name": "bug", "color": "d73a4a" }]
                })),
                pull_request(12, "docs: usage limits", &json!({
                    "projectId": "p2", "projectTitle": "docs", "repository": "pingdotgg/docs",
                    "state": "closed", "author": null, "updatedAt": "2026-11-20T10:00:00.000Z"
                })),
            ],
            "errors": [],
            "truncated": false,
            "nextCursors": {}
        }))
        .expect("pull requests")
    }

    fn issue(key: &str, title: &str, extra: &Value) -> Value {
        let mut entry = json!({
            "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code", "key": key,
            "displayKey": format!("#{key}"), "title": title,
            "url": format!("https://github.com/pingdotgg/t3code/issues/{key}"),
            "author": { "login": "octocat", "name": null, "avatarUrl": null },
            "state": { "category": "open", "name": "Open" },
            "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": "2026-12-08T07:00:00.000Z",
            "closedAt": null, "assignees": [], "labels": [], "commentCount": 0,
            "projectId": "p1", "projectTitle": "t3code"
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            entry[key] = value.clone();
        }
        entry
    }

    fn issues() -> IssueList {
        decode_issues(&json!({
            "viewers": {},
            "trackers": [
                { "tracker": "github", "host": "github.com", "projectCount": 2,
                  "capabilities": null, "configured": true, "detail": null },
                { "tracker": "gitlab", "host": "gitlab.example.com", "projectCount": 1,
                  "capabilities": null, "configured": false, "detail": "glab is not installed" }
            ],
            "entries": [
                issue("4120", "Usage view shows stale limits after a refresh", &json!({
                    "assignees": [{ "login": "juliusmarminge", "name": null, "avatarUrl": null },
                                  { "login": "t3dotgg", "name": null, "avatarUrl": null }],
                    "labels": [{ "name": "bug", "color": "d73a4a" }, { "name": "usage", "color": "c5def5" }],
                    "commentCount": 4
                })),
                issue("4133", "Start a thread straight from an issue, with its context already in the composer", &json!({
                    "labels": [{ "name": "enhancement", "color": "a2eeef" }], "commentCount": 12,
                    "updatedAt": "2026-12-08T09:30:00.000Z"
                })),
                issue("3999", "Dark mode for the terminal", &json!({
                    "state": { "category": "closed", "name": "Closed as not planned", "closeReason": "not_planned" },
                    "updatedAt": "2026-12-06T07:00:00.000Z"
                })),
                issue("ENG-88", "Ship the native issues list", &json!({
                    "tracker": "linear", "host": "linear.app", "scope": "ENG", "displayKey": "ENG-88",
                    "url": "https://linear.app/t3/issue/ENG-88",
                    "state": { "category": "closed", "name": "Done", "closeReason": "completed" },
                    "updatedAt": "2026-12-05T07:00:00.000Z"
                })),
            ],
            "errors": [],
            "nextCursors": {}
        }))
        .expect("issues")
    }

    fn issue_detail() -> IssueDetail {
        let mut detail = issue(
            "4133",
            "Start a thread straight from an issue, with its context already in the composer",
            &json!({
                "labels": [{ "name": "enhancement", "color": "a2eeef" }], "commentCount": 2,
                "assignees": [{ "login": "t3dotgg", "name": null, "avatarUrl": null }],
                "updatedAt": "2026-12-08T09:30:00.000Z"
            }),
        );
        for (key, value) in json!({
            "writable": true,
            "capabilities": { "comment": true },
            "viewerPermissions": { "setState": true, "comment": true, "edit": true,
                                   "labels": true, "assignees": true },
            "states": [], "viewer": "t3dotgg", "events": [], "linkedPullRequests": [],
            "body": "## Why\n\nPicking an issue should open a thread **ready to work**:\n\n\
                     - the title and link in the draft\n- the project's checkout\n\n\
                     ```bash\nvp run dev --share\n```",
            "comments": [
                { "id": "c1", "author": { "login": "juliusmarminge" },
                  "body": "The draft could carry the labels too.",
                  "createdAt": "2026-12-07T12:00:00.000Z", "url": null },
                { "id": "c2", "author": { "login": "octocat" }, "body": "+1, `Start thread` it is.",
                  "createdAt": "2026-12-08T08:00:00.000Z", "url": null }
            ],
            "commentsCursor": null
        })
        .as_object()
        .into_iter()
        .flatten()
        {
            detail[key] = value.clone();
        }
        decode_issue_detail(&detail).expect("an issue detail")
    }

    fn pull_request_detail() -> PullRequestDetail {
        let detail = decode_pull_request_detail(&json!({
            "provider": "github",
            "capabilities": { "comment": true },
            "viewerPermissions": { "comment": true },
            "projectId": "p1", "projectTitle": "t3code", "workspaceRoot": "/w/t3code",
            "repository": "pingdotgg/t3code", "number": 49701,
            "title": "feat(rust): a native pull requests view that matches the web list one to one, row for row",
            "body": "## Summary\n\nClicking a row opens the pull request **beside the list**:\n\n\
                     - the branch and diff stat\n- the description and comments\n\n\
                     ```bash\ncargo test -p t3-ui-rune\n```",
            "url": "https://github.com/pingdotgg/t3code/pull/49701",
            "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
            "state": "open", "isDraft": true, "mergeability": "mergeable",
            "additions": 1204, "deletions": 87, "changedFiles": 14,
            "headBranch": "feat/rust-prs", "baseBranch": "main",
            "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:45:00.000Z",
            "mergedAt": null, "closedAt": null,
            "reviewers": [{ "login": "t3dotgg", "name": "Theo", "avatarUrl": null }],
            "labels": [{ "name": "rust", "color": "dea584" }, { "name": "parity", "color": "5319e7" }],
            "checks": [{ "name": "check", "status": "pending", "description": null, "url": null }],
            "mergeCapabilities": {}
        }))
        .expect("a pull request detail");
        detail.with_activity(Some(&json!({
            "comments": [
                { "id": "pc1", "kind": "issue-comment", "author": { "login": "t3dotgg" },
                  "body": "The split view reads great.", "createdAt": "2026-12-07T12:00:00.000Z",
                  "url": null, "path": null, "reviewState": null },
                { "id": "pc2", "kind": "review", "author": { "login": "octocat" },
                  "body": "Approving once `cargo test` is green.",
                  "createdAt": "2026-12-08T08:00:00.000Z", "url": null, "path": null,
                  "reviewState": "APPROVED" }
            ],
            "commentCount": 2, "commentsTruncated": false, "reviewThreads": []
        })))
    }

    fn usage() -> UsageReport {
        let providers = json!([
            { "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
              "enabled": true, "installed": true, "status": "ready",
              "usageLimits": { "checkedAt": "2026-12-08T09:58:00.000Z", "windows": [
                  { "id": "session", "kind": "session", "label": "5h limit", "usedPercent": 63.4,
                    "resetsAt": "2026-12-08T12:05:00.000Z" },
                  { "id": "weekly", "kind": "weekly", "label": "Weekly", "usedPercent": 92,
                    "resetsAt": "2026-12-11T10:00:00.000Z" } ] } },
            { "instanceId": "codex", "driver": "codex", "displayName": "Codex", "enabled": true,
              "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [
                  { "id": "primary", "kind": "session", "label": "5h limit", "usedPercent": 80,
                    "resetsAt": "2026-12-08T11:00:00.000Z" } ] } },
            { "instanceId": "cursor", "driver": "cursor", "enabled": true,
              "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z", "windows": [],
                               "needsUsageAccess": true } }
        ]);
        let totals = decode_usage_summary(&json!({
            "buckets": [
                { "day": "2026-12-07", "provider": "claude", "model": "claude-opus-5-5",
                  "totals": { "uncachedInputTokens": 1_200_000, "cachedInputTokens": 18_400_000,
                              "cacheCreationTokens": 300_000, "outputTokens": 640_000,
                              "reasoningTokens": 0 },
                  "costUsd": 48.25, "cacheSavingsUsd": 31.1, "costSource": "modelPriced",
                  "records": 10, "unpricedRecords": 0, "sessions": 2 },
                { "day": "2026-12-08", "provider": "codex", "model": "gpt-6",
                  "totals": { "uncachedInputTokens": 2_100_000, "cachedInputTokens": 1_000_000,
                              "cacheCreationTokens": 0, "outputTokens": 210_000,
                              "reasoningTokens": 0 },
                  "costUsd": 6.4, "cacheSavingsUsd": 0.8, "costSource": "providerReported",
                  "records": 4, "unpricedRecords": 0, "sessions": 1 }
            ],
            "sources": [
                { "fingerprint": { "provider": "claude" }, "status": "ok", "distinctSessions": 7 },
                { "fingerprint": { "provider": "codex" }, "status": "ok", "distinctSessions": 2 }
            ]
        }))
        .expect("usage");
        UsageReport {
            limits: provider_limits(providers.as_array().map(Vec::as_slice).unwrap_or_default()),
            totals: Fetched::Ready(totals),
            window: t3_client_runtime::utility_rpc::UsageWindow::new(30, now()),
        }
    }

    /// Answers every read the views asked for, as the bridge would; how many there were.
    fn answer(received: &mut UnboundedReceiver<UiCommand>) -> Vec<UtilityRequest> {
        let mut answered = Vec::new();
        while let Ok(command) = received.try_recv() {
            let UiCommand::Utility(request) = command else {
                continue;
            };
            match &request {
                UtilityRequest::PullRequests { ticket, .. } => {
                    ticket.answer(Fetched::Ready(pull_requests()));
                }
                UtilityRequest::Issues { ticket, .. } => ticket.answer(Fetched::Ready(issues())),
                UtilityRequest::IssueDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(issue_detail()));
                }
                UtilityRequest::PullRequestDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(pull_request_detail()));
                }
                UtilityRequest::IssueComment { ticket, .. }
                | UtilityRequest::PullRequestComment { ticket, .. }
                | UtilityRequest::IssueSetState { ticket, .. } => {
                    ticket.answer(Fetched::Ready(()));
                }
                UtilityRequest::Usage { ticket, .. } => ticket.answer(Fetched::Ready(usage())),
                UtilityRequest::PeerLinks { ticket } => ticket.answer(Fetched::Ready(
                    t3_client_runtime::peer_links::PeerLinkList::default(),
                )),
                UtilityRequest::PeerUnlink { ticket, .. } => ticket.answer(Fetched::Ready(())),
                UtilityRequest::ProjectEntries { .. }
                | UtilityRequest::SearchProjectFiles { .. }
                | UtilityRequest::ReadProjectFile { .. } => {}
            }
            answered.push(request);
        }
        answered
    }

    fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn open(
        view: View,
        size: (f32, f32),
        dark: bool,
    ) -> (Runtime<App>, UnboundedReceiver<UiCommand>) {
        let (commands, received) = tokio::sync::mpsc::unbounded_channel();
        let link = Link {
            commands,
            waker: Arc::default(),
            favicons: None,
            attachment_images: None,
        };
        let store = store();
        let mut runtime = crate::app()
            .init(move || App::new(store, Some(link), now()))
            .headless_runtime(size, Env::new(dark, 2.0));
        runtime.frame(0.0);
        runtime.update(move |app, tx| {
            view.open(app);
            tx.animated();
        });
        settle(&mut runtime);
        (runtime, received)
    }

    fn center(runtime: &Runtime<App>, key: &str) -> (f32, f32) {
        let rect = runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0;
        (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)
    }

    fn hover(runtime: &mut Runtime<App>, key: &str) -> Cursor {
        let (x, y) = center(runtime, key);
        runtime.pointer_move(x, y);
        runtime.frame(0.016);
        runtime.cursor()
    }

    fn read<T>(runtime: &mut Runtime<App>, look: impl FnOnce(&App) -> T) -> T {
        let mut seen = None;
        runtime.update(|app, _| seen = Some(look(app)));
        seen.expect("read")
    }

    /// The audit's problems inside the views (`prs`, `issues`, `usage` keys and their text): the
    /// whole window for a view in the workspace's place, the modal's layer for Usage.
    fn problems(runtime: &Runtime<App>, size: (f32, f32)) -> Vec<String> {
        let layer = runtime
            .presented("usage/modal/layer")
            .is_some()
            .then_some("usage/modal/layer");
        let owned = ["prs", "issues", "usage"];
        let (_, problems) = crate::audit::audit_within(runtime, size, &owned, layer);
        problems
    }

    const VIEWS: [(View, &str); 3] = [
        (View::PullRequests, "prs/row/pingdotgg/t3code/49701"),
        (View::Issues, "issues/row/github/pingdotgg/t3code/4133"),
        (View::Usage, "usage/limits/claudeAgent"),
    ];

    #[test]
    fn the_views_lay_out_cleanly_light_and_dark_at_both_sizes() {
        for (panel, landmark) in VIEWS {
            for size in [(1440.0, 900.0), (900.0, 640.0)] {
                for dark in [false, true] {
                    let (mut runtime, mut received) = open(panel, size, dark);
                    let loading = problems(&runtime, size);
                    assert!(
                        loading.is_empty(),
                        "{panel:?} loading {size:?} dark={dark}: {loading:#?}"
                    );
                    assert_eq!(
                        answer(&mut received).len(),
                        1,
                        "{panel:?} reads once as it opens"
                    );
                    settle(&mut runtime);
                    assert!(
                        runtime.presented(landmark).is_some(),
                        "{panel:?}: {landmark}"
                    );
                    let found = problems(&runtime, size);
                    assert!(
                        found.is_empty(),
                        "{panel:?} {size:?} dark={dark}: {found:#?}"
                    );
                }
            }
        }
    }

    #[test]
    fn pull_request_rows_group_and_jump_to_their_thread() {
        let (mut runtime, mut received) = open(View::PullRequests, (1440.0, 900.0), true);
        answer(&mut received);
        settle(&mut runtime);
        for key in ["prs/group/review", "prs/group/authored", "prs/group/others"] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert!(
            runtime
                .presented("prs/row/pingdotgg/t3code/49701/labels")
                .is_some()
                && runtime
                    .presented("prs/row/pingdotgg/t3code/48852/checks")
                    .is_some()
                && runtime
                    .presented("prs/row/pingdotgg/t3code/49644/conflict")
                    .is_some(),
            "labels, checks and the conflict mark show"
        );
        for key in [
            "prs/row/pingdotgg/t3code/49701/open",
            "prs/row/pingdotgg/t3code/48852/thread",
            "prs/row/pingdotgg/t3code/48852/git",
            "prs/state/merged",
            "prs/refresh",
        ] {
            assert_eq!(hover(&mut runtime, key), Cursor::Pointer, "{key}");
        }
        runtime.click("prs/state/merged");
        settle(&mut runtime);
        let asked = answer(&mut received);
        assert!(
            matches!(
                asked.as_slice(),
                [UtilityRequest::PullRequests {
                    state: PullRequestStateFilter::Merged,
                    ..
                }]
            ),
            "{asked:?}"
        );
        settle(&mut runtime);
        runtime.click("prs/row/pingdotgg/t3code/48852/thread");
        settle(&mut runtime);
        let (panel, thread) = read(&mut runtime, |app| {
            (app.panel, app.ui.selected_thread.clone())
        });
        assert_eq!((panel, thread.as_deref()), (None, Some("t1")));
    }

    #[test]
    fn issues_group_by_tracker_and_start_a_thread_with_a_draft() {
        let (mut runtime, mut received) = open(View::Issues, (1440.0, 900.0), false);
        answer(&mut received);
        settle(&mut runtime);
        assert!(
            runtime.presented("issues/group/1").is_some(),
            "the unconfigured GitLab"
        );
        assert!(runtime.presented("issues/row/linear/ENG/ENG-88").is_some());
        assert!(
            runtime
                .presented("issues/row/github/pingdotgg/t3code/4120/thread")
                .is_some(),
            "a linked issue opens its thread"
        );
        for key in [
            "issues/row/github/pingdotgg/t3code/4133/start",
            "issues/sort",
            "issues/filters",
        ] {
            assert_eq!(hover(&mut runtime, key), Cursor::Pointer, "{key}");
        }
        runtime.click("issues/row/github/pingdotgg/t3code/4133/start");
        settle(&mut runtime);
        let (panel, draft) = read(&mut runtime, |app| (app.panel, app.draft.text.clone()));
        assert_eq!(panel, None);
        assert_eq!(
            draft,
            "Work on #4133: Start a thread straight from an issue, with its context already in the composer\n\nhttps://github.com/pingdotgg/t3code/issues/4133"
        );
        let created = std::iter::from_fn(|| received.try_recv().ok()).any(|command| {
            matches!(command, UiCommand::CreateThread { ref project_id, .. } if project_id == "p1")
        });
        assert!(created, "a thread starts in the issue's project");
    }

    #[test]
    fn an_issue_row_opens_its_detail_beside_the_list_and_takes_a_comment() {
        const ROW: &str = "issues/row/github/pingdotgg/t3code/4133";
        for size in [(1440.0, 900.0), (900.0, 640.0)] {
            for dark in [false, true] {
                let (mut runtime, mut received) = open(View::Issues, size, dark);
                answer(&mut received);
                settle(&mut runtime);
                runtime.click(&format!("{ROW}/open"));
                settle(&mut runtime);
                assert!(
                    runtime.take_url_requests().is_empty(),
                    "a row opens the issue here, not on its tracker"
                );
                let asked = answer(&mut received);
                assert!(
                    matches!(
                        asked.as_slice(),
                        [UtilityRequest::IssueDetail { issue, refresh: false, .. }]
                            if issue.key == "4133" && issue.project_id == "p1"
                    ),
                    "{asked:?}"
                );
                settle(&mut runtime);
                for key in [
                    "issues/list",
                    "issues/detail/strip",
                    "issues/detail/state",
                    "issues/detail/description",
                    "issues/detail/comment/c2",
                    "issues/detail/composer/card",
                ] {
                    assert!(runtime.presented(key).is_some(), "{key} {size:?}");
                }
                let found = problems(&runtime, size);
                assert!(found.is_empty(), "{size:?} dark={dark}: {found:#?}");
            }
        }
        let (mut runtime, mut received) = open(View::Issues, (1440.0, 900.0), false);
        answer(&mut received);
        settle(&mut runtime);
        runtime.click(&format!("{ROW}/open"));
        settle(&mut runtime);
        answer(&mut received);
        settle(&mut runtime);
        runtime.click("issues/detail/link");
        runtime.frame(0.016);
        assert_eq!(
            runtime.take_url_requests(),
            ["https://github.com/pingdotgg/t3code/issues/4133"],
            "only the issue's own link leaves for the tracker"
        );
        runtime.update(|app, _| app.issues.comment = rune::TextEdit::new("  On it.  "));
        settle(&mut runtime);
        runtime.click("issues/detail/composer/send");
        settle(&mut runtime);
        let sent: Vec<UtilityRequest> = std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Utility(request) => Some(request),
                _ => None,
            })
            .collect();
        let [UtilityRequest::IssueComment { body, ticket, .. }] = sent.as_slice() else {
            panic!("one comment posts: {sent:?}");
        };
        assert_eq!(body, "On it.");
        ticket.answer(Fetched::Ready(()));
        settle(&mut runtime);
        let reread = answer(&mut received);
        assert!(
            matches!(
                reread.as_slice(),
                [UtilityRequest::IssueDetail { refresh: true, .. }]
            ),
            "the issue is read again so the comment shows: {reread:?}"
        );
        assert!(read(&mut runtime, |app| app.issues.comment.text.is_empty()));
        runtime.click("issues/close-detail");
        settle(&mut runtime);
        assert!(runtime.presented("issues/detail").is_none());
        assert!(runtime.presented(ROW).is_some(), "the full list is back");
    }

    fn usage_reads(received: &mut UnboundedReceiver<UiCommand>) -> Vec<(u16, bool)> {
        std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Utility(UtilityRequest::Usage { days, refresh, .. }) => {
                    Some((days, refresh))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn usage_cost_and_tokens_chart_each_provider_and_break_down_by_model_and_day() {
        for (size, dark) in [
            ((1440.0, 900.0), false),
            ((1440.0, 900.0), true),
            ((900.0, 640.0), true),
        ] {
            let (mut runtime, mut received) = open(View::Usage, size, dark);
            answer(&mut received);
            settle(&mut runtime);
            runtime.key(KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods::default(),
            });
            settle(&mut runtime);
            for key in [
                "usage/trend/title",
                "usage/chart/plot",
                "usage/chart/axis",
                "usage/chart/x-axis",
                "usage/breakdown/toggle/model",
                "usage/breakdown/model/0/name",
                "usage/breakdown/model/1/name",
                "usage/cost-types",
            ] {
                assert!(runtime.presented(key).is_some(), "{key} at {size:?}");
            }
            let chart = runtime.presented("usage/trend").expect("the chart").0;
            let overview = runtime.presented("usage/overview").expect("the overview").0;
            assert!(
                (chart[0] + chart[2] - (overview[0] + overview[2])).abs() < 1.0,
                "the chart fills the overview's right side: {chart:?} {overview:?}"
            );
            if size.0 >= 1024.0 {
                let summary = runtime.presented("usage/summary").expect("summary").0;
                assert!(
                    (summary[1] - chart[1]).abs() < 1.0 && summary[2] <= 288.5,
                    "the figure and the chart sit side by side: {summary:?} {chart:?}"
                );
            }
            let found = problems(&runtime, size);
            assert!(found.is_empty(), "cost {size:?} dark={dark}: {found:#?}");
            let plot = runtime.presented("usage/chart/plot").expect("plot").0;
            runtime.pointer_move(plot[0] + plot[2] - 4.0, plot[1] + plot[3] / 2.0);
            settle(&mut runtime);
            assert_eq!(
                read(&mut runtime, |app| app.usage.hover.map(|hover| hover.index)),
                Some(29),
                "the pointer at the right edge hovers the last of 30 days"
            );
            let tooltip = runtime.presented("usage/chart/tooltip").expect("tooltip").0;
            assert!(
                tooltip[0] >= plot[0] - 0.5 && tooltip[0] + tooltip[2] <= plot[0] + plot[2] + 0.5,
                "the tooltip flips to stay in the plot: {tooltip:?} {plot:?}"
            );
            for key in ["usage/chart/tooltip/claude", "usage/chart/tooltip/total"] {
                assert!(runtime.presented(key).is_some(), "{key}");
            }
            runtime.pointer_move(plot[0] - 40.0, plot[1] - 40.0);
            settle(&mut runtime);
            assert!(runtime.presented("usage/chart/tooltip").is_none());

            runtime.key(KeyEvent {
                key: Key::Text("t".into()),
                mods: Mods::default(),
            });
            settle(&mut runtime);
            assert!(runtime.presented("usage/token-types").is_some());
            let titles: Vec<String> = runtime
                .elements()
                .into_iter()
                .filter(|element| {
                    element.key.as_deref().is_some_and(|key| {
                        key.starts_with("usage/breakdown/model/") && key.ends_with("/name")
                    })
                })
                .filter_map(|element| element.text)
                .collect();
            assert_eq!(
                titles,
                ["claude-opus-5-5", "gpt-6"],
                "tokens rank the models by tokens"
            );
            let found = problems(&runtime, size);
            assert!(found.is_empty(), "tokens {size:?} dark={dark}: {found:#?}");
            runtime.update(|_, tx| tx.scroll_into_view("usage/breakdown/toggle/time"));
            settle(&mut runtime);
            runtime.click("usage/breakdown/toggle/time");
            settle(&mut runtime);
            assert!(runtime.presented("usage/breakdown/period/0").is_some());
            assert!(runtime.presented("usage/breakdown/period/1").is_some());
            assert!(
                usage_reads(&mut received).is_empty(),
                "the breakdown and the hover read nothing"
            );
        }
    }

    #[test]
    fn usage_switches_metric_and_period_by_tab_and_shortcut_and_closes_on_escape() {
        let (mut runtime, mut received) = open(View::Usage, (1440.0, 900.0), true);
        answer(&mut received);
        settle(&mut runtime);
        assert_eq!(
            runtime.presented("usage/modal").expect("the route modal").0,
            [80.0, 40.0, 1280.0, 820.0],
            "Settings' AppRouteModal: min(1280, w - 80) x min(960, h - 80), centred"
        );
        for key in [
            "usage/metric/limits",
            "usage/limits/claudeAgent/window/1/bar",
            "usage/limits/claudeAgent/window/0/left",
            "usage/limits/cursor/note",
        ] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert!(
            runtime.presented("usage/period").is_none(),
            "limits are always current, so they have no period"
        );
        let press = |runtime: &mut Runtime<App>, key: Key, mods: Mods| {
            runtime.key(KeyEvent { key, mods });
            settle(runtime);
        };
        press(&mut runtime, Key::Text("c".into()), Mods::default());
        assert_eq!(
            read(&mut runtime, |app| app.usage.metric),
            super::super::usage_modal::UsageMetric::Cost
        );
        for key in [
            "usage/headline/value",
            "usage/providers/0/value",
            "usage/totals/savings/value",
            "usage/period/30",
        ] {
            assert!(runtime.presented(key).is_some(), "{key}");
        }
        assert!(
            usage_reads(&mut received).is_empty(),
            "a metric reads nothing"
        );
        let chord = Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        };
        press(&mut runtime, Key::Command('2'), chord);
        assert_eq!(read(&mut runtime, |app| app.usage.days), 7);
        let asked = answer(&mut received);
        assert!(
            matches!(
                asked.as_slice(),
                [UtilityRequest::Usage {
                    days: 7,
                    refresh: false,
                    ..
                }]
            ),
            "⌘⇧2 reads 7 days: {asked:?}"
        );
        settle(&mut runtime);
        press(&mut runtime, Key::Text("t".into()), Mods::default());
        assert!(runtime.presented("usage/token-types").is_some());
        for key in ["usage/period/30", "usage/refresh", "usage/metric/cost"] {
            assert_eq!(hover(&mut runtime, key), Cursor::Pointer, "{key}");
        }
        runtime.click("usage/period/30");
        settle(&mut runtime);
        runtime.click("usage/refresh");
        settle(&mut runtime);
        assert_eq!(
            usage_reads(&mut received),
            [(30, false)],
            "a refresh waits for the period's read"
        );
        press(&mut runtime, Key::Text("l".into()), Mods::default());
        assert!(runtime.presented("usage/limits/claudeAgent").is_some());
        press(&mut runtime, Key::Command('1'), chord);
        assert_eq!(
            read(&mut runtime, |app| app.usage.days),
            30,
            "no period while limits show"
        );
        runtime.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut runtime);
        assert_eq!(read(&mut runtime, |app| app.overlay), Overlay::None);
        press(&mut runtime, Key::Text("c".into()), Mods::default());
        assert_eq!(
            read(&mut runtime, |app| app.usage.metric),
            super::super::usage_modal::UsageMetric::Limits,
            "closed, the keys type again"
        );
    }

    const PR_ROW: &str = "prs/row/pingdotgg/t3code/49701";

    #[test]
    fn a_pull_request_row_opens_its_detail_beside_the_list_never_on_the_host() {
        const ROW: &str = PR_ROW;
        for size in [(1440.0, 900.0), (900.0, 640.0)] {
            for dark in [false, true] {
                let (mut runtime, mut received) = open(View::PullRequests, size, dark);
                answer(&mut received);
                settle(&mut runtime);
                runtime.click(&format!("{ROW}/open"));
                settle(&mut runtime);
                assert!(
                    runtime.take_url_requests().is_empty(),
                    "a row opens the pull request here, never on its host"
                );
                let asked = answer(&mut received);
                assert!(
                    matches!(
                        asked.as_slice(),
                        [UtilityRequest::PullRequestDetail { pull_request, refresh: false, .. }]
                            if pull_request.number == 49701 && pull_request.project_id == "p1"
                    ),
                    "{asked:?}"
                );
                settle(&mut runtime);
                for key in [
                    "prs/list",
                    "prs/list/count",
                    "prs/close-detail",
                    "prs/sort",
                    "prs/detail/strip",
                    "prs/detail/link",
                    "prs/detail/state",
                    "prs/detail/start",
                    "prs/detail/branches",
                    "prs/detail/files",
                    "prs/detail/reviewers",
                    "prs/detail/labels",
                    "prs/detail/description",
                    "prs/detail/comment/pc2",
                    "prs/detail/composer/card",
                ] {
                    assert!(runtime.presented(key).is_some(), "{key} {size:?}");
                }
                let found = problems(&runtime, size);
                assert!(found.is_empty(), "{size:?} dark={dark}: {found:#?}");
            }
        }
    }

    #[test]
    fn an_open_pull_request_takes_a_comment_folds_and_sorts_its_list() {
        const ROW: &str = PR_ROW;
        let (mut runtime, mut received) = open(View::PullRequests, (1440.0, 900.0), false);
        answer(&mut received);
        settle(&mut runtime);
        runtime.click(&format!("{ROW}/open"));
        settle(&mut runtime);
        answer(&mut received);
        settle(&mut runtime);
        assert_eq!(
            label_of(&runtime, "prs/detail/state").as_deref(),
            Some("State: Draft")
        );
        runtime.click("prs/detail/link");
        runtime.frame(0.016);
        assert_eq!(
            runtime.take_url_requests(),
            ["https://github.com/pingdotgg/t3code/pull/49701"],
            "only the pull request's own link leaves for the host"
        );
        runtime.update(|app, _| app.pull_requests.comment = rune::TextEdit::new("  Ship it.  "));
        settle(&mut runtime);
        runtime.click("prs/detail/composer/send");
        settle(&mut runtime);
        let sent: Vec<UtilityRequest> = std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Utility(request) => Some(request),
                _ => None,
            })
            .collect();
        let [UtilityRequest::PullRequestComment { body, ticket, .. }] = sent.as_slice() else {
            panic!("one comment posts: {sent:?}");
        };
        assert_eq!(body, "Ship it.");
        ticket.answer(Fetched::Ready(()));
        settle(&mut runtime);
        let reread = answer(&mut received);
        assert!(
            matches!(
                reread.as_slice(),
                [UtilityRequest::PullRequestDetail { refresh: true, .. }]
            ),
            "the pull request is read again so the comment shows: {reread:?}"
        );
        assert!(read(&mut runtime, |app| app
            .pull_requests
            .comment
            .text
            .is_empty()));
        runtime.click("prs/detail/comments/toggle");
        settle(&mut runtime);
        assert!(
            runtime.presented("prs/detail/comment/pc2").is_none(),
            "folded"
        );
        runtime.click("prs/sort");
        settle(&mut runtime);
        runtime.click("prs/sort/largest");
        settle(&mut runtime);
        assert_eq!(
            read(&mut runtime, |app| app.pull_requests.sort),
            super::pull_requests_panel::PullRequestSort::Largest
        );
        assert!(
            runtime.presented("prs/sort/menu").is_some(),
            "a radio item keeps its menu open"
        );
        runtime.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut runtime);
        assert!(runtime.presented("prs/sort/menu").is_none());
        runtime.click("prs/close-detail");
        settle(&mut runtime);
        assert!(runtime.presented("prs/detail").is_none());
        assert!(runtime.presented(ROW).is_some(), "the full list is back");
    }

    fn label_of(runtime: &Runtime<App>, key: &str) -> Option<String> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.label)
    }

    #[test]
    fn issues_sort_newest_and_filter_by_state_and_project() {
        let (mut runtime, mut received) = open(View::Issues, (1440.0, 900.0), true);
        answer(&mut received);
        settle(&mut runtime);
        let keys = |runtime: &mut Runtime<App>| {
            read(runtime, |app| {
                app.issues
                    .visible()
                    .iter()
                    .map(|entry| entry.display_key.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(keys(&mut runtime), ["#4133", "#4120", "#3999", "ENG-88"]);
        runtime.click("issues/sort");
        settle(&mut runtime);
        runtime.click("issues/sort/created");
        settle(&mut runtime);
        let asked = answer(&mut received);
        assert!(
            matches!(
                asked.as_slice(),
                [UtilityRequest::Issues {
                    sort: IssueSort::Created,
                    ..
                }]
            ),
            "Newest is read from the trackers: {asked:?}"
        );
        settle(&mut runtime);
        runtime.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut runtime);
        runtime.click("issues/filters");
        settle(&mut runtime);
        assert!(runtime.presented("issues/filters/count").is_none());
        runtime.click("issues/filters/projects");
        settle(&mut runtime);
        runtime.click("issues/filters/projects/p1");
        settle(&mut runtime);
        let asked = answer(&mut received);
        assert!(
            matches!(
                asked.as_slice(),
                [UtilityRequest::Issues { hidden_projects, .. }] if hidden_projects == &["p1"]
            ),
            "{asked:?}"
        );
        settle(&mut runtime);
        assert!(
            keys(&mut runtime).is_empty(),
            "every listed issue is p1's, so hiding it narrows the list to none"
        );
        assert!(
            runtime.presented("issues/filters/count").is_some(),
            "one filter on"
        );
        runtime.click("issues/filters/projects/all");
        settle(&mut runtime);
        answer(&mut received);
        runtime.click("issues/filters/state");
        settle(&mut runtime);
        runtime.click("issues/filters/state/closed");
        settle(&mut runtime);
        let asked = answer(&mut received);
        assert!(
            matches!(
                asked.as_slice(),
                [UtilityRequest::Issues {
                    state: IssueStateFilter::Closed,
                    ..
                }]
            ),
            "{asked:?}"
        );
        settle(&mut runtime);
        runtime.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut runtime);
        assert!(
            runtime.presented("issues/filters/menu").is_none(),
            "Escape closes the menu"
        );
        assert_eq!(
            read(&mut runtime, |app| app.panel),
            Some(Panel::Issues),
            "and leaves the page open"
        );
    }

    #[test]
    fn the_open_issues_state_pill_moves_it_through_the_state_menu() {
        let (mut runtime, mut received) = open(View::Issues, (1440.0, 900.0), true);
        answer(&mut received);
        settle(&mut runtime);
        runtime.click("issues/row/github/pingdotgg/t3code/4133/open");
        settle(&mut runtime);
        while let Ok(command) = received.try_recv() {
            if let UiCommand::Utility(UtilityRequest::IssueDetail { ticket, .. }) = command {
                let mut detail = issue_detail();
                detail.states = serde_json::from_value(json!([
                    { "category": "open", "name": "Open" },
                    { "category": "closed", "name": "Closed", "closeReason": "completed" },
                    { "category": "closed", "name": "Closed as not planned",
                      "closeReason": "not_planned" }
                ]))
                .expect("states");
                ticket.answer(Fetched::Ready(detail));
            }
        }
        settle(&mut runtime);
        assert_eq!(
            label_of(&runtime, "issues/detail/state").as_deref(),
            Some("Issue state, Open"),
            "the pill opens the state menu"
        );
        runtime.click("issues/detail/state");
        settle(&mut runtime);
        assert!(
            runtime.presented("issues/detail/state/Open").is_none(),
            "its own state is not offered"
        );
        runtime.click("issues/detail/state/Closed as not planned");
        settle(&mut runtime);
        let sent: Vec<UtilityRequest> = std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Utility(request) => Some(request),
                _ => None,
            })
            .collect();
        let [
            UtilityRequest::IssueSetState {
                issue,
                state,
                ticket,
            },
        ] = sent.as_slice()
        else {
            panic!("one state change: {sent:?}");
        };
        assert_eq!(
            (issue.key.as_str(), state.as_str()),
            ("4133", "Closed as not planned")
        );
        assert!(runtime.presented("issues/detail/state/menu").is_none());
        ticket.answer(Fetched::Ready(()));
        settle(&mut runtime);
        let reread = answer(&mut received);
        assert!(
            matches!(
                reread.as_slice(),
                [
                    UtilityRequest::Issues { .. },
                    UtilityRequest::IssueDetail { refresh: true, .. }
                ]
            ),
            "the list and the issue are read again: {reread:?}"
        );
    }

    #[test]
    fn a_server_without_the_methods_reads_as_unavailable_once() {
        for (panel, key) in [
            (View::PullRequests, "prs/unsupported"),
            (View::Issues, "issues/unsupported"),
        ] {
            let (mut runtime, mut received) = open(panel, (900.0, 640.0), false);
            while let Ok(command) = received.try_recv() {
                match command {
                    UiCommand::Utility(UtilityRequest::PullRequests { ticket, .. }) => {
                        ticket.answer(Fetched::Unsupported);
                    }
                    UiCommand::Utility(UtilityRequest::Issues { ticket, .. }) => {
                        ticket.answer(Fetched::Unsupported);
                    }
                    _ => {}
                }
            }
            settle(&mut runtime);
            assert!(runtime.presented(key).is_some(), "{key}");
            assert!(received.try_recv().is_err(), "{panel:?}: no retry loop");
            assert!(problems(&runtime, (900.0, 640.0)).is_empty());
        }
    }

    /// `T3_UTILITY_PNG_DIR=<dir> cargo test -p t3-ui-rune utility_view_pngs -- --ignored`
    /// renders the three views with Rune's real renderer, light and dark, at both sizes.
    #[test]
    #[ignore = "renders PNGs for review"]
    fn utility_view_pngs() {
        let dir = std::path::PathBuf::from(
            std::env::var("T3_UTILITY_PNG_DIR").expect("T3_UTILITY_PNG_DIR"),
        );
        std::fs::create_dir_all(&dir).expect("the output directory");
        for (view, name) in [
            (View::PullRequests, "pull-requests"),
            (View::PullRequests, "pr-detail"),
            (View::PullRequests, "pr-sort"),
            (View::Issues, "issues"),
            (View::Issues, "issue-filters"),
            (View::Issues, "issue-detail"),
            (View::Issues, "issue-state-menu"),
            (View::Usage, "usage"),
            (View::Usage, "usage-cost"),
        ] {
            for (width, height) in [(1440, 900), (900, 640)] {
                for theme in ["light", "dark"] {
                    let png = dir.join(format!("{name}-{width}x{height}-{theme}.png"));
                    let argv = vec![
                        "--snap".to_owned(),
                        png.display().to_string(),
                        "--size".to_owned(),
                        format!("{width}x{height}"),
                        "--scale".to_owned(),
                        "1".to_owned(),
                        "--theme".to_owned(),
                        theme.to_owned(),
                        "--settle".to_owned(),
                    ];
                    crate::app()
                        .init(move || {
                            let mut app = App::new(store(), None, now());
                            match view {
                                View::PullRequests => app.panel = Some(Panel::PullRequests),
                                View::Issues => app.panel = Some(Panel::Issues),
                                View::Usage => app.overlay = Overlay::Usage,
                            }
                            app.pull_requests.list = Some(pull_requests());
                            app.issues.list = Some(issues());
                            if name == "issue-filters" {
                                app.issues.menu =
                                    Some(IssueMenu::Filters(Some(FilterSection::Projects)));
                                app.issues.hidden_projects = vec!["p2".to_owned()];
                            }
                            if name == "pr-sort" {
                                app.pull_requests.sort_open = true;
                            }
                            if name == "issue-state-menu" {
                                app.issues.menu = Some(IssueMenu::State);
                            }
                            if name.starts_with("issue-detail") || name == "issue-state-menu" {
                                app.issues.selected = app.issues.list.as_ref().and_then(|list| {
                                    list.entries
                                        .iter()
                                        .find(|entry| entry.key == "4133")
                                        .cloned()
                                });
                                let mut detail = issue_detail();
                                detail.states = serde_json::from_value(json!([
                                    { "category": "open", "name": "Open" },
                                    { "category": "closed", "name": "Closed" }
                                ]))
                                .expect("states");
                                app.issues.detail = Some(detail);
                            }
                            if name == "pr-detail" {
                                app.pull_requests.selected =
                                    app.pull_requests.list.as_ref().and_then(|list| {
                                        list.entries
                                            .iter()
                                            .find(|entry| entry.number == 49701)
                                            .cloned()
                                    });
                                app.pull_requests.detail = Some(pull_request_detail());
                            }
                            if name == "usage-cost" {
                                app.usage.metric = super::super::usage_modal::UsageMetric::Cost;
                            }
                            app.usage.report = Some(usage());
                            app.refresh();
                            app
                        })
                        .args(argv)
                        .try_run()
                        .expect("a render");
                }
            }
        }
    }
}
