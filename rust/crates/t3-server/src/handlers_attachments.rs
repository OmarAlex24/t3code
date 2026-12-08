//! Chat attachment uploads and serving: TS `AttachmentUpload`, `attachmentStore` and the
//! attachment part of `AssetAccess`.
//!
//! `attachments.createUploadUrl` signs a short-lived upload URL, `POST /api/attachments/upload/…`
//! stores exactly the bytes it names under `<stateDir>/attachments`, `assets.createUrl` signs a
//! read URL for an `attachment` resource, and `GET /api/assets/…` serves it. The signed URL is the
//! credential, as in TS: only an authenticated session with the method's scope can mint one, and
//! an image tag can't carry a bearer token. Not ported: byte ranges, image dimensions, MCP app
//! documents, document text extraction, and every other `assets.createUrl` resource except
//! `project-favicon`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::{Path as RoutePath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac as _};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use t3_contracts::assets::{AssetResource, AttachmentDisposition};
use t3_contracts::forward_compat::optional_key;
use t3_contracts::js::js_trim;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::fs_ops::{InternalPaths, is_server_internal_path};
use crate::handlers::ServerContext;

/// `attachments.createUploadUrl`.
pub const ATTACHMENTS_CREATE_UPLOAD_URL: &str = "attachments.createUploadUrl";
/// `attachments.delete`.
pub const ATTACHMENTS_DELETE: &str = "attachments.delete";
/// `assets.createUrl`.
pub const ASSETS_CREATE_URL: &str = "assets.createUrl";
/// TS `ATTACHMENT_UPLOAD_ROUTE_PREFIX`.
pub const ATTACHMENT_UPLOAD_ROUTE_PREFIX: &str = "/api/attachments/upload";
/// TS `ASSET_ROUTE_PREFIX`.
pub const ASSET_ROUTE_PREFIX: &str = "/api/assets";
/// TS `ATTACHMENT_UPLOAD_URL_TTL_MS`.
pub const ATTACHMENT_UPLOAD_URL_TTL_MS: i64 = 10 * 60_000;
/// TS `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// TS `PROVIDER_SEND_TURN_MAX_FILE_BYTES`.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

const ASSET_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
const HTML_ATTACHMENT_TOKEN_BUCKET_MS: i64 = 30 * 60 * 1000;
const PENDING_THREAD_SEGMENT: &str = "pending";
const SIGNING_KEY_FILE: &str = "asset-access-signing-key.bin";
const SIGNING_KEY_BYTES: usize = 32;
const SUPPORTED_IMAGE_MIME_TYPES: [&str; 4] =
    ["image/gif", "image/jpeg", "image/png", "image/webp"];
/// TS `ATTACHMENT_FILENAME_EXTENSIONS`, in its lookup order.
const ATTACHMENT_FILENAME_EXTENSIONS: [&str; 13] = [
    ".avif", ".bmp", ".gif", ".heic", ".heif", ".ico", ".jpeg", ".jpg", ".png", ".svg", ".tiff",
    ".webp", ".bin",
];
const SVG_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";
const HTML_CONTENT_SECURITY_POLICY: &str =
    "sandbox allow-scripts allow-forms allow-popups allow-downloads";
const DOWNLOAD_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";

/// TS `ATTACHMENT_ID_PATTERN`: `<thread segment>-<uuid>[-<extension>]`, case-insensitive.
static ATTACHMENT_ID: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        "(?i)^([a-z0-9_]+(?:-[a-z0-9_]+)*)-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-([a-z0-9]{1,10}))?$",
    )
    .expect("the attachment id pattern compiles")
});
static MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^[A-Za-z0-9_!#$&^.+-]+/[A-Za-z0-9_!#$&^.+-]+$")
        .expect("the MIME type pattern compiles")
});
static XML_DOCUMENT_MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(?:/xml(?:$|-)|\+xml$)").expect("the XML MIME pattern compiles")
});
static VIDEO_MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^video/[A-Za-z0-9_!#$&^.+-]+$")
        .expect("the video MIME pattern compiles")
});

/// Registers the attachment and asset RPCs.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let upload_ctx = Arc::clone(ctx);
    let delete_ctx = Arc::clone(ctx);
    let asset_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            ATTACHMENTS_CREATE_UPLOAD_URL,
            move |_context, input: UploadUrlInput| {
                let ctx = Arc::clone(&upload_ctx);
                async move { blocking(move || create_upload_url(&ctx, &input)).await }
            },
        )
        .typed_unary(ATTACHMENTS_DELETE, move |_context, input: DeleteInput| {
            let ctx = Arc::clone(&delete_ctx);
            async move {
                blocking(move || {
                    delete_pending(&ctx, &input.attachment_id);
                    Ok(Value::Null)
                })
                .await
            }
        })
        .typed_unary(ASSETS_CREATE_URL, move |_context, input: AssetUrlInput| {
            let ctx = Arc::clone(&asset_ctx);
            async move {
                if let AssetResource::ProjectFavicon { cwd, .. } = &input.resource {
                    return create_project_favicon_url(&ctx, &input.resource, cwd.as_str()).await;
                }
                blocking(move || create_asset_url(&ctx, &input.resource)).await
            }
        })
}

/// The upload and asset HTTP routes.
pub fn routes(ctx: Arc<ServerContext>) -> axum::Router {
    axum::Router::new()
        .route(
            &format!("{ATTACHMENT_UPLOAD_ROUTE_PREFIX}/{{token}}"),
            axum::routing::post(upload),
        )
        .route(
            &format!("{ASSET_ROUTE_PREFIX}/{{token}}/{{*name}}"),
            axum::routing::get(serve_asset),
        )
        .with_state(ctx)
}

async fn blocking<F>(work: F) -> Result<Value, RpcFailure>
where
    F: FnOnce() -> Result<Value, RpcFailure> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| RpcFailure::Die(json!({ "message": error.to_string() })))?
}

fn attachments_dir(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("attachments")
}

// ── Payloads ─────────────────────────────────────────────────────────

/// TS `AttachmentCreateUploadUrlInput`: an image of a supported type, or any file.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(try_from = "RawUploadUrlInput")]
pub struct UploadUrlInput {
    file: bool,
    name: String,
    mime_type: String,
    size_bytes: u64,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUploadUrlInput {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "optional_key::deserialize"
    )]
    kind: Option<String>,
    name: String,
    mime_type: String,
    size_bytes: u64,
}

