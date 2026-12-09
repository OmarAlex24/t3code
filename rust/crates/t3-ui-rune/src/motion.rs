//! T3 Code's motion grammar: the web client's transitions (`apps/web/src/components/ui`) as Rune
//! curves and presence transitions, so surfaces open, close, glide and turn the way the web build
//! does. Every motion here is a finite tween an input starts; it lands and stops asking for frames,
//! except [`spin`] and [`status_pulse`], which loop only on what shows live work and stop the
//! frame that work ends and the view drops them.

use std::f32::consts::FRAC_PI_2;

use rune::{
    Align, Anim, Color, Curve, Cycle, Easing, Edge, El, Icon, LoopSpec, Side, Spring, Transition,
    Vec2, icon,
};

/// Tailwind's default timing function, which is also its `ease-in-out`.
pub const EASE: Easing = Easing::cubic(0.4, 0.0, 0.2, 1.0);
/// Tailwind's `ease-out`.
pub const EASE_OUT: Easing = Easing::cubic(0.0, 0.0, 0.2, 1.0);

/// Tailwind's default `transition`: 150 ms on [`EASE`] (popovers, `transition-transform`).
pub const TRANSITION: Curve = Curve::tween(0.15, EASE);
/// `dialog-styles.ts`: the popup's `duration-200 ease-in-out` and the backdrop's `duration-200`.
pub const DIALOG: Curve = Curve::tween(0.2, EASE);
/// `AppRouteModal` (Settings): `duration-150 ease-out`.
pub const ROUTE_MODAL: Curve = Curve::tween(0.15, EASE_OUT);
/// `toast.tsx`: `transform .5s cubic-bezier(.22,1,.36,1)`.
pub const TOAST: Curve = Curve::tween(0.5, Easing::cubic(0.22, 1.0, 0.36, 1.0));
/// A side panel's glide (`sidebar.tsx` with panel animations on: `ease-out`), 180 ms as a
/// critically damped spring: the content beside the panel lands its width at once and slides
/// on its spring ([`layout_glide`]), so the panel has to move on the same one to keep its edge.
pub const PANEL: Spring = Spring::new(0.18, 0.0);
/// `switch.tsx`'s thumb: `translate .15s` on CSS `ease`.
pub const SWITCH_THUMB: Curve = Curve::tween(0.15, Easing::EASE);
/// `switch.tsx`'s track: `transition-[background-color] duration-200`. Rune springs colours, so
/// this is a critically damped spring of that length.
pub const SWITCH_TRACK: Spring = Spring::new(0.2, 0.0);
/// The spring every other layout and colour change lands on: Tailwind's 150 ms, critically
/// damped, in place of Rune's 300 ms default.
pub const SPRING: Spring = Spring::new(0.15, 0.0);
/// A matched pill's flight between segments: quick, settling without overshoot.
pub const SLIDE: Curve = Curve::tween(0.2, Easing::cubic(0.2, 0.0, 0.0, 1.0));
/// What a pointer over a turn reveals (`transition-opacity duration-200`): its footer's actions.
pub const REVEAL: Curve = Curve::tween(0.2, EASE);
/// `status-pulse`: full for 40% of two seconds, down to half, held, then back.
const STATUS_PULSE: [(f32, f32); 5] = [(0.0, 1.0), (0.4, 1.0), (0.5, 0.5), (0.9, 0.5), (1.0, 1.0)];
/// The rate the live loops sample at: smooth enough for a 16-point glyph or an 8-point dot,
/// without a display-rate repaint on a high-refresh screen.
const LIVE_FPS: f32 = 30.0;

/// The scrim behind a dialog (`dialog-backdrop`): fades in and out with it.
pub fn dialog_backdrop(scrim: El) -> El {
    scrim
        .transition(Transition::opacity())
        .transition_motion(DIALOG, DIALOG)
}

