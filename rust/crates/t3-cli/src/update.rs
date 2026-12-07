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
            let asset = verify_release_file(&manifest, path)?;
            if args.json {
                print_json(&serde_json::json!({
                    "verified": true,
                    "name": asset.name,
                    "sha256": asset.sha256,
                    "version": manifest.version,
                }));
            } else {
                println!("ok {} sha256 {}", asset.name, asset.sha256);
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
    serde_json::from_slice(&body).map_err(|error| UpdateError::InvalidManifest(error.to_string()))
}

async fn fetch_limited(url: &str) -> Result<Bytes, UpdateError> {
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .build();
    let client = Client::builder(TokioExecutor::new()).build::<_, Empty<Bytes>>(connector);
    let mut current = parse_url(url)?;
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
                url: current.to_string(),
                reason: error.to_string(),
            })?;
        let status = response.status();
        if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| UpdateError::Status {
                    url: current.to_string(),
                    status: status.as_u16(),
                })?;
            current = current
                .join(location)
                .map_err(|error| invalid_url(&current, error))?;
            if !matches!(current.scheme(), "http" | "https") {
                return Err(invalid_url(&current, "redirect left http(s)"));
            }
            continue;
        }
        if !status.is_success() {
            return Err(UpdateError::Status {
                url: current.to_string(),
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
                        url: current.to_string(),
                        reason: error.to_string(),
                    }
                }
            })?;
        return Ok(collected.to_bytes());
    }
    Err(UpdateError::TooManyRedirects)
}

fn parse_url(raw: &str) -> Result<url::Url, UpdateError> {
    let parsed = url::Url::parse(raw).map_err(|error| UpdateError::InvalidUrl {
        url: raw.to_owned(),
        reason: error.to_string(),
    })?;
    if matches!(parsed.scheme(), "http" | "https") {
        Ok(parsed)
    } else {
        Err(invalid_url(&parsed, "only http and https are supported"))
    }
}

fn invalid_url(url: &url::Url, reason: impl std::fmt::Display) -> UpdateError {
    UpdateError::InvalidUrl {
        url: url.to_string(),
        reason: reason.to_string(),
    }
}

/// The lowercase hex SHA-256 of the file at `path`.
///
/// # Errors
/// [`UpdateError::Io`] when the file cannot be read.
pub fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    let io = |source| UpdateError::Io {
        path: path.to_owned(),
        source,
    };
    let mut file = std::fs::File::open(path).map_err(io)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Checks the file at `path` against the manifest asset of the same file name.
///
/// # Errors
/// [`UpdateError`] when the file is unreadable, not in the manifest, or its digest differs.
pub fn verify_release_file<'a>(
    manifest: &'a ReleaseManifest,
    path: &Path,
) -> Result<&'a ReleaseAsset, UpdateError> {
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
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(asset.sha256.trim()) {
        Ok(asset)
    } else {
        Err(UpdateError::DigestMismatch {
            name,
            expected: asset.sha256.clone(),
            actual,
        })
    }
}