impl TryFrom<RawUploadUrlInput> for UploadUrlInput {
    type Error = String;

    fn try_from(raw: RawUploadUrlInput) -> Result<Self, Self::Error> {
        let file = match raw.kind.as_deref() {
            None | Some("image") => false,
            Some("file") => true,
            Some(other) => return Err(format!("unknown attachment type {other:?}")),
        };
        trimmed_non_empty(&raw.name, 255, "name")?;
        let limit = if file {
            trimmed_non_empty(&raw.mime_type, 100, "mimeType")?;
            MAX_FILE_BYTES
        } else {
            if !SUPPORTED_IMAGE_MIME_TYPES.contains(&raw.mime_type.as_str()) {
                return Err(format!("unsupported image type {:?}", raw.mime_type));
            }
            MAX_IMAGE_BYTES
        };
        if raw.size_bytes == 0 || raw.size_bytes > limit {
            return Err(format!("sizeBytes must be between 1 and {limit}"));
        }
        Ok(Self {
            file,
            name: raw.name,
            mime_type: raw.mime_type,
            size_bytes: raw.size_bytes,
        })
    }
}

/// TS `AttachmentDeleteInput`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(try_from = "RawDeleteInput")]
pub struct DeleteInput {
    attachment_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDeleteInput {
    attachment_id: String,
}

impl TryFrom<RawDeleteInput> for DeleteInput {
    type Error = String;

    fn try_from(raw: RawDeleteInput) -> Result<Self, Self::Error> {
        trimmed_non_empty(&raw.attachment_id, 256, "attachmentId")?;
        Ok(Self {
            attachment_id: raw.attachment_id,
        })
    }
}

/// TS `AssetCreateUrlInput`; only the `attachment` resource is served.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct AssetUrlInput {
    resource: AssetResource,
}

fn trimmed_non_empty(value: &str, max_chars: usize, field: &str) -> Result<(), String> {
    if value.is_empty() || js_trim(value) != value || value.chars().count() > max_chars {
        return Err(format!(
            "{field} must be a trimmed, non-empty string of at most {max_chars} characters"
        ));
    }
    Ok(())
}

// ── Signing ──────────────────────────────────────────────────────────

const SIGNING_KEY_LOCK_FILE: &str = "asset-access-signing-key.lock";

enum StoredSigningKey {
    Missing,
    Empty,
    Invalid(usize),
    Key([u8; SIGNING_KEY_BYTES]),
}

fn read_stored_signing_key(path: &Path) -> std::io::Result<StoredSigningKey> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StoredSigningKey::Missing);
        }
        Err(error) => return Err(error),
    };
    if bytes.is_empty() {
        return Ok(StoredSigningKey::Empty);
    }
    if bytes.len() != SIGNING_KEY_BYTES {
        return Ok(StoredSigningKey::Invalid(bytes.len()));
    }
    let mut key = [0u8; SIGNING_KEY_BYTES];
    key.copy_from_slice(&bytes);
    Ok(StoredSigningKey::Key(key))
}

fn create_secrets_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn sync_directory(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

/// Writes a candidate key beside the final path, then atomically publishes it with a hard link.
/// `Ok(false)` means another process won the publish race.
fn write_signing_key_candidate(
    dir: &Path,
    path: &Path,
    key: &[u8; SIGNING_KEY_BYTES],
) -> std::io::Result<bool> {
    for _ in 0..4 {
        let temp = dir.join(format!(".{SIGNING_KEY_FILE}.{}.tmp", new_uuid()?));
        let write = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&temp)?;
            file.write_all(key)?;
            file.sync_all()?;
            drop(file);
            std::fs::hard_link(&temp, path)
        })();
        let cleanup = std::fs::remove_file(&temp);
        match write {
            Ok(()) => {
                cleanup?;
                sync_directory(dir)?;
                return Ok(true);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // The temp name itself collided only after a crash; try a fresh random name when
                // the final path is still absent. Usually this is the publish race's winner.
                if path.exists() {
                    let _ = cleanup;
                    return Ok(false);
                }
            }
            Err(error) => {
                let _ = cleanup;
                return Err(error);
            }
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free signing-key temporary file name",
    ))
}

fn load_or_create_signing_key(state_dir: &Path) -> std::io::Result<[u8; SIGNING_KEY_BYTES]> {
    let dir = crate::auth::secrets_dir(state_dir);
    create_secrets_dir(&dir)?;
    let path = dir.join(SIGNING_KEY_FILE);
    let lock_path = dir.join(SIGNING_KEY_LOCK_FILE);
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock_file = options.open(&lock_path)?;
    let _lock = nix::fcntl::Flock::lock(lock_file, nix::fcntl::FlockArg::LockExclusive)
        .map_err(|(_, error)| std::io::Error::other(error.to_string()))?;

    for _ in 0..2 {
        match read_stored_signing_key(&path)? {
            StoredSigningKey::Key(key) => return Ok(key),
            StoredSigningKey::Invalid(length) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "{} holds {length} bytes, not {SIGNING_KEY_BYTES}",
                        path.display()
                    ),
                ));
            }
            StoredSigningKey::Empty => match std::fs::remove_file(&path) {
                Ok(()) | Err(_) => {}
            },
            StoredSigningKey::Missing => {}
        }

        let mut key = [0u8; SIGNING_KEY_BYTES];
        getrandom::fill(&mut key).map_err(|error| std::io::Error::other(error.to_string()))?;
        if write_signing_key_candidate(&dir, &path, &key)? {
            return Ok(key);
        }
        // The winner is read on the next loop turn. The lock makes this path external-only, but
        // reading it is still the correct hard-link race recovery.
    }
    match read_stored_signing_key(&path)? {
        StoredSigningKey::Key(key) => Ok(key),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} could not be repaired", path.display()),
        )),
    }
}

/// The `asset-access-signing-key` TS `ServerSecretStore` keeps, created on first use and cached
/// in the server context afterwards.
fn signing_key(ctx: &ServerContext) -> std::io::Result<[u8; SIGNING_KEY_BYTES]> {
    if let Some(key) = ctx.asset_signing_key.get() {
        return Ok(*key);
    }
    let key = load_or_create_signing_key(&ctx.paths.state_dir)?;
    let _ = ctx.asset_signing_key.set(key);
    Ok(ctx.asset_signing_key.get().copied().unwrap_or(key))
}