/// A dialog's layer (`dialog-styles.ts`: `scale-98` and `opacity-0` while starting and ending),
/// scaling about its centre. The layer must be what mounts and unmounts, and centred on the
/// dialog: a removed subtree leaves the way its root does.
pub fn dialog_surface(layer: El) -> El {
    layer
        .transition(Transition::scale(0.98))
        .transition_motion(DIALOG, DIALOG)
}

/// A routed modal's layer (`AppRouteModal`, the Settings dialog): `scale-[0.985]` and a fade.
pub fn route_modal_surface(layer: El) -> El {
    layer
        .transition(Transition::scale(0.985))
        .transition_motion(ROUTE_MODAL, ROUTE_MODAL)
}

/// A popover opened on `side` of its anchor, aligned to its `align` edge (`popover.tsx`:
/// `scale-98` and a fade over 150 ms about `--transform-origin`, the edge facing the anchor).
pub fn popover_surface(popover: El, side: Side, align: Align) -> El {
    let along = match align {
        Align::Start => 0.0,
        Align::Center => 0.5,
        Align::End => 1.0,
    };
    let origin = match side {
        Side::Bottom => Vec2::new(along, 0.0),
        Side::Top => Vec2::new(along, 1.0),
        Side::Right => Vec2::new(0.0, along),
        Side::Left => Vec2::new(1.0, along),
    };
    popover
        .transition(Transition::scale_anchor(0.98, origin))
        .transition_motion(TRANSITION, TRANSITION)
}

/// Something the web shows and hides without a transition, such as a dropdown menu or select
/// list (`menu.tsx`, `select.tsx`) or a routed page: whole the frame it mounts, gone the frame it
/// leaves, instead of Rune's default fade.
pub fn cut(surface: El) -> El {
    surface.transition(Transition::none())
}

/// A toast pinned `inset` points above the window's bottom edge (`toast.tsx` at a bottom
/// position): it rises from below that edge at full opacity and sinks back fading out.
pub fn toast_surface(toast: El, inset: f32) -> El {
    toast
        .transition(Transition::move_edge(Edge::Bottom).combined(Transition::offset(0.0, inset)))
        .transition_motion(TOAST, TOAST)
}

/// A side panel shown or hidden beside the workspace: it slides in from and out through `edge`
/// whole and at full opacity, and the content beside it ([`layout_glide`]) rides its edge.
pub fn panel_slide(panel: El, edge: Edge) -> El {
    panel
        .transition(Transition::move_edge(edge).fade_last(0.01))
        .transition_motion(PANEL, PANEL)
}

/// Content a side panel resizes: it glides on [`PANEL`], and what it holds takes the layout it
/// lands at, so text wraps once instead of on every frame of the glide.
pub fn layout_glide(content: El) -> El {
    content.motion(PANEL).hold_landing_width()
}

/// `chevron` turned a quarter clockwise while `open` (`rotate-90` with `transition-transform`).
pub fn turn(chevron: El, open: bool) -> El {
    chevron
        .rotate(if open { FRAC_PI_2 } else { 0.0 })
        .rotate_motion(TRANSITION)
}

/// A disclosure chevron `size` points in `color`, turning as [`turn`] does.
pub fn chevron(glyph: &'static Icon, open: bool, size: f32, color: Color) -> El {
    turn(icon(glyph, size).color(color), open)
}

/// What a disclosure opens (a section's rows, a server's tools, an inline form): it fades and
/// drops 4 points in as it opens, and folds its slot shut as it fades out, so what follows
/// slides up rather than jumping (`hold_layout`).
pub fn fold(body: El) -> El {
    body.transition(
        Transition::offset(0.0, -4.0)
            .combined(Transition::opacity())
            .hold_layout(),
    )
    .transition_motion(TRANSITION, TRANSITION)
}

/// A footer `reveal`ed while the pointer is over its turn (or focus is inside it), fading in and
/// out over [`REVEAL`] as the web's `group-hover:opacity-100` does.
pub fn reveal(footer: El) -> El {
    footer.group_opacity(0.0, 1.0).group_motion(REVEAL, REVEAL)
}

