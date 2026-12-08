//! The `t3` command line (`apps/server/src/binCli.ts`): server flags and subcommands.

use std::path::PathBuf;

use t3_contracts::auth::AuthEnvironmentScope;

use crate::update::{DEFAULT_MANIFEST_URL, DEFAULT_TIMEOUT_MS, UpdateArgs};

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    /// Run the server with these `t3-server` arguments.
    Serve(Vec<String>),
    /// Print the server version and exit.
    Version,
    /// Issue a pairing credential against a T3 home and print it.
    Pair(PairArgs),
    /// Issue a bearer session against a T3 home and print it.
    AuthSessionIssue(SessionIssueArgs),
    /// Issue a pairing credential against a T3 home and print it.
    AuthPairingCreate(PairingCreateArgs),
    /// List the active pairing credentials of a T3 home.
    AuthPairingList(PairingListArgs),
    /// Revoke one pairing credential of a T3 home.
    AuthPairingRevoke(PairingRevokeArgs),
    /// Compare this build against the nightly release, or verify a downloaded tarball.
    Update(UpdateArgs),
    /// Open the native desktop app (`t3-ui-rune`) with these arguments.
    Ui(Vec<String>),
}

/// The arguments of `t3 pair`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairArgs {
    /// The T3 home to issue against.
    pub t3_home: PathBuf,
    /// The base URL the pair link points at, when given.
    pub base_url: Option<String>,
    /// The `--ttl` text, when given.
    pub ttl: Option<String>,
    /// The `--label` text, when given.
    pub label: Option<String>,
}

/// The arguments of `t3 auth session issue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIssueArgs {
    /// The T3 home to issue against.
    pub t3_home: PathBuf,
    /// The `--scope` values, in the order given; empty means the standard scopes.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// The `--ttl` text, when given.
    pub ttl: Option<String>,
    /// The `--label` text, when given.
    pub label: Option<String>,
    /// The `--subject` text, when given.
    pub subject: Option<String>,
    /// Whether `--token-only` printed the bare token.
    pub token_only: bool,
    /// Whether `--json` printed the issued session as JSON.
    pub json: bool,
}

/// The arguments of `t3 auth pairing create`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCreateArgs {
    /// The T3 home to issue against.
    pub t3_home: PathBuf,
    /// The `--scope` values, in the order given; empty means the standard scopes.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// The `--ttl` text, when given.
    pub ttl: Option<String>,
    /// The `--label` text, when given.
    pub label: Option<String>,
    /// The base URL the pair link points at, when given.
    pub base_url: Option<String>,
    /// Whether `--json` printed the credential as JSON.
    pub json: bool,
}

/// The arguments of `t3 auth pairing list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingListArgs {
    /// The T3 home to list against.
    pub t3_home: PathBuf,
    /// Whether `--json` printed the list as JSON.
    pub json: bool,
}

/// The arguments of `t3 auth pairing revoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRevokeArgs {
    /// The T3 home to revoke against.
    pub t3_home: PathBuf,
    /// The pairing credential id to revoke.
    pub id: String,
}

/// Why the command line was refused.
#[derive(Debug, thiserror::Error)]
pub enum ArgsError {
    /// A flag was missing, unknown or malformed.
    #[error("{message}")]
    Usage {
        /// The message printed before the usage text.
        message: String,
    },
}

impl ArgsError {
    fn usage(message: impl Into<String>) -> Self {
        Self::Usage {
            message: message.into(),
        }
    }
}

