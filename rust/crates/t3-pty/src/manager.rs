//! `apps/server/src/terminal/Manager.ts`: PTY session lifecycle (lane F3-02).

/// Owns every open terminal session.
#[derive(Debug, Default)]
pub struct TerminalManager;

impl TerminalManager {
    /// An empty manager.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}
