//! `t3 update`: compares this build against the rolling `nightly-rust` release manifest and
//! verifies downloaded release tarballs against the manifest's SHA-256 digests.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, LengthLimitError, Limited};
use hyper::header::{ACCEPT, CONTENT_LENGTH, LOCATION, USER_AGENT};
use hyper::{Request, StatusCode, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Where the nightly workflow publishes the manifest.
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/OmarAlex24/t3code/releases/download/nightly-rust/release-manifest.json";
/// The largest manifest accepted; a real one is a few KiB.
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// How long the whole fetch, redirects included, may take by default.
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;
/// The commit this binary was built from (`T3_BUILD_COMMIT`, else `git rev-parse HEAD`).
pub const BUILD_COMMIT: &str = env!("T3_BUILD_COMMIT");
/// The target triple this binary was built for.
pub const BUILD_TARGET: &str = env!("T3_BUILD_TARGET");
/// GitHub release downloads redirect once to their storage host.
const MAX_REDIRECTS: usize = 5;

/// The arguments of `t3 update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateArgs {
    /// The `release-manifest.json` to compare against.
    pub manifest_url: String,
    /// The fetch deadline, redirects and body included.
    pub timeout_ms: u64,
    /// Whether to print the result as JSON.
    pub json: bool,
    /// A downloaded release file to verify instead of reporting the update status.
    pub verify: Option<PathBuf>,
    /// The target triple to accept when verifying, overriding the build target.
    pub target: Option<String>,
}

/// `release-manifest.json`, as the nightly workflow writes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    /// The release tag, `nightly-rust`.
    #[serde(default)]
    pub channel: Option<String>,
    /// The nightly version string.
    pub version: String,
    /// The commit the release was built from.
    pub commit: String,
    /// When the release was built (RFC 3339).
    pub built_at: String,
    /// One tarball per target.
    pub assets: Vec<ReleaseAsset>,
}

/// One downloadable tarball of a release.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAsset {
    /// The target triple the tarball's binaries run on.
    pub target: String,
    /// The file name.
    pub name: String,
    /// The download URL.
    pub url: String,
    /// The lowercase hex SHA-256 of the file.
    pub sha256: String,
    /// The size in bytes, when known.
    #[serde(default)]
    pub size: Option<u64>,
}

/// Why `t3 update` failed.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// The manifest URL is not a valid http(s) URL.
    #[error("invalid manifest URL {url}: {reason}")]
    InvalidUrl {
        /// The URL as given or redirected to.
        url: String,
        /// What is wrong with it.
        reason: String,
    },
    /// The connection or request failed.
    #[error("could not fetch {url}: {reason}")]
    Fetch {
        /// The URL being fetched.
        url: String,
        /// The transport error.
        reason: String,
    },
    /// The fetch did not finish within the deadline.
    #[error("timed out after {0} ms fetching the release manifest")]
    Timeout(u64),
    /// The server answered with a non-success status.
    #[error("release manifest request returned HTTP {status} from {url}")]
    Status {
        /// The final URL.
        url: String,
        /// The HTTP status code.
        status: u16,
    },
    /// The manifest body exceeded [`MAX_MANIFEST_BYTES`].
    #[error("release manifest is larger than {limit} bytes")]
    TooLarge {
        /// The byte limit.
        limit: usize,
    },
    /// The body is not a release manifest.
    #[error("release manifest is not valid: {0}")]
    InvalidManifest(String),
    /// More redirects than [`MAX_REDIRECTS`].
    #[error("too many redirects fetching the release manifest")]
    TooManyRedirects,
    /// The file to verify could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The read error.
        source: std::io::Error,
    },
    /// The manifest lists no asset with the file's name.
    #[error("release {version} has no asset named {name}")]
    UnknownAsset {
        /// The manifest version.
        version: String,
        /// The file name looked up.
        name: String,
    },
    /// The file's digest differs from the manifest's.
    #[error("SHA-256 mismatch for {name}: expected {expected}, got {actual}")]
    DigestMismatch {
        /// The file name.
        name: String,
        /// The manifest digest.
        expected: String,
        /// The file's digest.
        actual: String,
    },
    /// The file's size differs from the manifest's.
    #[error("size mismatch for {path}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        /// The file.
        path: PathBuf,
        /// The manifest size.
        expected: u64,
        /// The file size.
        actual: u64,
    },
    /// The matched asset is not for the target being verified.
    #[error("target mismatch for {name}: asset targets {asset_target}, expected {expected_target}")]
    TargetMismatch {
        /// The file name.
        name: String,
        /// The manifest asset target.
        asset_target: String,
        /// The target accepted for this verification.
        expected_target: String,
    },
    /// The async runtime could not start.
    #[error("failed to start the async runtime: {0}")]
    Runtime(std::io::Error),
}