/// The usage text the CLI prints after an [`ArgsError`].
#[must_use]
pub fn usage() -> String {
    [
        "usage: t3                     start T3 Code here and print a link to open it",
        "       t3 ui [app flags]      open the native desktop app (t3-ui-rune --help)",
        "       t3 [--version]",
        "       t3 pair [--t3-home <dir>] [--base-url <url>] [--ttl <ttl>] [--label <label>]",
        "       t3 auth session issue [--t3-home <dir>] [--scope <scope>] [--ttl <ttl>] \
[--label <label>] [--subject <subject>] [--token-only] [--json]",
        "       t3 auth pairing create [--t3-home <dir>] [--scope <scope>] [--ttl <ttl>] \
[--label <label>] [--base-url <url>] [--json]",
        "       t3 auth pairing list [--t3-home <dir>] [--json]",
        "       t3 auth pairing revoke <id> [--t3-home <dir>]",
        "       t3 update [--check] [--manifest-url <url>] [--timeout-ms <ms>] [--json] \
[--verify <file>] [--target <triple>]",
        "       t3 [--host <host>] [--port <port>] [--t3-home <dir>] [--web-dist <dir>]",
    ]
    .join("\n")
}

/// Parses `args` (without the program name).
///
/// # Errors
/// [`ArgsError`] when a flag is missing, unknown or malformed.
pub fn parse(args: Vec<String>) -> Result<Invocation, ArgsError> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Invocation::Serve(Vec::new()));
    };
    match first.as_str() {
        "--version" => Ok(Invocation::Version),
        "pair" => Ok(Invocation::Pair(parse_pair(Cursor::new(args))?)),
        "auth" => parse_auth(Cursor::new(args)),
        "update" => Ok(Invocation::Update(parse_update(Cursor::new(args))?)),
        "ui" => Ok(Invocation::Ui(args.collect())),
        _ => {
            let mut server_args = vec![first];
            server_args.extend(args);
            Ok(Invocation::Serve(normalize_serve_args(server_args)))
        }
    }
}

/// The remaining arguments of one subcommand.
struct Cursor {
    args: std::vec::IntoIter<String>,
}

impl Cursor {
    fn new(args: std::vec::IntoIter<String>) -> Self {
        Self { args }
    }

    fn value(&mut self, flag: &str) -> Result<String, ArgsError> {
        self.args
            .next()
            .ok_or_else(|| ArgsError::usage(format!("missing value for {flag}")))
    }
}

/// Maps the TS `--home` / `--base-dir` aliases onto the server's `--t3-home` flag.
fn normalize_serve_args(args: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::with_capacity(args.len());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--home" || arg == "--base-dir" {
            normalized.push("--t3-home".to_owned());
            if let Some(value) = args.next() {
                normalized.push(value);
            }
            continue;
        }
        let aliased = ["--home=", "--base-dir="]
            .iter()
            .find_map(|prefix| arg.strip_prefix(prefix));
        match aliased {
            Some(value) => {
                normalized.push("--t3-home".to_owned());
                normalized.push((*value).to_owned());
            }
            None => normalized.push(arg),
        }
    }
    normalized
}

/// The server flags `t3` adds when the command line leaves them out: the state directory (unless
/// a desktop bootstrap envelope names it) and the web build to serve, when one was found.
#[must_use]
pub fn with_serve_defaults(
    mut args: Vec<String>,
    t3_home: Option<PathBuf>,
    web_dist: Option<PathBuf>,
) -> Vec<String> {
    let has = |flags: &[&str], args: &[String]| {
        args.iter().any(|arg| {
            flags
                .iter()
                .any(|flag| arg == flag || arg.starts_with(&format!("{flag}=")))
        })
    };
    let enveloped = has(&["--bootstrap-delivery", "--bootstrap-fd"], &args);
    if !enveloped
        && !has(&["--t3-home"], &args)
        && let Some(home) = t3_home
    {
        args.push("--t3-home".to_owned());
        args.push(home.display().to_string());
    }
    if !has(&["--web-dist"], &args)
        && let Some(dist) = web_dist
    {
        args.push("--web-dist".to_owned());
        args.push(dist.display().to_string());
    }
    args
}

/// The base dir `t3` serves and `t3 pair` discovers a server in when none is given: the same
/// directory the native app uses (`T3CODE_HOME`, else `~/.t3-rune`).
fn default_pair_home() -> Option<PathBuf> {
    t3_client_runtime::local_server::default_t3_home()
}