/// `Spinner` (`visible-animate-spin`): one turn a second. Only for a glyph that shows live work;
/// it stops when the view stops drawing it.
pub fn spin(glyph: El) -> El {
    glyph.looping(LoopSpec::rotation(1.0).fps(LIVE_FPS))
}

/// `motion-safe:animate-status-pulse` on a running status dot. Only while the work runs.
pub fn status_pulse(dot: El) -> El {
    dot.cycle(Cycle {
        period: 2.0,
        phase: 0.0,
        stops: &STATUS_PULSE,
        still: 1.0,
        fps: LIVE_FPS,
    })
}

/// `surface` lit with `fill` under the pointer, landing and leaving at once, as a web `hover:bg-*`
/// without a colour transition does.
pub fn hover_surface(surface: El, fill: Color) -> El {
    surface
        .hover_fill(fill)
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
}

#[cfg(test)]
mod tests {
    use rune::{Align, Color, Cx, Edge, El, Env, Runtime, Side, el, row};

    use super::*;

    const DT: f64 = 1.0 / 60.0;

    #[derive(Default)]
    struct Probe {
        open: bool,
    }

    fn toggle(probe: &mut Probe) {
        probe.open = !probe.open;
    }

    fn page(probe: &Probe, surface: El) -> El {
        let root = el()
            .key("root")
            .size(800.0, 600.0)
            .child(el().key("toggle").size(40.0, 40.0).on_press(toggle));
        if probe.open {
            root.child(surface)
        } else {
            root
        }
    }

    fn runtime(view: fn(&Probe, &mut Cx<Probe>) -> El) -> Runtime<Probe> {
        let mut runtime = Runtime::new(Probe::default(), view, (800.0, 600.0), Env::new(true, 2.0));
        runtime.frame(0.0);
        runtime
    }

    /// Frames for `seconds`; whether the last one still animated.
    fn run(runtime: &mut Runtime<Probe>, seconds: f64) -> bool {
        let (mut animating, mut elapsed) = (false, 0.0);
        while elapsed < seconds - 1e-9 {
            animating = runtime.frame(DT);
            elapsed += DT;
        }
        animating
    }

    fn opacity(runtime: &Runtime<Probe>, key: &str) -> f32 {
        runtime.presented(key).expect("on screen").1
    }

    fn scale(runtime: &Runtime<Probe>, key: &str) -> f32 {
        runtime.presented_pose(key).expect("on screen").scale()
    }

    /// Settled: nothing moves and no frame is asked for, so the window draws nothing more.
    fn assert_at_rest(runtime: &mut Runtime<Probe>) {
        assert!(!runtime.frame(DT), "no frame is requested at rest");
        assert_eq!(runtime.wake_deadline(), None, "no wake is pending at rest");
    }

    fn dialog(probe: &Probe, _: &mut Cx<Probe>) -> El {
        page(
            probe,
            dialog_surface(el().key("dialog").absolute(300.0, 200.0).size(200.0, 100.0)),
        )
    }

    #[test]
    fn a_dialog_scales_in_from_98_percent_and_settles() {
        let mut runtime = runtime(dialog);
        runtime.click("toggle");
        runtime.frame(DT);
        let (start_scale, start_opacity) = (scale(&runtime, "dialog"), opacity(&runtime, "dialog"));
        assert!(
            (0.98..0.99).contains(&start_scale),
            "starts near scale(0.98): {start_scale}"
        );
        assert!(start_opacity < 0.3, "starts faded: {start_opacity}");
        run(&mut runtime, 0.3);
        assert!((scale(&runtime, "dialog") - 1.0).abs() < 1e-4);
        assert!((opacity(&runtime, "dialog") - 1.0).abs() < 1e-4);
        assert_at_rest(&mut runtime);

        runtime.click("toggle");
        runtime.frame(DT);
        let leaving = runtime.presented("dialog").expect("still leaving").1;
        assert!(leaving < 1.0, "fades out: {leaving}");
        run(&mut runtime, 0.25);
        assert!(runtime.presented("dialog").is_none(), "gone within 200 ms");
        assert_at_rest(&mut runtime);
    }