async fn signing_key_async(ctx: &Arc<ServerContext>) -> std::io::Result<[u8; SIGNING_KEY_BYTES]> {
    if let Some(key) = ctx.asset_signing_key.get() {
        return Ok(*key);
    }
    let blocking_ctx = Arc::clone(ctx);
    tokio::task::spawn_blocking(move || signing_key(&blocking_ctx))
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?
}

fn hmac(key: &[u8], payload: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    mac
}

/// `<base64url(JSON claims)>.<base64url(HMAC)>`, TS `PayloadSigner.sign`.
fn sign_claims(ctx: &ServerContext, claims: &Value) -> std::io::Result<String> {
    let key = signing_key(ctx)?;
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = URL_SAFE_NO_PAD.encode(hmac(&key, &payload).finalize().into_bytes());
    Ok(format!("{payload}.{signature}"))
}

/// The claims of a well-formed, correctly signed, unexpired token of `kind`; `None` otherwise.
fn verify_token(key: &[u8; SIGNING_KEY_BYTES], token: &str, kind: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let (payload, signature) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || payload.is_empty() {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    hmac(key, payload).verify_slice(&signature).ok()?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let valid = claims.get("version") == Some(&json!(1))
        && claims.get("kind").and_then(Value::as_str) == Some(kind)
        && claims
            .get("expiresAt")
            .and_then(Value::as_i64)
            .is_some_and(|expires_at| expires_at > crate::http::now_ms());
    valid.then_some(claims)
}

// ── Attachment ids and paths ─────────────────────────────────────────

/// The thread segment and file extension of a well-formed attachment id. The id is a single
/// path segment: no separator, dot, NUL or `..` survives the pattern.
fn parse_attachment_id(id: &str) -> Option<(String, Option<String>)> {
    let captures = ATTACHMENT_ID.captures(id)?;
    Some((
        captures.get(1)?.as_str().to_ascii_lowercase(),
        captures
            .get(3)
            .map(|extension| extension.as_str().to_ascii_lowercase()),
    ))
}

/// TS `attachmentFileExtension`: a short alphanumeric extension, else `.bin`.
fn attachment_file_extension(file_name: &str) -> String {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension {
        Some(extension)
            if extension != "part"
                && (1..=10).contains(&extension.len())
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!(".{extension}")
        }
        _ => ".bin".to_owned(),
    }
}

/// TS `inferImageExtension` for the four supported image types.
fn image_extension(mime_type: &str) -> &'static str {
    match mime_type {
        "image/gif" => ".gif",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        _ => ".bin",
    }
}

fn new_uuid() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// `dir/<relative>`, after checking `relative` is one plain file name. The directory is
/// canonicalized so its own symlinks resolve once, before anything is joined to it.
fn confined(dir: &Path, relative: &str) -> Option<PathBuf> {
    let name = Path::new(relative);
    let mut components = name.components();
    let single = matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none();
    if !single || relative.contains('\0') {
        return None;
    }
    Some(std::fs::canonicalize(dir).ok()?.join(name))
}

/// An existing regular file, never a symlink, for an attachment id: TS
/// `resolveAttachmentPathById` with symlink escapes refused.
fn resolve_attachment(dir: &Path, attachment_id: &str) -> Option<PathBuf> {
    let (_, extension) = parse_attachment_id(attachment_id)?;
    let candidates: Vec<String> = match extension {
        Some(extension) => vec![format!("{attachment_id}.{extension}")],
        None => ATTACHMENT_FILENAME_EXTENSIONS
            .iter()
            .map(|extension| format!("{attachment_id}{extension}"))
            .collect(),
    };
    candidates.iter().find_map(|relative| {
        let path = confined(dir, relative)?;
        std::fs::symlink_metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| path)
    })
}

fn delete_pending(ctx: &ServerContext, attachment_id: &str) {
    let Some((segment, _)) = parse_attachment_id(attachment_id) else {
        return;
    };
    if segment != PENDING_THREAD_SEGMENT {
        return;
    }
    if let Some(path) = resolve_attachment(&attachments_dir(ctx), attachment_id) {
        let _ = std::fs::remove_file(&path);
        let mut text = path.into_os_string();
        text.push(".txt");
        let _ = std::fs::remove_file(text);
    }
}

// ── RPCs ─────────────────────────────────────────────────────────────

fn signing_failure(error: &std::io::Error, tag: &str, resource: Option<&Value>) -> RpcFailure {
    let mut wire = json!({ "_tag": tag, "cause": { "message": error.to_string() } });
    if let (Some(resource), Value::Object(object)) = (resource, &mut wire) {
        object.insert("resource".to_owned(), resource.clone());
    }
    RpcFailure::Fail(wire)
}

/// TS `issueAttachmentUploadUrl`.
fn create_upload_url(ctx: &ServerContext, input: &UploadUrlInput) -> Result<Value, RpcFailure> {
    let is_svg = input
        .mime_type
        .split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("image/svg+xml"));
    let name = if input.file && is_svg && !input.name.to_ascii_lowercase().ends_with(".svg") {
        format!("{}.svg", input.name)
    } else {
        input.name.clone()
    };
    let suffix = if input.file {
        format!(
            "-{}",
            attachment_file_extension(&name).trim_start_matches('.')
        )
    } else {
        String::new()
    };
    let uuid = new_uuid()
        .map_err(|error| signing_failure(&error, "AttachmentUploadSigningKeyError", None))?;
    let attachment_id = format!("{PENDING_THREAD_SEGMENT}-{uuid}{suffix}");
    let expires_at = crate::http::now_ms() + ATTACHMENT_UPLOAD_URL_TTL_MS;
    let claims = json!({
        "version": 1,
        "kind": "attachment-upload",
        "type": if input.file { "file" } else { "image" },
        "attachmentId": attachment_id,
        "name": name,
        "mimeType": input.mime_type,
        "sizeBytes": input.size_bytes,
        "expiresAt": expires_at,
    });
    let token = sign_claims(ctx, &claims)
        .map_err(|error| signing_failure(&error, "AttachmentUploadSigningKeyError", None))?;
    Ok(json!({
        "attachmentId": attachment_id,
        "relativeUrl": format!("{ATTACHMENT_UPLOAD_ROUTE_PREFIX}/{token}"),
        "expiresAt": expires_at,
    }))
}