fn parse_pair(mut cursor: Cursor) -> Result<PairArgs, ArgsError> {
    let mut t3_home = None;
    let mut base_url = None;
    let mut ttl = None;
    let mut label = None;
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--t3-home" | "--home" | "--base-dir" => {
                t3_home = Some(PathBuf::from(cursor.value(&arg)?));
            }
            "--base-url" => base_url = Some(cursor.value("--base-url")?),
            "--ttl" => ttl = Some(cursor.value("--ttl")?),
            "--label" => label = Some(cursor.value("--label")?),
            other => return Err(ArgsError::usage(format!("unknown argument {other}"))),
        }
    }
    // An explicit base dir, else `T3CODE_HOME`, else `~/.t3-rune` (see `default_pair_home`).
    let Some(t3_home) = t3_home.or_else(default_pair_home) else {
        return Err(ArgsError::usage(
            "--t3-home is required when neither T3CODE_HOME nor HOME is set",
        ));
    };
    Ok(PairArgs {
        t3_home,
        base_url,
        ttl,
        label,
    })
}

fn parse_auth(mut cursor: Cursor) -> Result<Invocation, ArgsError> {
    match cursor.args.next().as_deref() {
        Some("session") => match cursor.args.next().as_deref() {
            Some("issue") => Ok(Invocation::AuthSessionIssue(parse_session_issue(cursor)?)),
            Some(other) => Err(ArgsError::usage(format!(
                "unknown auth session subcommand {other}"
            ))),
            None => Err(ArgsError::usage("auth session expects issue")),
        },
        Some("pairing") => match cursor.args.next().as_deref() {
            Some("create") => Ok(Invocation::AuthPairingCreate(parse_pairing_create(cursor)?)),
            Some("list") => Ok(Invocation::AuthPairingList(parse_pairing_list(cursor)?)),
            Some("revoke") => Ok(Invocation::AuthPairingRevoke(parse_pairing_revoke(cursor)?)),
            Some(other) => Err(ArgsError::usage(format!(
                "unknown auth pairing subcommand {other}"
            ))),
            None => Err(ArgsError::usage(
                "auth pairing expects create, list or revoke",
            )),
        },
        Some(other) => Err(ArgsError::usage(format!("unknown auth subcommand {other}"))),
        None => Err(ArgsError::usage("auth expects session or pairing")),
    }
}

fn parse_session_issue(mut cursor: Cursor) -> Result<SessionIssueArgs, ArgsError> {
    let mut t3_home = None;
    let mut scopes = Vec::new();
    let mut ttl = None;
    let mut label = None;
    let mut subject = None;
    let mut token_only = false;
    let mut json = false;
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--t3-home" | "--home" | "--base-dir" => {
                t3_home = Some(PathBuf::from(cursor.value(&arg)?));
            }
            "--scope" => scopes.push(parse_scope(&cursor.value("--scope")?)?),
            "--ttl" => ttl = Some(cursor.value("--ttl")?),
            "--label" => label = Some(cursor.value("--label")?),
            "--subject" => subject = Some(cursor.value("--subject")?),
            "--token-only" => token_only = true,
            "--json" => json = true,
            other => return Err(ArgsError::usage(format!("unknown argument {other}"))),
        }
    }
    let Some(t3_home) = t3_home else {
        return Err(ArgsError::usage("--t3-home is required"));
    };
    Ok(SessionIssueArgs {
        t3_home,
        scopes: dedup_scopes(scopes),
        ttl,
        label,
        subject,
        token_only,
        json,
    })
}