    fn popover(probe: &Probe, _: &mut Cx<Probe>) -> El {
        page(
            probe,
            popover_surface(
                el().key("popover")
                    .absolute(100.0, 100.0)
                    .size(240.0, 120.0),
                Side::Bottom,
                Align::Start,
            ),
        )
    }

    #[test]
    fn a_popover_grows_from_its_anchor_edge_in_150_ms() {
        let mut runtime = runtime(popover);
        runtime.click("toggle");
        runtime.frame(DT);
        let rect = runtime.presented("popover").expect("opening").0;
        assert!(
            (rect[0] - 100.0).abs() < 0.5 && (rect[1] - 100.0).abs() < 0.5,
            "pinned at its top-left origin while it scales: {rect:?}"
        );
        assert!(rect[2] < 240.0, "drawn smaller while opening: {rect:?}");
        assert!(!run(&mut runtime, 0.2), "settled after 150 ms");
        assert!((scale(&runtime, "popover") - 1.0).abs() < 1e-4);
        assert_at_rest(&mut runtime);
    }

    fn menu(probe: &Probe, _: &mut Cx<Probe>) -> El {
        page(
            probe,
            cut(el().key("menu").absolute(100.0, 100.0).size(160.0, 200.0)),
        )
    }

    #[test]
    fn a_menu_opens_and_closes_in_one_frame() {
        let mut runtime = runtime(menu);
        runtime.click("toggle");
        assert_eq!(opacity(&runtime, "menu"), 1.0, "whole the frame it opens");
        assert_eq!(scale(&runtime, "menu"), 1.0);
        assert_at_rest(&mut runtime);
        runtime.click("toggle");
        assert!(
            runtime.presented("menu").is_none(),
            "gone the frame it closes"
        );
        assert_at_rest(&mut runtime);
    }

    fn toast(probe: &Probe, _: &mut Cx<Probe>) -> El {
        page(
            probe,
            toast_surface(
                el().key("toast")
                    .size(200.0, 40.0)
                    .pin(None, None, Some(20.0), Some(20.0)),
                20.0,
            ),
        )
    }

    #[test]
    fn a_toast_rises_from_below_the_window_at_full_opacity() {
        let mut runtime = runtime(toast);
        runtime.click("toggle");
        let (rect, entering) = runtime.presented("toast").expect("entering");
        assert!(rect[1] > 560.0, "starts below its place: {rect:?}");
        assert_eq!(entering, 1.0, "never fades in");
        run(&mut runtime, 0.6);
        let rect = runtime.presented("toast").expect("shown").0;
        assert!(
            (rect[1] - 540.0).abs() < 0.5,
            "lands 20pt above the edge: {rect:?}"
        );
        assert_at_rest(&mut runtime);
    }

    fn panels(probe: &Probe, _: &mut Cx<Probe>) -> El {
        let mut shell = row().key("shell").w(800.0).h(400.0);
        if probe.open {
            shell = shell.child(panel_slide(
                el().key("panel").w(200.0).h_full(),
                Edge::Leading,
            ));
        }
        el().key("root")
            .size(800.0, 600.0)
            .child(el().key("toggle").size(40.0, 40.0).on_press(toggle))
            .child(
                shell
                    .absolute(0.0, 100.0)
                    .child(layout_glide(el().key("content").grow(1.0).h_full())),
            )
    }

