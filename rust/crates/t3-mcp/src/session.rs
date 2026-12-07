//! `Mcp-Session-Id` sessions issued by `initialize` and ended by `DELETE /mcp`.
//!
//! Every session is bound to the auth session that opened it, so a token of one principal can
//! neither drive nor close another principal's session. Sessions idle past
//! [`DEFAULT_IDLE_TTL`] are evicted lazily and the registry never holds more than
//! [`DEFAULT_MAX_SESSIONS`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most live sessions the registry holds.
pub const DEFAULT_MAX_SESSIONS: usize = 256;
/// How long a session survives without a request.
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// The clock a registry measures idle time with; injectable so tests need not sleep.
pub type SessionClock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// One live `Mcp-Session-Id` session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSession {
    /// The session id the client sends back in the `Mcp-Session-Id` header.
    pub id: String,
    /// The authenticated subject that opened the session.
    pub subject: String,
    /// The auth session that opened the session; only that session may use it.
    pub owner_session_id: String,
    /// Wall-clock milliseconds when `initialize` created the session.
    pub issued_at_ms: u64,
    /// Wall-clock milliseconds of the most recent request that used the session.
    pub last_seen_ms: u64,
}

/// The registry's bounds: a session cap and an idle lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    /// The most live sessions; past it the least recently used session is evicted.
    pub max_sessions: usize,
    /// Sessions idle longer than this are evicted.
    pub idle_ttl: Duration,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_sessions: DEFAULT_MAX_SESSIONS,
            idle_ttl: DEFAULT_IDLE_TTL,
        }
    }
}

/// The live session a lookup found and refreshed, or why it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    /// No live session carries the id.
    NotFound,
    /// The session belongs to another auth session.
    Forbidden,
}

/// Live MCP sessions.
#[derive(Clone)]
pub struct McpSessionRegistry {
    sessions: Arc<Mutex<HashMap<String, Entry>>>,
    limits: SessionLimits,
    clock: SessionClock,
}

/// A session and the instant it was last used.
#[derive(Debug, Clone)]
struct Entry {
    session: McpSession,
    last_used: Instant,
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
    /// An empty registry with [`SessionLimits::default`] and the wall clock.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits_and_clock(SessionLimits::default(), Arc::new(Instant::now))
    }

    /// A registry with `limits` and the wall clock.
    #[must_use]
    pub fn with_limits(limits: SessionLimits) -> Self {
        Self::with_limits_and_clock(limits, Arc::new(Instant::now))
    }

    /// A registry with `limits` measuring idle time with `clock`.
    #[must_use]
    pub fn with_limits_and_clock(limits: SessionLimits, clock: SessionClock) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            limits,
            clock,
        }
    }

    /// Opens a session owned by `owner_session_id` and returns its fresh id, or `None` when the
    /// random source fails or an id collision forces every retry to fail.
    pub fn issue(&self, subject: &str, owner_session_id: &str) -> Option<String> {
        let issued_at_ms = now_ms();
        let now = (self.clock)();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        self.evict(&mut sessions, now);
        for _ in 0..8 {
            let id = random_hex_id()?;
            if sessions.contains_key(&id) {
                continue;
            }
            self.make_room(&mut sessions);
            sessions.insert(
                id.clone(),
                Entry {
                    session: McpSession {
                        id: id.clone(),
                        subject: subject.to_owned(),
                        owner_session_id: owner_session_id.to_owned(),
                        issued_at_ms,
                        last_seen_ms: issued_at_ms,
                    },
                    last_used: now,
                },
            );
            return Some(id);
        }
        None
    }

    /// The live session with this id owned by `owner_session_id`, refreshing its `last_seen_ms`;
    /// `Err` names why the id is unusable.
    pub fn resolve(&self, id: &str, owner_session_id: &str) -> Result<McpSession, ResolveError> {
        let now = (self.clock)();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        self.evict(&mut sessions, now);
        let Some(entry) = sessions.get(id) else {
            return Err(ResolveError::NotFound);
        };
        if entry.session.owner_session_id != owner_session_id {
            return Err(ResolveError::Forbidden);
        }
        let Some(entry) = sessions.get_mut(id) else {
            return Err(ResolveError::NotFound);
        };
        entry.last_used = now;
        entry.session.last_seen_ms = now_ms();
        Ok(entry.session.clone())
    }

    /// Whether a live session owned by `owner_session_id` carries this id.
    #[must_use]
    pub fn contains(&self, id: &str, owner_session_id: &str) -> bool {
        self.resolve(id, owner_session_id).is_ok()
    }

    /// Closes the session `owner_session_id` owns; `Err` names why it is not this caller's.
    pub fn revoke(&self, id: &str, owner_session_id: &str) -> Result<(), ResolveError> {
        let now = (self.clock)();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        self.evict(&mut sessions, now);
        match sessions.get(id) {
            None => Err(ResolveError::NotFound),
            Some(entry) if entry.session.owner_session_id != owner_session_id => {
                Err(ResolveError::Forbidden)
            }
            Some(_) => {
                sessions.remove(id);
                Ok(())
            }
        }
    }

    /// The number of live, unexpired sessions.
    #[must_use]
    pub fn len(&self) -> usize {
        let now = (self.clock)();
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|entry| !self.expired(entry, now))
            .count()
    }

    /// Whether no live session is left.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops sessions idle past the TTL.
    fn evict(&self, sessions: &mut HashMap<String, Entry>, now: Instant) {
        sessions.retain(|_, entry| !self.expired(entry, now));
    }

    /// Whether `entry` has been idle past the TTL.
    fn expired(&self, entry: &Entry, now: Instant) -> bool {
        now.saturating_duration_since(entry.last_used) > self.limits.idle_ttl
    }

    /// Drops the least recently used sessions until a new one fits under the cap.
    fn make_room(&self, sessions: &mut HashMap<String, Entry>) {
        while sessions.len() >= self.limits.max_sessions {
            let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| id.clone())
            else {
                return;
            };
            sessions.remove(&oldest);
        }
    }
}

