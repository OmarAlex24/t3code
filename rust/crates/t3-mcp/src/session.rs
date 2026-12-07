//! `Mcp-Session-Id` sessions issued by `initialize` and ended by `DELETE /mcp`.

/// Live MCP sessions.
#[derive(Debug, Default)]
pub struct McpSessionRegistry {}

impl McpSessionRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}