    #[test]
    fn a_panel_slides_in_while_the_content_beside_it_glides() {
        let mut runtime = runtime(panels);
        runtime.click("toggle");
        runtime.frame(DT);
        let panel = runtime.presented("panel").expect("entering").0;
        let content = runtime.presented("content").expect("content").0;
        assert!(panel[0] < 0.0, "slides in from the leading edge: {panel:?}");
        assert!(
            (panel[0] + panel[2] - content[0]).abs() < 0.5,
            "the content's edge rides the panel's: {panel:?} {content:?}"
        );
        run(&mut runtime, 0.2);
        let landing = runtime.presented("content").expect("content").0[0];
        assert!(
            (landing - 200.0).abs() < 1.0,
            "in place by 230 ms: {landing}"
        );
        assert!(!run(&mut runtime, 0.3), "and at rest under half a second");
        assert_eq!(runtime.presented("content").expect("content").0[0], 200.0);
        assert_at_rest(&mut runtime);

        runtime.click("toggle");
        runtime.frame(DT);
        let (panel, leaving) = runtime.presented("panel").expect("leaving");
        let content = runtime.presented("content").expect("content").0;
        assert_eq!(leaving, 1.0, "slides out without fading: {panel:?}");
        assert_eq!(
            panel[2], 200.0,
            "whole, without squeezing its contents: {panel:?}"
        );
        assert!(
            (panel[0] + panel[2] - content[0]).abs() < 0.5,
            "the content's edge still rides the panel's: {panel:?} {content:?}"
        );
        assert!(!run(&mut runtime, 0.5), "at rest under half a second");
        assert!(runtime.presented("panel").is_none());
        assert_eq!(runtime.presented("content").expect("content").0[0], 0.0);
        assert_at_rest(&mut runtime);
    }

    fn disclosure(probe: &Probe, _: &mut Cx<Probe>) -> El {
        el().key("root")
            .size(800.0, 600.0)
            .child(el().key("toggle").size(40.0, 40.0).on_press(toggle))
            .child(
                chevron(&crate::icons::CHEVRON_RIGHT, probe.open, 12.0, Color::WHITE)
                    .key("chevron")
                    .absolute(100.0, 100.0),
            )
    }

    fn live(probe: &Probe, _: &mut Cx<Probe>) -> El {
        let root = el()
            .key("root")
            .size(800.0, 600.0)
            .child(el().key("toggle").size(40.0, 40.0).on_press(toggle));
        if probe.open {
            root.child(spin(
                icon(&crate::icons::LOADER, 16.0)
                    .key("spinner")
                    .absolute(100.0, 100.0),
            ))
            .child(status_pulse(
                el().key("dot")
                    .absolute(200.0, 100.0)
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(Color::WHITE),
            ))
        } else {
            root
        }
    }

    #[test]
    fn live_loops_run_only_while_their_work_shows() {
        let mut runtime = runtime(live);
        assert_at_rest(&mut runtime);
        runtime.click("toggle");
        run(&mut runtime, 0.5);
        // Stepping wake to wake, as the host does, it sleeps between its own timer's wakes.
        let mut wakes = 0;
        while let Some(due) = runtime.wake_deadline() {
            if due > 1.5 {
                break;
            }
            let wait = due - runtime.clock;
            assert!(
                wait > 1.0 / 31.0,
                "no faster than 30 times a second: {wait}"
            );
            runtime.frame(wait);
            wakes += 1;
        }
        assert!(wakes >= 25, "it keeps turning while live: {wakes} wakes");

        runtime.click("toggle");
        run(&mut runtime, 1.0);
        assert!(runtime.presented("spinner").is_none());
        assert_at_rest(&mut runtime);
    }

    #[test]
    fn a_chevron_turns_a_quarter_and_rests() {
        let mut runtime = runtime(disclosure);
        runtime.click("toggle");
        let turning = runtime.presented_pose("chevron").expect("drawn").rotation();
        assert!(turning > 0.0 && turning < FRAC_PI_2, "turning: {turning}");
        run(&mut runtime, 0.2);
        let open = runtime.presented_pose("chevron").expect("drawn").rotation();
        assert!((open - FRAC_PI_2).abs() < 1e-4, "points down: {open}");
        assert_at_rest(&mut runtime);
    }
}