impl Default for McpSessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex as StdMutex};

    use super::{McpSessionRegistry, ResolveError, SessionLimits};

    /// A registry whose clock a test moves by hand.
    #[derive(Clone)]
    struct FakeClock {
        now: Arc<StdMutex<std::time::Duration>>,
    }

    impl FakeClock {
        fn new() -> Self {
            Self {
                now: Arc::new(StdMutex::new(std::time::Duration::ZERO)),
            }
        }

        fn advance(&self, by: std::time::Duration) {
            *self.now.lock().expect("fake clock") += by;
        }

        fn clock(&self) -> super::SessionClock {
            let now = Arc::clone(&self.now);
            Arc::new(move || {
                let elapsed = *now.lock().expect("fake clock");
                std::time::Instant::now() + elapsed
            })
        }
    }

    #[test]
    fn issue_returns_128_bit_hex_ids() {
        let registry = McpSessionRegistry::new();
        let first = registry.issue("mcp-client", "auth:1").expect("issue works");
        let second = registry.issue("mcp-client", "auth:2").expect("issue works");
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
        let id = registry.issue("mcp-client", "auth:1").expect("issue works");
        assert!(
            registry.resolve(&id, "auth:1").is_ok(),
            "resolve finds a live session"
        );
        assert!(
            registry.resolve("nope", "auth:1").is_err(),
            "resolve rejects unknown ids"
        );
        assert!(
            registry.revoke(&id, "auth:1").is_ok(),
            "revoke removes a live session"
        );
        assert!(
            registry.revoke(&id, "auth:1").is_err(),
            "revoke of a closed session fails"
        );
        assert!(registry.is_empty(), "the registry is empty again");
    }

    #[test]
    fn a_foreign_principal_cannot_use_or_close_a_session() {
        let registry = McpSessionRegistry::new();
        let id = registry.issue("mcp-client", "auth:1").expect("issue works");
        assert_eq!(
            registry.resolve(&id, "auth:2"),
            Err(ResolveError::Forbidden),
            "case another principal cannot drive the session"
        );
        assert_eq!(
            registry.revoke(&id, "auth:2"),
            Err(ResolveError::Forbidden),
            "case another principal cannot close the session"
        );
        assert!(
            registry.contains(&id, "auth:1"),
            "case the owner still holds it"
        );
        assert!(
            registry.revoke(&id, "auth:1").is_ok(),
            "case the owner closes it"
        );
    }

    #[test]
    fn idle_sessions_are_evicted() {
        let clock = FakeClock::new();
        let registry = McpSessionRegistry::with_limits_and_clock(
            SessionLimits {
                max_sessions: 8,
                idle_ttl: std::time::Duration::from_secs(60),
            },
            clock.clock(),
        );
        let id = registry.issue("mcp-client", "auth:1").expect("issue works");
        clock.advance(std::time::Duration::from_secs(61));
        assert_eq!(registry.len(), 0, "case the idle session expired");
        assert!(
            registry.resolve(&id, "auth:1").is_err(),
            "case the expired session is gone"
        );
    }

    #[test]
    fn the_registry_evicts_the_least_recently_used_past_its_cap() {
        let clock = FakeClock::new();
        let registry = McpSessionRegistry::with_limits_and_clock(
            SessionLimits {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60 * 60),
            },
            clock.clock(),
        );
        let first = registry.issue("mcp-client", "auth:1").expect("issue works");
        clock.advance(std::time::Duration::from_secs(1));
        let second = registry.issue("mcp-client", "auth:2").expect("issue works");
        clock.advance(std::time::Duration::from_secs(1));
        let third = registry.issue("mcp-client", "auth:3").expect("issue works");
        assert_eq!(registry.len(), 2, "case the cap holds");
        assert!(
            registry.resolve(&first, "auth:1").is_err(),
            "case the least recently used session was evicted"
        );
        assert!(
            registry.resolve(&second, "auth:2").is_ok(),
            "case it survives"
        );
        assert!(
            registry.resolve(&third, "auth:3").is_ok(),
            "case it survives"
        );
    }
}