/// Runs `t3 update`: fetches the manifest, then reports the update status or verifies a file.
///
/// # Errors
/// [`UpdateError`] when the manifest cannot be fetched or parsed, or a verified file mismatches.
pub fn run(args: &UpdateArgs) -> Result<(), UpdateError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(UpdateError::Runtime)?;
    let manifest = runtime.block_on(fetch_manifest(
        &args.manifest_url,
        Duration::from_millis(args.timeout_ms),
    ))?;
    match &args.verify {
        Some(path) => {
            let target = args.target.as_deref().unwrap_or(BUILD_TARGET);
            let asset = verify_release_file(&manifest, path, target)?;
            if args.json {
                print_json(&serde_json::json!({
                    "verified": true,
                    "name": asset.name,
                    "sha256": asset.sha256,
                    "target": asset.target,
                    "version": manifest.version,
                }));
            } else {
                println!(
                    "ok {} sha256 {} target {}",
                    asset.name, asset.sha256, asset.target
                );
            }
        }
        None => report_status(&manifest, &args.manifest_url, args.json),
    }
    Ok(())
}

fn report_status(manifest: &ReleaseManifest, manifest_url: &str, json: bool) {
    let up_to_date = BUILD_COMMIT.eq_ignore_ascii_case(manifest.commit.trim());
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.target == BUILD_TARGET);
    if json {
        print_json(&serde_json::json!({
            "status": if up_to_date { "up-to-date" } else { "update-available" },
            "current": {
                "version": t3_server::SERVER_VERSION,
                "commit": BUILD_COMMIT,
                "target": BUILD_TARGET,
            },
            "latest": {
                "version": manifest.version,
                "commit": manifest.commit,
                "builtAt": manifest.built_at,
            },
            "asset": asset,
            "manifestUrl": manifest_url,
        }));
        return;
    }
    println!(
        "current  {} ({}) {BUILD_TARGET}",
        t3_server::SERVER_VERSION,
        short(BUILD_COMMIT)
    );
    println!(
        "latest   {} ({}) built {}",
        manifest.version,
        short(&manifest.commit),
        manifest.built_at
    );
    if up_to_date {
        println!("Up to date.");
        return;
    }
    println!("Update available.");
    match asset {
        Some(asset) => {
            println!("  download  {}", asset.url);
            println!("  sha256    {}", asset.sha256);
            println!("  verify    t3 update --verify {}", asset.name);
        }
        None => println!("  no build for {BUILD_TARGET} in this release"),
    }
}

fn short(commit: &str) -> &str {
    commit.get(..10).unwrap_or(commit)
}

