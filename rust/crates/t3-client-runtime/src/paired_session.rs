//! The bearer a pairing earned, remembered across launches in `<state_home>/paired-session.json`
//! so the app reconnects without the one-time token it already spent. The file is a credential:
//! owner-only, never read or written through a symlink, replaced atomically.

use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::auth::{AccessToken, ServerEndpoint};
use crate::error::ClientError;

/// The file's name inside the state home.
pub const PAIRED_SESSION_FILE: &str = "paired-session.json";

/// The one format version this client reads and writes.
pub const PAIRED_SESSION_VERSION: u32 = 1;

/// The most a saved session may weigh; anything larger is not one.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// A paired server and the bearer it issued; `Debug` redacts the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedSession {
    /// [`PAIRED_SESSION_VERSION`].
    pub version: u32,
    /// The server's HTTP origin, without a trailing slash.
    pub origin: String,
    /// The environment the bearer belongs to; checked before the bearer is sent anywhere.
    pub environment_id: String,
    /// The server's label when it was paired.
    pub label: String,
    /// The bearer.
    pub access_token: String,
    /// The granted scopes, space separated.
    pub scope: String,
    /// When it was saved, in unix seconds.
    pub saved_at: String,
}

impl std::fmt::Debug for PairedSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairedSession")
            .field("version", &self.version)
            .field("origin", &self.origin)
            .field("environment_id", &self.environment_id)
            .field("label", &self.label)
            .field("access_token", &"[REDACTED]")
            .field("scope", &self.scope)
            .field("saved_at", &self.saved_at)
            .finish()
    }
}

impl PairedSession {
    /// The session `token` opens on `endpoint`, the server of `environment_id`.
    #[must_use]
    pub fn new(
        endpoint: &ServerEndpoint,
        environment_id: &str,
        label: &str,
        token: &AccessToken,
    ) -> Self {
        let saved_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        Self {
            version: PAIRED_SESSION_VERSION,
            origin: endpoint.origin().trim_end_matches('/').to_owned(),
            environment_id: environment_id.to_owned(),
            label: label.to_owned(),
            access_token: token.token.clone(),
            scope: token.scope.clone(),
            saved_at: saved_at.to_string(),
        }
    }

    /// Where the server listens.
    pub fn endpoint(&self) -> Result<ServerEndpoint, ClientError> {
        ServerEndpoint::parse(&self.origin)
    }

    /// The bearer, ready to connect with.
    #[must_use]
    pub fn token(&self) -> AccessToken {
        AccessToken {
            token: self.access_token.clone(),
            expires_in: None,
            scope: self.scope.clone(),
        }
    }

    fn is_usable(&self) -> bool {
        self.version == PAIRED_SESSION_VERSION
            && [&self.origin, &self.environment_id, &self.access_token]
                .iter()
                .all(|field| !field.trim().is_empty())
            && self.endpoint().is_ok()
    }
}

/// `<state_home>/paired-session.json`.
#[must_use]
pub fn path(state_home: &Path) -> PathBuf {
    state_home.join(PAIRED_SESSION_FILE)
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn refused(what: &str, path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{what}: {}", path.display()),
    )
}

/// The saved session, when there is a usable one. A missing, unsafe (symlinked, or readable by
/// group or others), corrupt or foreign-version file is no session.
#[must_use]
pub fn load(state_home: &Path) -> Option<PairedSession> {
    match read(state_home) {
        Ok(session) => session,
        Err(error) => {
            tracing::warn!(%error, "ignoring the saved pairing session");
            None
        }
    }
}

fn read(state_home: &Path) -> io::Result<Option<PairedSession>> {
    let file = path(state_home);
    if is_symlink(state_home) {
        return Err(refused("the state directory is a symlink", state_home));
    }
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.file_type().is_file() {
        return Err(refused("not a regular file", &file));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        nix::fcntl::OFlag::O_NOFOLLOW.bits(),
    );
    let opened = options.open(&file)?;
    let meta = opened.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(refused("readable by others", &file));
        }
    }
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err(refused("not a saved session", &file));
    }
    let mut body = String::new();
    opened.take(MAX_FILE_BYTES).read_to_string(&mut body)?;
    Ok(serde_json::from_str::<PairedSession>(&body)
        .ok()
        .filter(PairedSession::is_usable))
}