fn parse_pairing_create(mut cursor: Cursor) -> Result<PairingCreateArgs, ArgsError> {
    let mut t3_home = None;
    let mut scopes = Vec::new();
    let mut ttl = None;
    let mut label = None;
    let mut base_url = None;
    let mut json = false;
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--t3-home" | "--home" | "--base-dir" => {
                t3_home = Some(PathBuf::from(cursor.value(&arg)?));
            }
            "--scope" => scopes.push(parse_scope(&cursor.value("--scope")?)?),
            "--ttl" => ttl = Some(cursor.value("--ttl")?),
            "--label" => label = Some(cursor.value("--label")?),
            "--base-url" => base_url = Some(cursor.value("--base-url")?),
            "--json" => json = true,
            other => return Err(ArgsError::usage(format!("unknown argument {other}"))),
        }
    }
    let Some(t3_home) = t3_home else {
        return Err(ArgsError::usage("--t3-home is required"));
    };
    Ok(PairingCreateArgs {
        t3_home,
        scopes: dedup_scopes(scopes),
        ttl,
        label,
        base_url,
        json,
    })
}

fn parse_pairing_list(mut cursor: Cursor) -> Result<PairingListArgs, ArgsError> {
    let mut t3_home = None;
    let mut json = false;
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--t3-home" | "--home" | "--base-dir" => {
                t3_home = Some(PathBuf::from(cursor.value(&arg)?));
            }
            "--json" => json = true,
            other => return Err(ArgsError::usage(format!("unknown argument {other}"))),
        }
    }
    let Some(t3_home) = t3_home else {
        return Err(ArgsError::usage("--t3-home is required"));
    };
    Ok(PairingListArgs { t3_home, json })
}

fn parse_pairing_revoke(mut cursor: Cursor) -> Result<PairingRevokeArgs, ArgsError> {
    let mut t3_home = None;
    let mut id = None;
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--t3-home" | "--home" | "--base-dir" => {
                t3_home = Some(PathBuf::from(cursor.value(&arg)?));
            }
            other if other.starts_with("--") => {
                return Err(ArgsError::usage(format!("unknown argument {other}")));
            }
            other if id.is_none() => id = Some(other.to_owned()),
            other => {
                return Err(ArgsError::usage(format!(
                    "auth pairing revoke takes one id, got a second: {other}"
                )));
            }
        }
    }
    let Some(t3_home) = t3_home else {
        return Err(ArgsError::usage("--t3-home is required"));
    };
    let Some(id) = id else {
        return Err(ArgsError::usage(
            "auth pairing revoke expects the pairing credential id",
        ));
    };
    Ok(PairingRevokeArgs { t3_home, id })
}

fn parse_update(mut cursor: Cursor) -> Result<UpdateArgs, ArgsError> {
    let mut update = UpdateArgs {
        manifest_url: DEFAULT_MANIFEST_URL.to_owned(),
        timeout_ms: DEFAULT_TIMEOUT_MS,
        json: false,
        verify: None,
        target: None,
    };
    while let Some(arg) = cursor.args.next() {
        match arg.as_str() {
            "--check" => {}
            "--manifest-url" => update.manifest_url = cursor.value("--manifest-url")?,
            "--timeout-ms" => {
                update.timeout_ms = cursor
                    .value("--timeout-ms")?
                    .parse()
                    .ok()
                    .filter(|ms| *ms > 0)
                    .ok_or_else(|| ArgsError::usage("--timeout-ms expects a positive integer"))?;
            }
            "--json" => update.json = true,
            "--verify" => update.verify = Some(PathBuf::from(cursor.value("--verify")?)),
            "--target" => update.target = Some(cursor.value("--target")?),
            other => return Err(ArgsError::usage(format!("unknown argument {other}"))),
        }
    }
    Ok(update)
}

/// Parses one `--scope` value, TS `authScopesFlag`'s element schema.
fn parse_scope(raw: &str) -> Result<AuthEnvironmentScope, ArgsError> {
    serde_json::from_str::<AuthEnvironmentScope>(&format!("\"{raw}\""))
        .map_err(|_| ArgsError::usage(format!("unknown scope {raw}")))
}

/// Keeps the first occurrence of every scope, TS's deduped scope list.
fn dedup_scopes(scopes: Vec<AuthEnvironmentScope>) -> Vec<AuthEnvironmentScope> {
    let mut unique = Vec::with_capacity(scopes.len());
    for scope in scopes {
        if !unique.contains(&scope) {
            unique.push(scope);
        }
    }
    unique
}

