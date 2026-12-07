//! Live shell delta fanout for `orchestration.subscribeShell` (lane F2-07).

/// Fans committed shell deltas out to open `subscribeShell` streams.
#[derive(Debug, Default)]
pub struct ShellBus;

impl ShellBus {
    /// An empty bus.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}