fn print_json(value: &serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

/// Fetches and parses the manifest, following redirects, within `timeout`.
///
/// # Errors
/// [`UpdateError`] on a bad URL, transport error, timeout, non-2xx status, oversized or invalid body.
pub async fn fetch_manifest(url: &str, timeout: Duration) -> Result<ReleaseManifest, UpdateError> {
    let deadline_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let body = tokio::time::timeout(timeout, fetch_limited(url))
        .await
        .map_err(|_| UpdateError::Timeout(deadline_ms))??;
    let manifest: ReleaseManifest = serde_json::from_slice(&body)
        .map_err(|error| UpdateError::InvalidManifest(error.to_string()))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

async fn fetch_limited(url: &str) -> Result<Bytes, UpdateError> {
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .build();
    let client = Client::builder(TokioExecutor::new()).build::<_, Empty<Bytes>>(connector);
    let mut current = parse_url(url)?;
    let mut https_seen = current.scheme() == "https";
    for _ in 0..=MAX_REDIRECTS {
        let uri: Uri = current
            .as_str()
            .parse()
            .map_err(|error: hyper::http::uri::InvalidUri| invalid_url(&current, error))?;
        let request = Request::get(uri)
            .header(USER_AGENT, concat!("t3-cli/", env!("CARGO_PKG_VERSION")))
            .header(ACCEPT, "application/json, application/octet-stream")
            .body(Empty::new())
            .map_err(|error| invalid_url(&current, error))?;
        let response = client
            .request(request)
            .await
            .map_err(|error| UpdateError::Fetch {
                url: redacted_url(&current),
                reason: error.to_string(),
            })?;
        let status = response.status();
        if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| UpdateError::Status {
                    url: redacted_url(&current),
                    status: status.as_u16(),
                })?;
            let (next, seen) = redirect_target(&current, location, https_seen)?;
            current = next;
            https_seen = seen;
            continue;
        }
        if !status.is_success() {
            return Err(UpdateError::Status {
                url: redacted_url(&current),
                status: status.as_u16(),
            });
        }
        let declared = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        if declared.is_some_and(|length| length > MAX_MANIFEST_BYTES as u64) {
            return Err(UpdateError::TooLarge {
                limit: MAX_MANIFEST_BYTES,
            });
        }
        let collected = Limited::new(response.into_body(), MAX_MANIFEST_BYTES)
            .collect()
            .await
            .map_err(|error| {
                if error.downcast_ref::<LengthLimitError>().is_some() {
                    UpdateError::TooLarge {
                        limit: MAX_MANIFEST_BYTES,
                    }
                } else {
                    UpdateError::Fetch {
                        url: redacted_url(&current),
                        reason: error.to_string(),
                    }
                }
            })?;
        return Ok(collected.to_bytes());
    }
    Err(UpdateError::TooManyRedirects)
}

fn redirect_target(
    current: &url::Url,
    location: &str,
    https_seen: bool,
) -> Result<(url::Url, bool), UpdateError> {
    let next = current
        .join(location)
        .map_err(|error| invalid_url(current, error))?;
    validate_url(&next)?;
    if https_seen && next.scheme() != "https" {
        return Err(invalid_url(
            &next,
            "redirect downgraded from https to plaintext http",
        ));
    }
    let https_seen = https_seen || next.scheme() == "https";
    Ok((next, https_seen))
}

fn parse_url(raw: &str) -> Result<url::Url, UpdateError> {
    let parsed = url::Url::parse(raw).map_err(|error| UpdateError::InvalidUrl {
        url: redact_userinfo_text(raw),
        reason: error.to_string(),
    })?;
    validate_url(&parsed)?;
    Ok(parsed)
}

fn validate_url(url: &url::Url) -> Result<(), UpdateError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid_url(url, "only http and https are supported"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid_url(url, "URL userinfo is not supported"));
    }
    Ok(())
}

fn invalid_url(url: &url::Url, reason: impl std::fmt::Display) -> UpdateError {
    UpdateError::InvalidUrl {
        url: redacted_url(url),
        reason: reason.to_string(),
    }
}

fn redacted_url(url: &url::Url) -> String {
    let mut redacted = url.clone();
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.to_string()
}

fn redact_userinfo_text(raw: &str) -> String {
    if let Ok(parsed) = url::Url::parse(raw) {
        return redacted_url(&parsed);
    }
    if raw.contains('@') {
        "<redacted URL>".to_owned()
    } else {
        raw.to_owned()
    }
}