/// Parses a `--ttl` text: the shorthand `5m`, or a full `<count> <unit>` phrase.
///
/// # Errors
/// [`ArgsError`] when the text is not a positive duration.
pub fn parse_ttl_ms(raw: &str) -> Result<i64, ArgsError> {
    let invalid = || ArgsError::usage(INVALID_DURATION_MESSAGE);
    let trimmed = raw.trim();
    let split = trimmed
        .char_indices()
        .find(|(_, character)| character.is_alphabetic())
        .map(|(index, _)| index);
    let (number_text, unit) = match split {
        Some(index) => (&trimmed[..index], &trimmed[index..]),
        None => (trimmed, ""),
    };
    let count: i64 = number_text.trim().parse().map_err(|_| invalid())?;
    if count <= 0 {
        return Err(invalid());
    }
    let unit_ms = match unit.to_ascii_lowercase().as_str() {
        "ms" | "millis" | "millisecond" | "milliseconds" => 1,
        "s" | "second" | "seconds" => 1_000,
        "m" | "minute" | "minutes" => 60_000,
        "h" | "hour" | "hours" => 3_600_000,
        "d" | "day" | "days" => 86_400_000,
        "w" | "week" | "weeks" => 604_800_000,
        _ => return Err(invalid()),
    };
    count
        .checked_mul(unit_ms)
        .filter(|total| *total > 0)
        .ok_or_else(invalid)
}