/// TS `issueAssetUrl` for an `attachment` resource.
fn create_asset_url(ctx: &ServerContext, resource: &AssetResource) -> Result<Value, RpcFailure> {
    let AssetResource::Attachment {
        attachment_id,
        file_name,
        mime_type: claimed_mime_type,
        disposition,
        ..
    } = resource
    else {
        return Err(RpcFailure::Die(json!({
            "message": "assets.createUrl serves only attachment resources on this server yet.",
        })));
    };
    let resource_value = serde_json::to_value(resource).unwrap_or(Value::Null);
    let attachment_id = attachment_id.as_str();
    let claimed_mime_type = claimed_mime_type
        .as_ref()
        .map(t3_contracts::assets::AttachmentMimeType::as_str);
    let file_name = file_name
        .as_ref()
        .map(t3_contracts::assets::AttachmentFileName::as_str);
    let not_found = || {
        RpcFailure::Fail(
            json!({ "_tag": "AssetAttachmentNotFoundError", "resource": resource_value }),
        )
    };
    let path = resolve_attachment(&attachments_dir(ctx), attachment_id).ok_or_else(not_found)?;
    let extension = parse_attachment_id(attachment_id).and_then(|(_, extension)| extension);
    let video_mime_type = claimed_mime_type
        .and_then(|mime| mime.split(';').next())
        .map_or("", str::trim);
    let is_video = VIDEO_MIME_TYPE.is_match(video_mime_type);
    let inline_preview = matches!(disposition, Some(AttachmentDisposition::Inline))
        .then(|| extension.as_deref().and_then(inline_preview_mime_type))
        .flatten();
    let download = extension.is_some() && !is_video && inline_preview.is_none();
    let mime_type = inline_preview.map(str::to_owned).or_else(|| {
        if is_video {
            Some(video_mime_type.to_owned())
        } else if download {
            claimed_mime_type.map(str::to_owned)
        } else {
            None
        }
    });
    let mut expires_at = crate::http::now_ms() + ASSET_TOKEN_TTL_MS;
    if mime_type.as_deref() == Some("text/html") {
        let bucket = HTML_ATTACHMENT_TOKEN_BUCKET_MS;
        expires_at = (expires_at + bucket - 1) / bucket * bucket;
    }
    let mut claims = json!({
        "version": 1,
        "kind": "attachment",
        "attachmentId": attachment_id,
        "expiresAt": expires_at,
    });
    if let Value::Object(object) = &mut claims {
        if download {
            object.insert("download".to_owned(), Value::Bool(true));
        }
        if let Some(file_name) = file_name {
            object.insert("fileName".to_owned(), Value::from(file_name));
        }
        if let Some(mime_type) = mime_type {
            object.insert("mimeType".to_owned(), Value::from(mime_type));
        }
    }
    let token = sign_claims(ctx, &claims).map_err(|error| {
        signing_failure(&error, "AssetSigningKeyLoadError", Some(&resource_value))
    })?;
    let file_name = file_name.map_or_else(
        || {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        },
        str::to_owned,
    );
    Ok(json!({
        "relativeUrl": format!("{ASSET_ROUTE_PREFIX}/{token}/{}", encode_uri_component(&file_name)),
        "expiresAt": expires_at,
    }))
}

// ── Project favicons ─────────────────────────────────────────────────

/// TS `PROJECT_FAVICON_TOKEN_BUCKET_MS`: favicon URLs stay stable for a bucket so lists cache them.
const PROJECT_FAVICON_TOKEN_BUCKET_MS: i64 = 30 * 60 * 1000;
/// TS `PROJECT_FAVICON_FALLBACK_MARKER`.
const PROJECT_FAVICON_FALLBACK_MARKER: &str = "project-favicon-missing";
/// TS `FAVICON_CANDIDATES` then `FALLBACK_FAVICON_CANDIDATES`. Not ported: icons declared in
/// source files and `.icns` bundles, which need a parser to serve.
const PROJECT_FAVICON_CANDIDATES: [&str; 22] = [
    "favicon.svg",
    "favicon.ico",
    "favicon.png",
    "public/favicon.svg",
    "public/favicon.ico",
    "public/favicon.png",
    "app/favicon.ico",
    "app/favicon.png",
    "app/icon.svg",
    "app/icon.png",
    "app/icon.ico",
    "src/favicon.ico",
    "src/favicon.svg",
    "src/app/favicon.ico",
    "src/app/icon.svg",
    "src/app/icon.png",
    "assets/icon.svg",
    "assets/icon.png",
    "assets/logo.svg",
    "assets/logo.png",
    ".idea/icon.svg",
    "web/favicon.png",
];

/// The image type a favicon is served as; anything else is never served.
fn project_favicon_mime_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "jpeg" | "jpg" => "image/jpeg",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// A favicon file this server may sign or serve: an allowlisted image type, not one of the
/// server's own state files (`serverInternalPaths.ts`), a regular file (callers pass canonical
/// paths, so no symlink is followed) and within the size cap.
fn is_servable_favicon(path: &Path, internal: &InternalPaths) -> bool {
    project_favicon_mime_type(path).is_some()
        && !is_server_internal_path(path, internal)
        && std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.file_type().is_file() && meta.len() <= MAX_IMAGE_BYTES)
}

/// A favicon's bytes, read through a non-following open and refused past the size cap rather
/// than truncated.
fn read_favicon(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    open_regular_file(path)?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_IMAGE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the favicon exceeds the image size limit",
        ));
    }
    Ok(bytes)
}

/// The canonical file `relative` names inside the canonical `root`, if it stays inside it.
fn confined_workspace_file(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.contains('\0') || Path::new(relative).is_absolute() {
        return None;
    }
    let canonical = std::fs::canonicalize(root.join(relative)).ok()?;
    canonical.starts_with(root).then_some(canonical)
}

/// Where a project's favicon was found.
enum FoundFavicon {
    /// Inside the workspace: the path relative to it and its canonical file.
    Workspace(String, PathBuf),
    /// TS `project-favicon-external`: an absolute override outside the workspace.
    External(PathBuf),
}