#[cfg(unix)]
fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(path)
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// The SHA-256 of the regular file at `path`, optionally capped and checked against `expected_size`.
///
/// # Errors
/// [`UpdateError::Io`] when the file cannot be read.
fn sha256_file(path: &Path, expected_size: Option<u64>) -> Result<[u8; 32], UpdateError> {
    let io = |source| UpdateError::Io {
        path: path.to_owned(),
        source,
    };
    let mut file = open_file(path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        )));
    }
    if let Some(expected) = expected_size {
        let actual = metadata.len();
        if actual != expected {
            return Err(UpdateError::SizeMismatch {
                path: path.to_owned(),
                expected,
                actual,
            });
        }
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut remaining = expected_size.unwrap_or(u64::MAX);
    let mut total = 0_u64;
    loop {
        if remaining == 0 {
            break;
        }
        let capacity = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let read = file.read(&mut buffer[..capacity]).map_err(io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total += read as u64;
        remaining = remaining.saturating_sub(read as u64);
    }
    if let Some(expected) = expected_size
        && total != expected
    {
        return Err(UpdateError::SizeMismatch {
            path: path.to_owned(),
            expected,
            actual: total,
        });
    }
    Ok(hasher.finalize().into())
}

/// Checks the file at `path` against the manifest asset of the same file name.
///
/// # Errors
/// [`UpdateError`] when the file is unreadable, not in the manifest, or its digest differs.
pub fn verify_release_file<'a>(
    manifest: &'a ReleaseManifest,
    path: &Path,
    expected_target: &str,
) -> Result<&'a ReleaseAsset, UpdateError> {
    validate_manifest(manifest)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .ok_or_else(|| UpdateError::UnknownAsset {
            version: manifest.version.clone(),
            name: name.clone(),
        })?;
    if asset.target != expected_target {
        return Err(UpdateError::TargetMismatch {
            name,
            asset_target: asset.target.clone(),
            expected_target: expected_target.to_owned(),
        });
    }
    let actual = sha256_file(path, asset.size)?;
    let expected = hex::decode(&asset.sha256).map_err(|error| {
        UpdateError::InvalidManifest(format!(
            "asset {} sha256 is not valid lowercase hex: {error}",
            asset.name
        ))
    })?;
    let matches: bool = expected.as_slice().ct_eq(actual.as_slice()).into();
    if matches {
        Ok(asset)
    } else {
        Err(UpdateError::DigestMismatch {
            name,
            expected: asset.sha256.clone(),
            actual: hex::encode(actual),
        })
    }
}

fn validate_manifest(manifest: &ReleaseManifest) -> Result<(), UpdateError> {
    for asset in &manifest.assets {
        if !is_lowercase_sha256(&asset.sha256) {
            return Err(UpdateError::InvalidManifest(format!(
                "asset {} sha256 must be exactly 64 lowercase ASCII hex characters",
                asset.name
            )));
        }
    }
    Ok(())
}

fn is_lowercase_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_redirects_to_http_are_rejected() {
        let current = url::Url::parse("https://example.com/release-manifest.json")
            .expect("case parse https url");
        let error = match redirect_target(&current, "http://example.com/manifest.json", true) {
            Err(error) => error,
            Ok((next, _)) => panic!("case downgrade unexpectedly accepted: {next}"),
        };
        assert!(
            error
                .to_string()
                .contains("redirect downgraded from https to plaintext http"),
            "error: {error}"
        );
    }

    #[test]
    fn upgrading_to_https_makes_later_downgrades_fail() {
        let current = url::Url::parse("http://example.com/start").expect("case parse http url");
        let (secure, https_seen) = redirect_target(&current, "https://example.com/next", false)
            .expect("case upgrade redirect");
        assert!(https_seen, "case upgrade marks https as seen");
        assert!(
            redirect_target(&secure, "http://example.com/final", https_seen).is_err(),
            "case later downgrade rejected"
        );
    }

    #[test]
    fn userinfo_urls_are_rejected_without_echoing_credentials() {
        let error = match parse_url("https://user:pass@example.com/manifest.json") {
            Err(error) => error,
            Ok(url) => panic!("case userinfo unexpectedly accepted: {url}"),
        };
        let text = error.to_string();
        assert!(text.contains("userinfo"), "error: {text}");
        assert!(!text.contains("user:pass"), "error: {text}");
        assert!(!text.contains("pass@"), "error: {text}");
    }
}
