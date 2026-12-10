//! R3, an unofficial Rust client derived from the T3 Code source code, on Rune: the workspace
//! (thread sidebar, conversation timeline, composer, terminal drawer, details panel, command
//! palette and settings) rendered from `t3-client-runtime`'s view model. It is not affiliated
//! with, endorsed by or maintained by T3 Tools, Inc. (see `TRADEMARK.md`).

pub mod app;
pub mod attachments;
pub mod audit;
pub mod autostart;
pub mod bridge;
pub mod cli;
pub mod editor_icons;
pub mod error;
pub mod favicons;
pub mod headless;
pub mod icons;
pub mod motion;
pub mod provider_icons;
pub mod theme;
pub mod view;

use rune::{AppSpec, Waker};

use crate::app::App;

/// `AppSpec::setup`: hands the window's waker to the runtime thread.
fn install_waker(app: &mut App, waker: Waker) {
    if let Some(link) = &app.link {
        *link
            .waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(waker);
    }
}

/// The window's spec: 1440 x 900 points, polling the store each frame.
#[must_use]
pub fn spec() -> AppSpec<App> {
    AppSpec {
        min_size: Some((640.0, 480.0)),
        setup: Some(install_waker),
        poll: Some(app::poll),
        ..AppSpec::new("R3", (1440.0, 900.0), App::default, app::root)
    }
}

/// The app: [`spec`] with the window-wide shortcuts (`Ctrl/Cmd+K`, `Ctrl/Cmd+1..9`, ...) heard
/// before whatever has focus, so they work from inside the composer too.
#[must_use]
pub fn app() -> rune::App<App> {
    rune::App::new(spec()).on_key_capture(app::on_key_capture)
}