/// TS `ProjectFaviconResolver.resolvePath`: the project's override first, then the well-known
/// candidates. `Err(())` is TS `AssetPreviewTypeValidationError`: the override is not an image.
fn resolve_project_favicon(
    root: &Path,
    favicon_override: Option<&str>,
    internal: &InternalPaths,
) -> Result<Option<FoundFavicon>, ()> {
    if let Some(path) = favicon_override.filter(|path| !path.contains('\0')) {
        if Path::new(path).is_absolute() {
            let canonical = std::fs::canonicalize(path).ok();
            // An override into the server's own state is ignored, never signed.
            if let Some(canonical) = canonical.filter(|canonical| canonical == Path::new(path))
                && !canonical.starts_with(root)
                && !is_server_internal_path(&canonical, internal)
            {
                return if is_servable_favicon(&canonical, internal) {
                    Ok(Some(FoundFavicon::External(canonical)))
                } else {
                    Err(())
                };
            }
        }
        let relative = Path::new(path)
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .unwrap_or(path);
        if let Some(canonical) = confined_workspace_file(root, relative)
            && !is_server_internal_path(&canonical, internal)
        {
            if !is_servable_favicon(&canonical, internal) {
                return Err(());
            }
            return Ok(Some(FoundFavicon::Workspace(
                relative.to_owned(),
                canonical,
            )));
        }
    }
    Ok(PROJECT_FAVICON_CANDIDATES.iter().find_map(|candidate| {
        confined_workspace_file(root, candidate)
            .filter(|canonical| is_servable_favicon(canonical, internal))
            .map(|canonical| FoundFavicon::Workspace((*candidate).to_owned(), canonical))
    }))
}

/// TS `assets.createUrl` for a `project-favicon` resource: the active project owning `cwd`, then
/// a URL signed for its favicon (or for the fallback marker when it has none).
async fn create_project_favicon_url(
    ctx: &Arc<ServerContext>,
    resource: &AssetResource,
    cwd: &str,
) -> Result<Value, RpcFailure> {
    let resource_value = serde_json::to_value(resource).unwrap_or(Value::Null);
    let fail = |tag: &str| RpcFailure::Fail(json!({ "_tag": tag, "resource": resource_value }));
    // The tags whose contract carries a required `cause: Schema.Defect()`.
    let fail_with = |tag: &str, cause: &dyn std::fmt::Display| {
        RpcFailure::Fail(json!({
            "_tag": tag,
            "resource": resource_value,
            "cause": { "message": cause.to_string() },
        }))
    };
    let root = cwd.to_owned();
    let project = ctx
        .pool
        .read(move |conn| t3_sqlite::queries::projects::query_active_project(conn, &root))
        .await
        .map_err(|cause| fail_with("AssetWorkspaceContextResolutionError", &cause))?
        .ok_or_else(|| fail("AssetWorkspaceContextNotFoundError"))?;
    let favicon_override = project
        .get("faviconPath")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ctx = Arc::clone(ctx);
    let cwd = cwd.to_owned();
    blocking(move || {
        let fail = |tag: &str| RpcFailure::Fail(json!({ "_tag": tag, "resource": resource_value }));
        let fail_with = |tag: &str, cause: &dyn std::fmt::Display| {
            RpcFailure::Fail(json!({
                "_tag": tag,
                "resource": resource_value,
                "cause": { "message": cause.to_string() },
            }))
        };
        let root = std::fs::canonicalize(&cwd)
            .map_err(|cause| fail_with("AssetWorkspaceRootNormalizationError", &cause))?;
        let internal = InternalPaths::from_state_dir(&ctx.paths.state_dir);
        let found = resolve_project_favicon(&root, favicon_override.as_deref(), &internal)
            .map_err(|()| fail("AssetPreviewTypeValidationError"))?;
        let now = crate::http::now_ms();
        let expires_at =
            (now / PROJECT_FAVICON_TOKEN_BUCKET_MS + 2) * PROJECT_FAVICON_TOKEN_BUCKET_MS;
        let root_text = root.to_string_lossy();
        let (claims, file) = match &found {
            Some(FoundFavicon::External(path)) => (
                json!({
                    "version": 1,
                    "kind": "project-favicon-external",
                    "filePath": path.to_string_lossy(),
                    "expiresAt": expires_at,
                }),
                Some(path),
            ),
            Some(FoundFavicon::Workspace(relative, canonical)) => (
                json!({
                    "version": 1,
                    "kind": "project-favicon",
                    "workspaceRoot": root_text,
                    "relativePath": relative,
                    "expiresAt": expires_at,
                }),
                Some(canonical),
            ),
            None => (
                json!({
                    "version": 1,
                    "kind": "project-favicon",
                    "workspaceRoot": root_text,
                    "relativePath": Value::Null,
                    "expiresAt": expires_at,
                }),
                None,
            ),
        };
        let file_name = match file {
            Some(path) => {
                let bytes = read_favicon(path)
                    .map_err(|cause| fail_with("AssetProjectFaviconInspectionError", &cause))?;
                let revision = hex::encode(Sha256::digest(&bytes));
                let base = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("v{revision}-{base}")
            }
            None => PROJECT_FAVICON_FALLBACK_MARKER.to_owned(),
        };
        let token = sign_claims(&ctx, &claims).map_err(|error| {
            signing_failure(&error, "AssetSigningKeyLoadError", Some(&resource_value))
        })?;
        Ok(json!({
            "relativeUrl": format!(
                "{ASSET_ROUTE_PREFIX}/{token}/{}",
                encode_uri_component(&file_name)
            ),
            "expiresAt": expires_at,
        }))
    })
    .await
}

/// The canonical favicon file a verified favicon token names, re-checked at request time: a link
/// can be repointed after the URL was issued.
fn favicon_token_path(claims: &Value, internal: &InternalPaths) -> Option<PathBuf> {
    let path = match claims.get("kind").and_then(Value::as_str)? {
        "project-favicon" => {
            let root = Path::new(claims.get("workspaceRoot")?.as_str()?);
            let relative = claims.get("relativePath")?.as_str()?;
            let canonical_root = std::fs::canonicalize(root).ok()?;
            (canonical_root == root).then_some(())?;
            confined_workspace_file(root, relative)
        }
        "project-favicon-external" => {
            let path = Path::new(claims.get("filePath")?.as_str()?);
            let canonical = std::fs::canonicalize(path).ok()?;
            (canonical == path).then_some(canonical)
        }
        _ => None,
    }?;
    (!is_server_internal_path(&path, internal)).then_some(path)
}