/// Saves `session` as `<state_home>/paired-session.json`, owner-only, replacing any previous one
/// in one rename. The state home is created `0o700`.
pub fn save(state_home: &Path, session: &PairedSession) -> io::Result<()> {
    if is_symlink(state_home) {
        return Err(refused("the state directory is a symlink", state_home));
    }
    t3_shared::pure::private_fs::create_private_dir_all(state_home)?;
    let file = path(state_home);
    if is_symlink(&file) {
        return Err(refused("the saved session is a symlink", &file));
    }
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|error| io::Error::other(error.to_string()))?;
    let temp = state_home.join(format!(
        ".{PAIRED_SESSION_FILE}.{}.tmp",
        hex::encode(suffix)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(
        &mut options,
        t3_shared::pure::private_fs::PRIVATE_FILE_MODE,
    );
    let written = options.open(&temp).and_then(|mut out| {
        let body = serde_json::to_vec_pretty(session).map_err(io::Error::other)?;
        out.write_all(&body)?;
        out.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&temp, &file));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

/// Forgets the saved session; a missing one is already forgotten.
pub fn clear(state_home: &Path) -> io::Result<()> {
    match std::fs::remove_file(path(state_home)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Forgets the saved session only while it still holds `access_token`, so a bearer the server
/// refused never takes a newer pairing with it.
pub fn clear_token(state_home: &Path, access_token: &str) -> io::Result<()> {
    if load(state_home).is_some_and(|saved| saved.access_token == access_token) {
        clear(state_home)
    } else {
        Ok(())
    }
}

/// What the window shows of a saved session: never its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPairing {
    /// The server's HTTP origin.
    pub origin: String,
    /// Its environment id.
    pub environment_id: String,
    /// Its label when it was paired.
    pub label: String,
}

impl From<&PairedSession> for SavedPairing {
    fn from(session: &PairedSession) -> Self {
        Self {
            origin: session.origin.clone(),
            environment_id: session.environment_id.clone(),
            label: session.label.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> PairedSession {
        PairedSession::new(
            &ServerEndpoint::parse("http://127.0.0.1:3773").unwrap(),
            "env-1",
            "Nightly",
            &AccessToken {
                token: "hunter2".into(),
                expires_in: None,
                scope: "orchestration".into(),
            },
        )
    }

    #[test]
    fn a_saved_session_reads_back_and_clears() {
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join("state");
        assert_eq!(load(&state), None);
        save(&state, &session()).unwrap();
        let loaded = load(&state).expect("the saved session");
        assert_eq!(loaded, session());
        assert_eq!(loaded.origin, "http://127.0.0.1:3773");
        assert_eq!(loaded.token().token, "hunter2");
        let mut moved = loaded.clone();
        moved.origin = "http://127.0.0.1:4000".into();
        save(&state, &moved).unwrap();
        assert_eq!(load(&state), Some(moved), "a save replaces the session");
        let leftovers: Vec<_> = std::fs::read_dir(&state)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [PAIRED_SESSION_FILE], "no temp file is left");
        clear_token(&state, "another bearer").unwrap();
        assert!(load(&state).is_some(), "a newer pairing stays");
        clear_token(&state, "hunter2").unwrap();
        assert_eq!(load(&state), None);
        clear(&state).expect("clearing nothing is fine");
    }

    #[test]
    fn debug_never_shows_the_token() {
        let debug = format!("{:?}", session());
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
    }

    #[test]
    fn a_corrupt_foreign_or_empty_session_is_none() {
        let home = tempfile::tempdir().unwrap();
        save(home.path(), &session()).unwrap();
        let file = path(home.path());
        let rewrite = |body: String| std::fs::write(&file, body).unwrap();
        rewrite("{ not json".into());
        assert_eq!(load(home.path()), None, "corrupt JSON");
        let mut value = serde_json::to_value(session()).unwrap();
        value["version"] = 2.into();
        rewrite(value.to_string());
        assert_eq!(load(home.path()), None, "another version");
        for field in ["origin", "environmentId", "accessToken"] {
            let mut value = serde_json::to_value(session()).unwrap();
            value[field] = " ".into();
            rewrite(value.to_string());
            assert_eq!(load(home.path()), None, "empty {field}");
        }
        let mut value = serde_json::to_value(session()).unwrap();
        value["origin"] = "https://example.com".into();
        rewrite(value.to_string());
        assert_eq!(
            load(home.path()),
            None,
            "an origin this client cannot reach"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_session_is_owner_only_and_a_loose_one_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join("state");
        save(&state, &session()).unwrap();
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&path(&state)), 0o600);
        for loose in [0o640, 0o604, 0o660] {
            std::fs::set_permissions(path(&state), std::fs::Permissions::from_mode(loose)).unwrap();
            assert_eq!(load(&state), None, "mode {loose:o}");
        }
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
        save(&state, &session()).unwrap();
        assert_eq!(mode(&state), 0o700, "a save tightens the directory");
        assert_eq!(mode(&path(&state)), 0o600, "and replaces the loose file");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed() {
        let home = tempfile::tempdir().unwrap();
        let real = home.path().join("real");
        save(&real, &session()).unwrap();

        let linked_file = home.path().join("linked-file");
        std::fs::create_dir(&linked_file).unwrap();
        std::os::unix::fs::symlink(path(&real), path(&linked_file)).unwrap();
        assert_eq!(load(&linked_file), None, "a symlinked file");
        assert!(save(&linked_file, &session()).is_err());
        assert!(
            std::fs::symlink_metadata(path(&linked_file))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link is left alone"
        );

        let linked_dir = home.path().join("linked-dir");
        std::os::unix::fs::symlink(&real, &linked_dir).unwrap();
        assert_eq!(load(&linked_dir), None, "a symlinked state directory");
        assert!(save(&linked_dir, &session()).is_err());
        assert_eq!(load(&real), Some(session()), "the target is untouched");
    }
}
