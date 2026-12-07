//! The UI binary's error type.

/// What can stop the UI binary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UiError {
    /// The client runtime failed.
    #[error("client: {0}")]
    Client(String),
    /// Seeding the snapshot server failed.
    #[error("seeding the snapshot server: {0}")]
    Seed(String),
    /// Rune could not render.
    #[error("rendering: {0}")]
    Render(String),
    /// The command line is wrong.
    #[error("{0}")]
    Usage(String),
}