/// `GET /api/assets/…` for a favicon token; `None` when the token is not a favicon token.
async fn serve_project_favicon(
    key: &[u8; SIGNING_KEY_BYTES],
    token: &str,
    state_dir: &Path,
) -> Option<Response> {
    let claims = verify_token(key, token, "project-favicon")
        .or_else(|| verify_token(key, token, "project-favicon-external"))?;
    let not_found = || text_response(StatusCode::NOT_FOUND, "Not Found");
    let state_dir = state_dir.to_path_buf();
    let path = tokio::task::spawn_blocking(move || {
        favicon_token_path(&claims, &InternalPaths::from_state_dir(&state_dir))
    })
    .await
    .ok()
    .flatten();
    let Some((path, mime_type)) =
        path.and_then(|path| project_favicon_mime_type(&path).map(|mime| (path, mime)))
    else {
        return Some(not_found());
    };
    let opened = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits() | nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(&path)
        .await;
    let Ok(file) = opened else {
        return Some(not_found());
    };
    let Ok(metadata) = file.metadata().await else {
        return Some(not_found());
    };
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
        return Some(not_found());
    }
    let mut bytes = Vec::new();
    {
        use tokio::io::AsyncReadExt as _;
        if file
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .is_err()
        {
            return Some(not_found());
        }
    }
    // A file that grew past the cap since the metadata read is refused, never served truncated.
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_IMAGE_BYTES {
        return Some(not_found());
    }
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime_type));
    insert_valid_header(&mut headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    insert_valid_header(&mut headers, header::CACHE_CONTROL, "private, max-age=3600");
    insert_valid_header(
        &mut headers,
        header::CONTENT_SECURITY_POLICY,
        SVG_CONTENT_SECURITY_POLICY,
    );
    Some((StatusCode::OK, headers, Body::from(bytes)).into_response())
}

// ── HTTP ─────────────────────────────────────────────────────────────

fn text_response(status: StatusCode, text: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        text.to_owned(),
    )
        .into_response()
}

/// Removes an unfinished `.part` upload when its future is dropped or cancelled.
struct PartFileGuard(Option<PathBuf>);

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        let _ = self.0.take();
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn prepare_upload_paths(
    dir: &Path,
    relative: &str,
    attachment_id: &str,
) -> Option<(PathBuf, PathBuf)> {
    parse_attachment_id(attachment_id)?;
    std::fs::create_dir_all(dir).ok()?;
    let part_name = format!("{relative}.{}.part", new_uuid().ok()?);
    Some((confined(dir, relative)?, confined(dir, &part_name)?))
}

/// `POST /api/attachments/upload/<token>`: TS `storeAttachmentUpload`. The body is cut off one
/// byte past the size the token names, so a client can't store more than it was granted.
async fn upload(
    State(ctx): State<Arc<ServerContext>>,
    RoutePath(token): RoutePath<String>,
    request: Request,
) -> Response {
    let Ok(key) = signing_key_async(&ctx).await else {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load the attachment signing key.",
        );
    };
    let Some(claims) = verify_token(&key, &token, "attachment-upload") else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let size = claims.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0);
    let attachment_id = claims
        .get("attachmentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let text = |key: &str| claims.get(key).and_then(Value::as_str).unwrap_or("");
    let extension = if text("type") == "file" {
        attachment_file_extension(text("name"))
    } else {
        image_extension(text("mimeType")).to_owned()
    };
    if let Some(length) = request.headers().get(header::CONTENT_LENGTH)
        && length
            .to_str()
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            != Some(size)
    {
        return text_response(
            StatusCode::BAD_REQUEST,
            "Content-Length must match the upload size.",
        );
    }
    let dir = attachments_dir(&ctx);
    let relative = format!("{attachment_id}{extension}");
    let path_input = (dir, relative, attachment_id);
    let paths = tokio::task::spawn_blocking(move || {
        prepare_upload_paths(&path_input.0, &path_input.1, &path_input.2)
    })
    .await
    .ok()
    .flatten();
    let Some((final_path, part_path)) = paths else {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to resolve attachment path.",
        );
    };
    let mut part_guard = PartFileGuard::new(part_path.clone());
    let limit = usize::try_from(size).unwrap_or(usize::MAX);
    let body = http_body_util::Limited::new(request.into_body(), limit);
    let stored = receive(body, &part_path, size).await;
    let result = match stored {
        Ok(()) => {
            let (final_path, part_path) = (final_path.clone(), part_path.clone());
            tokio::task::spawn_blocking(move || publish(&part_path, &final_path))
                .await
                .unwrap_or_else(|_| {
                    Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to persist upload.".into(),
                    ))
                })
        }
        Err(failure) => Err(failure),
    };
    let _ = tokio::fs::remove_file(&part_path).await;
    part_guard.disarm();
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err((status, detail)) => text_response(status, &detail),
    }
}

type UploadFailure = (StatusCode, std::borrow::Cow<'static, str>);

async fn receive(
    mut body: http_body_util::Limited<Body>,
    part_path: &Path,
    size: u64,
) -> Result<(), UploadFailure> {
    use tokio::io::AsyncWriteExt as _;
    let persist_failure = || {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            std::borrow::Cow::Borrowed("Failed to persist upload."),
        )
    };
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part_path)
        .await
        .map_err(|_| persist_failure())?;
    let mut received: u64 = 0;
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Body was more than {size} bytes, expected {size}.").into(),
            ));
        };
        if let Ok(chunk) = frame.into_data() {
            received += chunk.len() as u64;
            file.write_all(&chunk)
                .await
                .map_err(|_| persist_failure())?;
        }
    }
    if received != size {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Body was {received} bytes, expected {size}.").into(),
        ));
    }
    file.sync_all().await.map_err(|_| persist_failure())
}

/// Opens a regular file without following a final-component symlink or blocking on a FIFO.
fn open_regular_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        nix::fcntl::OFlag::O_NOFOLLOW.bits() | nix::fcntl::OFlag::O_NONBLOCK.bits(),
    );
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    Ok(file)
}

fn file_digest(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = open_regular_file(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_vec())
}

fn same_file_contents(part_path: &Path, final_path: &Path) -> bool {
    match (file_digest(part_path), file_digest(final_path)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Publishes without replacing: an upload stays immutable, and a retry of the same bytes passes.
fn publish(part_path: &Path, final_path: &Path) -> Result<(), UploadFailure> {
    let conflict = || {
        (
            StatusCode::CONFLICT,
            std::borrow::Cow::Borrowed("Attachment already uploaded."),
        )
    };
    match std::fs::hard_link(part_path, final_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if same_file_contents(part_path, final_path) {
                Ok(())
            } else {
                Err(conflict())
            }
        }
        Err(_) => {
            let mut created_target = false;
            let copied = (|| -> std::io::Result<()> {
                let mut source = open_regular_file(part_path)?;
                let mut target = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(final_path)?;
                created_target = true;
                std::io::copy(&mut source, &mut target)?;
                target.sync_all()
            })();
            match copied {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if same_file_contents(part_path, final_path) {
                        Ok(())
                    } else {
                        Err(conflict())
                    }
                }
                Err(_) => {
                    if created_target {
                        let _ = std::fs::remove_file(final_path);
                    }
                    Err(conflict())
                }
            }
        }
    }
}

