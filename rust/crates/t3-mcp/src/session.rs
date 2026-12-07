//! `Mcp-Session-Id` sessions issued by `initialize` and ended by `DELETE /mcp`.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// One live `Mcp-Session-Id` session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSession {
    /// The session id the client sends back in the `Mcp-Session-Id` header.
    pub id: String,
    /// The authenticated subject that opened the session.
    pub subject: String,
    /// Wall-clock milliseconds when `initialize` created the session.
    pub issued_at_ms: u64,
    /// Wall-clock milliseconds of the most recent request that used the session.
    pub last_seen_ms: u64,
}

/// Live MCP sessions.
#[derive(Debug, Default)]
pub struct McpSessionRegistry {
    sessions: Mutex<HashMap<String, McpSession>>,
}

/// The current wall-clock time in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    u64::try_from(elapsed).unwrap_or(u64::MAX)
}

/// 16 random bytes as 32 lowercase hex characters: 128 bits of session entropy.
fn random_hex_id() -> Option<String> {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        return None;
    }
    let mut out = String::with_capacity(32);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16)?);
        out.push(char::from_digit(u32::from(byte & 0x0f), 16)?);
    }
    Some(out)
}

impl McpSessionRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a session for `subject` and returns its fresh id, or `None` when the random source
    /// fails or an id collision forces every retry to fail.
    pub fn issue(&self, subject: &str) -> Option<String> {
        let issued_at_ms = now_ms();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..8 {
            let id = random_hex_id()?;
            if sessions.contains_key(&id) {
                continue;
            }
            sessions.insert(
                id.clone(),
                McpSession {
                    id: id.clone(),
                    subject: subject.to_owned(),
                    issued_at_ms,
                    last_seen_ms: issued_at_ms,
                },
            );
            return Some(id);
        }
        None
    }

    /// The live session with this id, refreshing its `last_seen_ms`; `None` when unknown.
    pub fn resolve(&self, id: &str) -> Option<McpSession> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions.get_mut(id)?;
        session.last_seen_ms = now_ms();
        Some(session.clone())
    }

    /// Whether a session with this id is live.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }

    /// Refreshes the `last_seen_ms` of a live session; a no-op when the id is unknown.
    pub fn touch(&self, id: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions.get_mut(id) {
            session.last_seen_ms = now_ms();
        }
    }

    /// Closes a session; returns whether it was live.
    pub fn revoke(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id)
            .is_some()
    }

    /// The number of live sessions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether no session is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::McpSessionRegistry;

    #[test]
    fn issue_returns_128_bit_hex_ids() {
        let registry = McpSessionRegistry::new();
        let first = registry.issue("mcp-client").expect("issue works");
        let second = registry.issue("mcp-client").expect("issue works");
        assert_eq!(first.len(), 32, "issue id is 32 hex chars");
        assert!(
            first.chars().all(|c| c.is_ascii_hexdigit()),
            "issue id is lowercase hex: {first}"
        );
        assert_ne!(first, second, "issue ids do not repeat");
        assert_eq!(registry.len(), 2, "both sessions are live");
    }

    #[test]
    fn resolve_touch_and_revoke() {
        let registry = McpSessionRegistry::new();
        let id = registry.issue("mcp-client").expect("issue works");
        assert!(
            registry.resolve(&id).is_some(),
            "resolve finds a live session"
        );
        assert!(
            registry.resolve("nope").is_none(),
            "resolve rejects unknown ids"
        );
        registry.touch(&id);
        registry.touch("nope");
        assert!(registry.revoke(&id), "revoke removes a live session");
        assert!(!registry.revoke(&id), "revoke of a closed session is false");
        assert!(registry.is_empty(), "the registry is empty again");
    }
}