/// The invalid `--ttl` message, TS `DurationFromString`'s.
const INVALID_DURATION_MESSAGE: &str =
    "Invalid duration. Use values like 5m, 1h, 30d, or 15 minutes.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_serves_get_a_state_directory_and_the_web_build_but_never_over_given_flags() {
        let owned = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let home = Some(PathBuf::from("/h"));
        let web = Some(PathBuf::from("/w"));
        assert_eq!(
            with_serve_defaults(Vec::new(), home.clone(), web.clone()),
            owned(&["--t3-home", "/h", "--web-dist", "/w"]),
            "case zero arguments"
        );
        assert_eq!(
            with_serve_defaults(owned(&["--t3-home", "/mine"]), home.clone(), None),
            owned(&["--t3-home", "/mine"]),
            "case an explicit home"
        );
        assert_eq!(
            with_serve_defaults(
                owned(&["--bootstrap-delivery", "stdin"]),
                home.clone(),
                None
            ),
            owned(&["--bootstrap-delivery", "stdin"]),
            "case the envelope names the home"
        );
        assert_eq!(
            with_serve_defaults(owned(&["--web-dist=/x"]), None, web),
            owned(&["--web-dist=/x"]),
            "case an explicit web build"
        );
        assert!(
            matches!(parse_ok(&["ui", "--isolated"], "ui"), Invocation::Ui(args) if args == ["--isolated"]),
            "case t3 ui passes its flags on"
        );
    }

    /// Parses and asserts the invocation, with the case name in the message.
    fn parse_ok(args: &[&str], case: &str) -> Invocation {
        parse(args.iter().map(|arg| (*arg).to_owned()).collect())
            .unwrap_or_else(|error| panic!("case {case}: {error}"))
    }

    #[test]
    fn serve_invocations_keep_their_server_flags() {
        assert!(
            matches!(parse_ok(&[], "no arguments"), Invocation::Serve(server) if server.is_empty()),
            "case no arguments"
        );
        assert!(
            matches!(parse_ok(&["--version"], "--version"), Invocation::Version),
            "case --version"
        );
        let Invocation::Serve(server) = parse_ok(&["--port", "4000"], "serve flags") else {
            panic!("case serve flags");
        };
        assert_eq!(
            server,
            vec!["--port".to_owned(), "4000".to_owned()],
            "case serve flags"
        );
    }

    #[test]
    fn the_home_aliases_map_onto_t3_home() {
        let Invocation::Serve(server) =
            parse_ok(&["--home", "/tmp/a", "--base-dir=/tmp/b"], "home aliases")
        else {
            panic!("case home aliases");
        };
        assert_eq!(
            server,
            vec![
                "--t3-home".to_owned(),
                "/tmp/a".to_owned(),
                "--t3-home".to_owned(),
                "/tmp/b".to_owned(),
            ],
            "case home aliases"
        );
    }

    #[test]
    fn pair_and_auth_subcommands_parse_their_flags() {
        let Invocation::Pair(pair) = parse_ok(
            &[
                "pair",
                "--t3-home",
                "/tmp/home",
                "--base-url",
                "http://127.0.0.1:3773",
                "--ttl",
                "15 minutes",
                "--label",
                "laptop",
            ],
            "pair",
        ) else {
            panic!("case pair");
        };
        assert_eq!(pair.t3_home, PathBuf::from("/tmp/home"), "case pair");
        assert_eq!(pair.ttl.as_deref(), Some("15 minutes"), "case pair");
        assert_eq!(pair.label.as_deref(), Some("laptop"), "case pair");

        let Invocation::AuthSessionIssue(session) = parse_ok(
            &[
                "auth",
                "session",
                "issue",
                "--t3-home",
                "/tmp/home",
                "--scope",
                "orchestration:read",
                "--scope",
                "orchestration:read",
                "--token-only",
            ],
            "session issue",
        ) else {
            panic!("case session issue");
        };
        assert_eq!(
            session.scopes,
            vec![AuthEnvironmentScope::OrchestrationRead],
            "case session issue dedupes scopes"
        );
        assert!(session.token_only, "case session issue");

        let Invocation::AuthPairingRevoke(revoke) = parse_ok(
            &["auth", "pairing", "revoke", "abc", "--t3-home", "/tmp/home"],
            "revoke",
        ) else {
            panic!("case revoke");
        };
        assert_eq!(revoke.id, "abc", "case revoke");
        assert_eq!(revoke.t3_home, PathBuf::from("/tmp/home"), "case revoke");
    }

    #[test]
    fn malformed_subcommand_lines_are_usage_errors() {
        for (args, case) in [
            (vec!["auth"], "auth without a subcommand"),
            (vec!["auth", "pairing"], "pairing without a subcommand"),
            (vec!["auth", "pairing", "revoke"], "revoke without an id"),
            (
                vec!["auth", "pairing", "revoke", "a", "b"],
                "revoke with two ids",
            ),
            (vec!["auth", "session"], "session without issue"),
            (vec!["pair", "--ttl"], "pair with a dangling flag"),
            (
                vec!["update", "--timeout-ms", "0"],
                "update with a zero timeout",
            ),
            (vec!["update", "--nope"], "update with an unknown flag"),
            (
                vec!["auth", "session", "issue", "--scope", "nope:nope"],
                "unknown scope",
            ),
        ] {
            assert!(
                parse(args.into_iter().map(str::to_owned).collect()).is_err(),
                "case {case}: expected a usage error"
            );
        }
    }

    #[test]
    fn ttl_texts_parse_like_the_ts_duration() {
        for (raw, expected, case) in [
            ("5m", 300_000, "shorthand minutes"),
            ("1h", 3_600_000, "shorthand hours"),
            ("30d", 2_592_000_000, "shorthand days"),
            ("2w", 1_209_600_000, "shorthand weeks"),
            ("500ms", 500, "milliseconds"),
            ("15 minutes", 900_000, "full phrase"),
            ("90 seconds", 90_000, "full seconds phrase"),
        ] {
            assert_eq!(
                parse_ttl_ms(raw).unwrap_or_else(|error| panic!("case {case}: {error}")),
                expected,
                "case {case}"
            );
        }
        for (raw, case) in [
            ("", "empty"),
            ("abc", "no number"),
            ("0m", "zero"),
            ("-5m", "negative"),
            ("5x", "unknown unit"),
            ("5", "no unit"),
        ] {
            assert!(parse_ttl_ms(raw).is_err(), "case {case}: expected an error");
        }
    }
}