/// `GET`/`HEAD /api/assets/<token>/<name>` for attachment claims.
async fn serve_asset(
    State(ctx): State<Arc<ServerContext>>,
    RoutePath((token, _name)): RoutePath<(String, String)>,
) -> Response {
    let Ok(key) = signing_key_async(&ctx).await else {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load the asset signing key.",
        );
    };
    if let Some(response) = serve_project_favicon(&key, &token, &ctx.paths.state_dir).await {
        return response;
    }
    let Some(claims) = verify_token(&key, &token, "attachment") else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let attachment_id = claims
        .get("attachmentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let dir = attachments_dir(&ctx);
    let path = tokio::task::spawn_blocking(move || resolve_attachment(&dir, &attachment_id))
        .await
        .ok()
        .flatten();
    let Some(path) = path else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    // The open fd itself proves the target is a regular file: O_NOFOLLOW closes the symlink swap
    // window and O_NONBLOCK keeps a planted FIFO from stopping a Tokio worker's filesystem thread.
    let opened = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits() | nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(&path)
        .await;
    let Ok(file) = opened else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let Ok(metadata) = file.metadata().await else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    if !metadata.is_file() {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    }
    let length = Some(metadata.len());
    let text = |key: &str| claims.get(key).and_then(Value::as_str);
    let mut headers = asset_response_headers(
        &path,
        claims.get("download") == Some(&Value::Bool(true)),
        text("fileName"),
        text("mimeType"),
    );
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        use tokio::io::AsyncReadExt as _;
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok::<_, std::io::Error>(bytes::Bytes::from(buffer)), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    (StatusCode::OK, headers, Body::from_stream(stream)).into_response()
}

/// A `Content-Type` value never fails open: an invalid wire value becomes opaque bytes.
fn content_type_header(value: &str) -> HeaderValue {
    HeaderValue::from_str(value)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
}

fn insert_valid_header(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

/// TS `assetResponseHeaders`: never sniffed, downloads sandboxed as opaque bytes, and documents
/// that render (HTML, SVG, XML) sandboxed so they can't script this origin.
#[must_use]
pub fn asset_response_headers(
    path: &Path,
    download: bool,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    insert_valid_header(&mut headers, header::CACHE_CONTROL, "private, max-age=3600");
    insert_valid_header(&mut headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if download {
        insert_valid_header(
            &mut headers,
            header::CONTENT_DISPOSITION,
            &download_content_disposition(file_name),
        );
        insert_valid_header(
            &mut headers,
            header::CONTENT_SECURITY_POLICY,
            DOWNLOAD_CONTENT_SECURITY_POLICY,
        );
        let safe = mime_type.filter(|mime| is_safe_download_mime_type(mime));
        headers.insert(
            header::CONTENT_TYPE,
            content_type_header(safe.unwrap_or("application/octet-stream")),
        );
        return headers;
    }
    let mime = inline_asset_mime_type(path, mime_type);
    if mime.starts_with("audio/") || mime.starts_with("video/") {
        insert_valid_header(&mut headers, header::CACHE_CONTROL, "private, no-store");
    }
    if mime == "text/html" {
        headers.insert(
            header::CONTENT_TYPE,
            content_type_header("text/html; charset=utf-8"),
        );
        insert_valid_header(
            &mut headers,
            header::CONTENT_SECURITY_POLICY,
            HTML_CONTENT_SECURITY_POLICY,
        );
        return headers;
    }
    headers.insert(header::CONTENT_TYPE, content_type_header(&mime));
    if XML_DOCUMENT_MIME_TYPE.is_match(&mime) {
        insert_valid_header(
            &mut headers,
            header::CONTENT_SECURITY_POLICY,
            SVG_CONTENT_SECURITY_POLICY,
        );
    }
    headers
}

fn is_safe_download_mime_type(mime_type: &str) -> bool {
    let trimmed = mime_type.trim();
    MIME_TYPE.is_match(mime_type)
        && !trimmed.eq_ignore_ascii_case("text/html")
        && !XML_DOCUMENT_MIME_TYPE.is_match(trimmed)
}

/// TS `inlineAssetMimeType`: the claimed type when it is well formed, else the extension's.
fn inline_asset_mime_type(path: &Path, claimed: Option<&str>) -> String {
    if let Some(claimed) = claimed
        .and_then(|claimed| claimed.split(';').next())
        .map(|claimed| claimed.trim().to_ascii_lowercase())
        && MIME_TYPE.is_match(&claimed)
    {
        return claimed;
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| extension_mime_type(&extension.to_ascii_lowercase()))
        .unwrap_or("application/octet-stream")
        .to_owned()
}

/// TS `inlinePreviewMimeTypeForExtension`: server-assigned extensions only.
fn inline_preview_mime_type(extension: &str) -> Option<&'static str> {
    match extension {
        "svg" => Some("image/svg+xml"),
        "pdf" => Some("application/pdf"),
        "html" | "htm" => Some("text/html"),
        other => media_mime_type(other),
    }
}

fn media_mime_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "oga" | "ogg" | "opus" => "audio/ogg",
        _ => return None,
    })
}

fn extension_mime_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "txt" => "text/plain",
        "json" => "application/json",
        other => return media_mime_type(other),
    })
}

/// TS `downloadContentDisposition`.
fn download_content_disposition(file_name: Option<&str>) -> String {
    let Some(file_name) = file_name else {
        return "attachment".to_owned();
    };
    let sanitized: String = file_name
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let ascii: String = sanitized
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '_' })
        .collect();
    if ascii == sanitized {
        return format!("attachment; filename=\"{ascii}\"");
    }
    let extended = encode_uri_component(&sanitized)
        .replace('\'', "%27")
        .replace('(', "%28")
        .replace(')', "%29")
        .replace('*', "%2A");
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{extended}")
}

/// JS `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_ids_are_single_safe_segments() {
        let uuid = "0f8fad5b-d9cb-469f-a165-70867728950e";
        assert_eq!(
            parse_attachment_id(&format!("pending-{uuid}-pdf")),
            Some(("pending".to_owned(), Some("pdf".to_owned())))
        );
        for bad in [
            "../etc/passwd".to_owned(),
            format!("../pending-{uuid}"),
            format!("pending-{uuid}/x"),
            format!("pending-{uuid}.png"),
            format!("pending-{uuid}\0"),
            "pending".to_owned(),
        ] {
            assert_eq!(parse_attachment_id(&bad), None, "case {bad:?}");
        }
    }

    #[test]
    fn confined_paths_refuse_anything_but_one_file_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(confined(dir.path(), "a.png").is_some());
        for bad in ["../a", "a/b", "/etc/passwd", "..", "."] {
            assert!(confined(dir.path(), bad).is_none(), "case {bad}");
        }
    }

    #[test]
    fn download_dispositions_escape_quotes_and_encode_unicode() {
        assert_eq!(download_content_disposition(None), "attachment");
        assert_eq!(
            download_content_disposition(Some("a\"b.txt")),
            "attachment; filename=\"a_b.txt\""
        );
        assert_eq!(
            download_content_disposition(Some("résumé.pdf")),
            "attachment; filename=\"r_sum_.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"
        );
    }

    #[test]
    fn html_and_xml_downloads_are_served_as_opaque_bytes() {
        for mime in ["text/html", "image/svg+xml", "application/xml"] {
            let headers = asset_response_headers(Path::new("x.bin"), true, None, Some(mime));
            assert_eq!(
                headers[header::CONTENT_TYPE],
                "application/octet-stream",
                "case {mime}"
            );
        }
    }

    #[test]
    fn mime_patterns_are_ascii_only_and_invalid_content_types_fail_closed() {
        assert!(!VIDEO_MIME_TYPE.is_match("video/mp4é"));
        assert!(!MIME_TYPE.is_match("image/pngé"));
        assert_eq!(
            content_type_header("video/mp4é"),
            HeaderValue::from_static("application/octet-stream")
        );
    }

    #[test]
    fn concurrent_first_signing_key_uses_one_atomic_key() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = crate::test_support::test_context(home.path());
        let mut threads = Vec::new();
        for _ in 0..32 {
            let ctx = Arc::clone(&ctx);
            threads.push(std::thread::spawn(move || {
                signing_key(&ctx).expect("signing key")
            }));
        }
        let keys: Vec<[u8; SIGNING_KEY_BYTES]> = threads
            .into_iter()
            .map(|thread| thread.join().expect("signing thread"))
            .collect();
        assert!(keys.iter().all(|key| *key == keys[0]), "all 32 keys match");
        let key_path = crate::auth::secrets_dir(&ctx.paths.state_dir).join(SIGNING_KEY_FILE);
        assert_eq!(
            std::fs::read(key_path).expect("stored key"),
            keys[0],
            "the stored key matches the cached key"
        );
    }

    #[test]
    fn an_empty_signing_key_file_is_repaired() {
        let home = tempfile::tempdir().expect("tempdir");
        let ctx = crate::test_support::test_context(home.path());
        let secrets = crate::auth::secrets_dir(&ctx.paths.state_dir);
        std::fs::create_dir_all(&secrets).expect("secrets dir");
        let path = secrets.join(SIGNING_KEY_FILE);
        std::fs::write(&path, []).expect("empty key");
        let key = signing_key(&ctx).expect("repair key");
        assert_eq!(std::fs::read(&path).expect("stored key"), key);
    }

    #[test]
    fn publish_retries_are_idempotent_and_conflicting_bytes_still_conflict() {
        let dir = tempfile::tempdir().expect("tempdir");
        let part = dir.path().join("part");
        let final_path = dir.path().join("final");
        std::fs::write(&part, b"same").expect("part");
        std::fs::write(&final_path, b"same").expect("final");
        publish(&part, &final_path).expect("same bytes pass");
        std::fs::write(&final_path, b"different").expect("replace final");
        let error = publish(&part, &final_path).expect_err("different bytes conflict");
        assert_eq!(error.0, StatusCode::CONFLICT);
    }

    #[test]
    fn a_part_guard_removes_unfinished_uploads() {
        let dir = tempfile::tempdir().expect("tempdir");
        let part = dir.path().join("upload.part");
        std::fs::write(&part, b"partial").expect("part");
        {
            let _guard = PartFileGuard::new(part.clone());
        }
        assert!(!part.exists(), "dropping the guard removes the part file");
    }

    #[cfg(unix)]
    #[test]
    fn secure_open_rejects_a_fifo_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("fifo");
        nix::unistd::mkfifo(
            std::ffi::CString::new(fifo.as_os_str().as_bytes())
                .expect("fifo path")
                .as_c_str(),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .expect("mkfifo");
        assert!(
            open_regular_file(&fifo).is_err(),
            "a FIFO is not a regular file"
        );
    }

    #[test]
    fn a_favicon_past_the_size_cap_is_refused_not_truncated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let at_cap = dir.path().join("at-cap.png");
        let over = dir.path().join("over.png");
        let cap = usize::try_from(MAX_IMAGE_BYTES).expect("cap fits");
        std::fs::write(&at_cap, vec![0u8; cap]).expect("at cap");
        std::fs::write(&over, vec![0u8; cap + 1]).expect("over cap");
        assert_eq!(
            read_favicon(&at_cap).map(|bytes| bytes.len()).ok(),
            Some(cap)
        );
        assert!(
            read_favicon(&over).is_err(),
            "an oversized favicon is refused"
        );
        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(&at_cap, &link).expect("symlink");
        assert!(read_favicon(&link).is_err(), "a symlink is not followed");
    }

    #[test]
    fn a_favicon_token_into_server_state_is_refused() {
        let home = tempfile::tempdir().expect("tempdir");
        let state_dir = home.path().join("userdata");
        let secrets = state_dir.join("secrets");
        std::fs::create_dir_all(&secrets).expect("secrets");
        let icon = std::fs::canonicalize(&secrets)
            .expect("canonical")
            .join("icon.png");
        std::fs::write(&icon, b"png").expect("icon");
        let internal = InternalPaths::from_state_dir(&state_dir);
        let external =
            json!({ "kind": "project-favicon-external", "filePath": icon.to_string_lossy() });
        assert_eq!(favicon_token_path(&external, &internal), None);
        let root = std::fs::canonicalize(&state_dir).expect("canonical state");
        let workspace = json!({
            "kind": "project-favicon",
            "workspaceRoot": root.to_string_lossy(),
            "relativePath": "secrets/icon.png",
        });
        assert_eq!(favicon_token_path(&workspace, &internal), None);
    }
}
